<#
.SYNOPSIS
  Installs pak for the current user (no admin), or removes it again.
.EXAMPLE
  .\install.ps1              latest GitHub release, Ed25519 signature verified
  .\install.ps1 -Local       pak.exe next to this script, or cargo build in a clone
  .\install.ps1 -Uninstall
#>
[CmdletBinding()]
param(
    [switch]$Local,
    [switch]$Uninstall,
    [string]$Repo = 'xVERSXCE/pak',
    [string]$InstallDir = (Join-Path $env:USERPROFILE '.pak\bin'),
    # HKCU key holding the user PATH. Only the tests change this.
    [string]$RegKey = 'Environment'
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$asset = 'pak-windows-x86_64.exe'   # the name "pak self-update" looks for too

# Trust anchor. -Repo only says where to look, never whom to trust.
# The same key is in src/release.rs; "pak-sign keygen" prints it. Empty = no downloads.
$releaseKey = ''
# Releases older than this are refused, also on a machine without pak.
$minimumVersion = '0.2.1'

# Reads PATH unexpanded and writes it back with the same value kind, so
# %VAR% entries survive (setx and SetEnvironmentVariable would not).
function Set-UserPathEntry([string]$Dir, [bool]$Present) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($RegKey)
    try {
        $raw = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
        if ($key.GetValueNames() -contains 'Path') { $kind = $key.GetValueKind('Path') }
        $want = $Dir.TrimEnd('\')
        $entries = @($raw -split ';' | Where-Object { $_ })
        $others = @($entries | Where-Object { [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') -ne $want })
        $has = $others.Count -ne $entries.Count
        if ($Present -eq $has) { return $false }
        if ($Present) {
            $new = if ($raw) { $raw.TrimEnd(';') + ';' + $Dir } else { $Dir }
        } else {
            $new = $others -join ';'
        }
        $key.SetValue('Path', $new, $kind)
    } finally { $key.Close() }
    if ($RegKey -eq 'Environment') {
        # Deleting a variable that does not exist still notifies running programs.
        [Environment]::SetEnvironmentVariable('PAK_PATH_REFRESH', $null, 'User')
    }
    return $true
}

function Get-Sha256([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $sha = [Security.Cryptography.SHA256]::Create()
        -join ($sha.ComputeHash($stream) | ForEach-Object { $_.ToString('x2') })
    } finally { $stream.Dispose() }
}

function ConvertFrom-Hex([string]$Hex) {
    if ($Hex -cnotmatch '\A([0-9a-f]{2})*\z') { return $null }
    $bytes = New-Object byte[] ($Hex.Length / 2)
    for ($i = 0; $i -lt $bytes.Length; $i++) { $bytes[$i] = [Convert]::ToByte($Hex.Substring(2 * $i, 2), 16) }
    , $bytes
}

$number = '(?:0|[1-9][0-9]{0,8})'
function Compare-Version([string]$One, [string]$Two) {
    $a = $One.Split('.'); $b = $Two.Split('.')
    foreach ($i in 0..2) { if ([int]$a[$i] -ne [int]$b[$i]) { return [Math]::Sign([int]$a[$i] - [int]$b[$i]) } }
    return 0
}

function Get-InstalledVersion([string]$Exe) {
    $said = try { [string](& $Exe version 2>$null) } catch { '' }
    if ($said -cnotmatch "\Apak ($number\.$number\.$number)\z") {
        throw "Cannot tell which version $Exe is, so a downgrade cannot be ruled out. Run -Uninstall first."
    }
    return $Matches[1]
}

# The one way this script checks a signature; nothing else knows how it is done.
# It uses BouncyCastle.Cryptography from nuget.org: a pinned version, hashed
# before unpacking, and only the DLL for this runtime, loaded from those bytes, so
# no BouncyCastle.dll on disk is ever picked up.
# Returns $true or $false; if the library cannot be had, it throws.
function Test-Ed25519($PublicKey, $Message, $Signature) {
    if ($PublicKey -isnot [byte[]] -or $Message -isnot [byte[]] -or $Signature -isnot [byte[]]) { return $false }
    if ($PublicKey.Length -ne 32 -or $Signature.Length -ne 64) { return $false }

    if (-not $script:ed25519) {
        $version = '2.7.0'
        $uri = "https://api.nuget.org/v3-flatcontainer/bouncycastle.cryptography/$version/bouncycastle.cryptography.$version.nupkg"
        $sha256 = 'f091ffccab4d03993e660bace277659a79dee0972f54d7f1f4bd46d680966241'
        $sha512 = '2f2b3e749b61a43f2ab8e35a024455f647bc0e0113d02c015bdd4d7898cc547646bd144d3bc0e475179815f08138272f329cc9782dc3b8bae946e9ed627abd23'
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072  # TLS 1.2
        $file = [IO.Path]::GetTempFileName()
        try {
            Invoke-WebRequest -UseBasicParsing -Uri $uri -OutFile $file
            $package = [IO.File]::ReadAllBytes($file)
        } catch {
            throw "Cannot download BouncyCastle $version from nuget.org, so no release can be verified: $($_.Exception.Message)"
        } finally { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }
        foreach ($pin in @(@([Security.Cryptography.SHA256]::Create(), $sha256), @([Security.Cryptography.SHA512]::Create(), $sha512))) {
            if ([BitConverter]::ToString($pin[0].ComputeHash($package)).Replace('-', '').ToLower() -cne $pin[1]) {
                throw 'The BouncyCastle package does not match the pinned hash - refusing to use it.'
            }
        }
        Add-Type -AssemblyName System.IO.Compression
        $target = if ($PSVersionTable.PSEdition -eq 'Core') { 'net6.0' } else { 'net461' }
        $zip = New-Object IO.Compression.ZipArchive((New-Object IO.MemoryStream(, $package)))
        try {
            $dll = New-Object IO.MemoryStream
            $entry = $zip.GetEntry("lib/$target/BouncyCastle.Cryptography.dll").Open()
            try { $entry.CopyTo($dll) } finally { $entry.Dispose() }
        } finally { $zip.Dispose() }
        $script:ed25519 = [Reflection.Assembly]::Load($dll.ToArray()).GetType('Org.BouncyCastle.Math.EC.Rfc8032.Ed25519', $true)
    }

    try {
        # BouncyCastle alone checks the cofactored equation and lets points with a
        # small-order part through, which "verify_strict" in pak.exe refuses.
        # With A and R (the first half of the signature) in the prime-order group
        # that difference is gone. No honest signer produces anything else.
        $valid = $script:ed25519::ValidatePublicKeyFull($PublicKey, 0) -and
            $script:ed25519::ValidatePublicKeyFull($Signature, 0) -and
            $script:ed25519::Verify($Signature, 0, $PublicKey, 0, $Message, 0, $Message.Length)
        return ($valid -is [bool] -and $valid)
    } catch { return $false }
}

# Everything is verified here, before anything in the install folder changes.
function Save-ReleaseExe([string]$WorkDir, [string]$Current) {
    if (-not $releaseKey) {
        throw 'No release key is pinned in this script yet, so no release can be verified. Nothing installed. (Your own build: -Local.)'
    }
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072  # TLS 1.2
    $headers = @{ 'User-Agent' = 'pak-install' }
    try {
        $release = Invoke-RestMethod -UseBasicParsing -Headers $headers "https://api.github.com/repos/$Repo/releases/latest"
    } catch {
        throw "No release readable at github.com/$Repo (none published yet, or the repository is private): $($_.Exception.Message)"
    }
    $urls = @{}
    foreach ($name in $asset, "$asset.manifest", "$asset.manifest.sig") {
        $found = $release.assets | Where-Object { $_.name -ceq $name } | Select-Object -First 1
        if (-not $found) { throw "The release has no $name - refusing to install." }
        $urls[$name] = $found.browser_download_url
    }
    function Save-Asset([string]$name) {
        $file = Join-Path $WorkDir $name
        Invoke-WebRequest -UseBasicParsing -Headers $headers -Uri $urls[$name] -OutFile $file
        return $file
    }
    $manifest = [IO.File]::ReadAllBytes((Save-Asset "$asset.manifest"))
    $sigText = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes((Save-Asset "$asset.manifest.sig"))).Trim()
    $signature = ConvertFrom-Hex $sigText
    if (-not ($manifest.Length -le 1024 -and (Test-Ed25519 (ConvertFrom-Hex $releaseKey) $manifest $signature))) {
        throw 'Bad release signature - refusing to install.'
    }
    $text = [Text.Encoding]::ASCII.GetString($manifest)
    if ($text -cnotmatch "\Aproduct=([^\n]*)\nversion=($number\.$number\.$number)\nasset=([^\n]*)\nsha256=([0-9a-f]{64})\n\z") {
        throw 'Malformed release manifest - refusing to install.'
    }
    $product = $Matches[1]; $version = $Matches[2]; $named = $Matches[3]; $hash = $Matches[4]
    if ($product -cne 'pak') { throw 'The manifest is for another product - refusing to install.' }
    if ($named -cne $asset) { throw "The manifest is not for $asset - refusing to install." }
    if ((Compare-Version $version $minimumVersion) -lt 0) {
        throw "Release v$version is older than the minimum v$minimumVersion - refusing to install."
    }
    if ($Current -and (Compare-Version $version $Current) -lt 0) {
        throw "Release v$version is older than the installed v$Current - refusing to install."
    }
    $file = Save-Asset $asset
    if ((Get-Sha256 $file) -cne $hash) { throw 'SHA-256 mismatch - refusing to install.' }
    Write-Host "pak: v$version downloaded, signature and SHA-256 verified"
    return $file
}

function Get-LocalExe {
    if (-not $PSScriptRoot) { throw '-Local only works when install.ps1 is run from a file.' }
    $beside = Join-Path $PSScriptRoot 'pak.exe'
    if (Test-Path -LiteralPath $beside) { return $beside }
    if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'Cargo.toml'))) {
        throw "No pak.exe next to install.ps1 and no Cargo.toml to build from."
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { throw 'cargo is not installed (https://rustup.rs).' }
    $manifest = Join-Path $PSScriptRoot 'Cargo.toml'
    $target = Join-Path $PSScriptRoot 'target'
    # cargo writes progress to stderr, which 5.1 would turn into an error.
    $ErrorActionPreference = 'Continue'
    & cargo build --release --manifest-path $manifest --target-dir $target | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed.' }
    return (Join-Path $target 'release\pak.exe')
}

$installed = Join-Path $InstallDir 'pak.exe'
$aside = Join-Path $InstallDir 'pak.old'

if ($Uninstall) {
    # The file first: if pak is running this fails and PATH stays as it is.
    foreach ($name in 'pak.exe', 'pak.old', 'pak.new') {
        $p = Join-Path $InstallDir $name
        if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Force }
    }
    if ((Test-Path -LiteralPath $InstallDir) -and -not (Get-ChildItem -LiteralPath $InstallDir -Force)) {
        Remove-Item -LiteralPath $InstallDir
    }
    # Keep the PATH entry while other files still live in that folder.
    if (-not (Test-Path -LiteralPath $InstallDir)) { [void](Set-UserPathEntry $InstallDir $false) }
    else { Write-Host "pak: $InstallDir has other files, so it stays on PATH" }
    Write-Host 'pak: removed. Packages installed with pak stay in %USERPROFILE%\.pak'
    return
}

