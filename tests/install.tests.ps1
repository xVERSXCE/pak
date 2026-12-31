# Tests install.ps1 against a throwaway folder, a throwaway registry key, a faked
# GitHub and throwaway signing keys. Never touches the real user PATH.
# Needs cargo and nuget.org.
#   pwsh -NoProfile -File tests\install.tests.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\install.tests.ps1
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path $PSScriptRoot -Parent
$original = Join-Path $repoRoot 'install.ps1'
$id = [Guid]::NewGuid().ToString('N')
$root = Join-Path ([IO.Path]::GetTempPath()) "pak-install-test-$id"
$bin = Join-Path $root 'bin'
$key = "Software\pak-test-$id"
$asset = 'pak-windows-x86_64.exe'
$failed = 0
function Check([bool]$ok, [string]$what) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; $script:failed++ }
}
function Read-Path {
    $k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($key)
    try {
        "$($k.GetValueKind('Path'))|$($k.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames))"
    } finally { $k.Close() }
}
function Write-PathValue([string]$value, $kind) {
    $k = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($key)
    $k.SetValue('Path', $value, $kind); $k.Close()
}
function Hash-File([string]$file) { (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLower() }

New-Item -ItemType Directory -Force -Path $root | Out-Null
$tool = Join-Path $repoRoot 'tools\pak-sign'
$ErrorActionPreference = 'Continue'
& cargo build -q --locked --manifest-path "$tool\Cargo.toml" --target-dir "$tool\target" --example testsign
if ($LASTEXITCODE -ne 0) { throw 'cannot build the test signer' }
$ErrorActionPreference = 'Stop'
$signer = "$tool\target\debug\examples\testsign.exe"
function Sign([int]$seed, [string]$file) { (& $signer $seed $file) -split ' ' }

# Stand-in pak.exe builds that answer "version".
function New-Stub([string]$version) {
    $src = Join-Path $root "stub$version.rs"
    [IO.File]::WriteAllText($src, "fn main() { println!(`"pak $version`"); }")
    $out = Join-Path $root "stub$version.exe"
    $ErrorActionPreference = 'Continue'
    & rustc --crate-name stub -o $out $src
    return $out
}
$v021 = New-Stub '0.2.1'; $v100 = New-Stub '1.0.0'; $v200 = New-Stub '2.0.0'

# The real package, fetched once; the fake below serves it to the installer.
$ProgressPreference = 'SilentlyContinue'
$nugetUri = 'https://api.nuget.org/v3-flatcontainer/bouncycastle.cryptography/2.7.0/bouncycastle.cryptography.2.7.0.nupkg'
$nupkg = Join-Path $root 'bouncycastle.nupkg'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072
Invoke-WebRequest -UseBasicParsing -Uri $nugetUri -OutFile $nupkg

# Fake GitHub: functions win over cmdlets for the script we call.
$global:fakeAssets = @()
$global:fakeFiles = @{}
$global:fetched = @()
function global:Invoke-RestMethod { [pscustomobject]@{ tag_name = 'v99'; assets = $global:fakeAssets } }
function global:Invoke-WebRequest {
    param([switch]$UseBasicParsing, $Headers, $Uri, $OutFile)
    if (-not $global:fakeFiles.ContainsKey($Uri)) { throw "404 $Uri" }
    $global:fetched += $Uri
    Copy-Item -LiteralPath $global:fakeFiles[$Uri] -Destination $OutFile
}
function Set-Release {
    param([string]$Exe, [string]$Version, [int]$Seed = 1, [string]$Product = 'pak', [string]$Named = $asset,
          [string]$Hash = (Hash-File $Exe), [switch]$NoSignature, [switch]$Tamper, [switch]$Sha256Only)
    $manifest = Join-Path $root 'manifest'
    [IO.File]::WriteAllText($manifest, "product=$Product`nversion=$Version`nasset=$Named`nsha256=$Hash`n")
    $signature = (Sign $Seed $manifest)[1]
    if ($Tamper) { [IO.File]::AppendAllText($manifest, ' ') }
    [IO.File]::WriteAllText("$manifest.sig", $signature)
    $files = @{ $asset = $Exe; "$asset.manifest" = $manifest; "$asset.manifest.sig" = "$manifest.sig" }
    if ($NoSignature) { $files.Remove("$asset.manifest.sig") }
    if ($Sha256Only) {
        [IO.File]::WriteAllText("$manifest.sha", (Hash-File $Exe))
        $files = @{ $asset = $Exe; "$asset.sha256" = "$manifest.sha" }
    }
    $global:fakeFiles = @{ $nugetUri = $nupkg }; $global:fetched = @()
    $global:fakeAssets = @(foreach ($n in $files.Keys) {
        $global:fakeFiles["u/$n"] = $files[$n]
        [pscustomobject]@{ name = $n; browser_download_url = "u/$n" }
    })
}
# The installer has no switch to change the key; tests edit a copy of it.
function New-Script([string]$publicKey, [string]$minimum) {
    $text = [IO.File]::ReadAllText($original)
    $text = $text -replace "(?m)^\`$releaseKey = '[0-9a-f]*'", "`$releaseKey = '$publicKey'"
    $text = $text -replace "(?m)^\`$minimumVersion = '[0-9.]+'", "`$minimumVersion = '$minimum'"
    $copy = Join-Path $root "install-$([Guid]::NewGuid().ToString('N')).ps1"
    [IO.File]::WriteAllText($copy, $text)
    return $copy
}
function Run-Install($script, [hashtable]$more = @{}) {
    $script:why = ''
    try { & $script -InstallDir $bin -RegKey $key @more *> $null; $true }
    catch { $script:why = $_.Exception.Message; $false }
}
function Refused($script, [string]$reason, [string]$what) {
    $before = if (Test-Path "$bin\pak.exe") { Hash-File "$bin\pak.exe" } else { '' }
    $pathBefore = Read-Path
    $ran = Run-Install $script
    $after = if (Test-Path "$bin\pak.exe") { Hash-File "$bin\pak.exe" } else { '' }
    Check (-not $ran -and $script:why -match $reason -and $before -eq $after -and $pathBefore -eq (Read-Path)) "refuses $what"
    if ($ran -or $script:why -notmatch $reason) { Write-Host "     said: $($script:why)" }
}

try {
    $expand = [Microsoft.Win32.RegistryValueKind]::ExpandString
    Write-PathValue '%USERPROFILE%\bin;C:\x;' $expand
    [IO.File]::WriteAllText("$root\probe", 'x')
    $public = (Sign 1 "$root\probe")[0]
    $ps = New-Script $public '0.2.1'

    Set-Release $v100 '1.0.0'
    Refused (New-Script '' '0.2.1') 'No release key is pinned' 'while no key is pinned'
    Check ($global:fetched.Count -eq 0) 'and downloads nothing then'
    Set-Release $v100 '1.0.0' -NoSignature;           Refused $ps 'no .*manifest\.sig' 'an unsigned release'
    Set-Release $v100 '1.0.0' -Sha256Only;            Refused $ps 'has no' 'a release with only .sha256'
    Set-Release $v100 '1.0.0' -Seed 2;                Refused $ps 'Bad release signature' 'another key'
    Set-Release $v100 '1.0.0' -Tamper;                Refused $ps 'Bad release signature' 'a changed manifest'
    Set-Release $v100 '1.0.0' -Product 'other';       Refused $ps 'another product' 'a wrong product'
    Set-Release $v100 '1.0.0' -Named 'pak-linux';     Refused $ps 'not for' 'a wrong asset'
    Set-Release $v100 '1.0';                          Refused $ps 'Malformed' 'a non-semver version'
    Set-Release $v100 '1.0.0' -Hash ('0' * 64);       Refused $ps 'SHA-256 mismatch' 'a hash mismatch'
    Set-Release $v100 '0.2.0';                        Refused $ps 'older than the minimum' 'an old release on a fresh machine'
    Check (-not (Test-Path "$bin\pak.exe")) 'nothing was installed by any of those'

    Set-Release $v100 '1.0.0'
    $bad = Join-Path $root 'bad.nupkg'
    [IO.File]::WriteAllBytes($bad, [IO.File]::ReadAllBytes($nupkg) + [byte]0)
    $global:fakeFiles[$nugetUri] = $bad
    Refused $ps 'does not match the pinned hash' 'a changed BouncyCastle package'
    $global:fakeFiles.Remove($nugetUri)
    Refused $ps 'Cannot download BouncyCastle' 'to verify without BouncyCastle'
    $global:fakeFiles[$nugetUri] = $nupkg
    # A DLL lying next to the script must not be picked up.
    [IO.File]::WriteAllText("$root\BouncyCastle.Cryptography.dll", 'planted')

    Check (Run-Install $ps) "installs a signed release $why"
    Check ((Hash-File "$bin\pak.exe") -eq (Hash-File $v100)) 'exe in place'
    Check ((Read-Path) -eq "ExpandString|%USERPROFILE%\bin;C:\x;$bin") 'PATH appended, %VAR% and kind kept'
    Check (Run-Install $ps) 'second run succeeds'
    Check ((Read-Path) -eq "ExpandString|%USERPROFILE%\bin;C:\x;$bin") 'PATH entry not duplicated'
    Set-Release $v021 '0.2.1';                        Refused $ps 'older than the installed' 'a downgrade'
    Set-Release $v200 '2.0.0'
    Check (Run-Install $ps) "upgrade $why"
    Check ((Hash-File "$bin\pak.exe") -eq (Hash-File $v200)) 'new exe in place'
    [IO.File]::WriteAllText("$bin\pak.exe", 'broken')
    Refused $ps 'Cannot tell which version' 'when the installed version is unknown'

    Check (Run-Install $ps @{ Uninstall = $true }) 'uninstall'
    Check (-not (Test-Path $bin)) 'folder removed'
    Check ((Read-Path) -eq 'ExpandString|%USERPROFILE%\bin;C:\x') 'only own PATH entry removed'
    Check (Run-Install $ps @{ Uninstall = $true }) 'uninstall twice is fine'

    Write-PathValue 'C:\x' ([Microsoft.Win32.RegistryValueKind]::String)
    Check (Run-Install $ps) 'install with a REG_SZ PATH'
    Check ((Read-Path) -eq "String|C:\x;$bin") 'REG_SZ stays REG_SZ'
} finally {
    [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($key, $false)
    Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item function:Invoke-RestMethod, function:Invoke-WebRequest
}
if ($failed) { Write-Host "$failed failed"; exit 1 }
Write-Host 'all passed'