$work = Join-Path ([IO.Path]::GetTempPath()) ('pak-install-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
try {
    $source = if ($Local) { Get-LocalExe } else {
        $current = if ($releaseKey -and (Test-Path -LiteralPath $installed)) { Get-InstalledVersion $installed } else { '' }
        Save-ReleaseExe $work $current
    }
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    if ((Test-Path -LiteralPath $installed) -and (Get-Sha256 $installed) -eq (Get-Sha256 $source)) {
        Write-Host "pak: $installed is already this build"
    } else {
        # A running exe cannot be overwritten, but it can be renamed.
        $new = Join-Path $InstallDir 'pak.new'
        Copy-Item -LiteralPath $source -Destination $new -Force
        $had = Test-Path -LiteralPath $installed
        if ($had) { Move-Item -LiteralPath $installed -Destination $aside -Force }
        try { Move-Item -LiteralPath $new -Destination $installed }
        catch {
            if ($had) { Move-Item -LiteralPath $aside -Destination $installed }
            throw
        }
        Write-Host "pak: installed $installed"
    }
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
if (Set-UserPathEntry $InstallDir $true) { Write-Host "pak: added $InstallDir to your PATH" }
else { Write-Host 'pak: already on your PATH' }
Write-Host 'pak: open a new terminal, then run "pak setup-path" once so installed packages are found.'
Write-Host "pak: for updates run once: pak self-update --repo $Repo"
