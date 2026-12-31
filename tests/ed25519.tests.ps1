# Tests Test-Ed25519 in install.ps1: the RFC 8032 vectors, then a comparison with
# the Rust verifier on random and hostile cases. It must never accept what Rust
# rejects; the only extra rejections are hand-made mixed-order points.
# Needs cargo and nuget.org.
#   pwsh -NoProfile -File tests\ed25519.tests.ps1 [-Rounds 200] [-Seed 7]
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\ed25519.tests.ps1
param([int]$Rounds = 25, [int]$Seed = 1)
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path $PSScriptRoot -Parent
$ProgressPreference = 'SilentlyContinue'
# Only the function is taken from the installer; running the script would install.
$ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $repoRoot 'install.ps1'), [ref]$null, [ref]$null)
$function = $ast.Find({ $args[0] -is [Management.Automation.Language.FunctionDefinitionAst] -and $args[0].Name -eq 'Test-Ed25519' }, $true)
. ([scriptblock]::Create($function.Extent.Text))
$failed = 0
function Check([bool]$ok, [string]$what) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; $script:failed++ }
}
function ConvertFrom-TestHex([string]$hex) {
    if ($hex -eq '-') { return , (New-Object byte[] 0) }
    $bytes = New-Object byte[] ($hex.Length / 2)
    for ($i = 0; $i -lt $bytes.Length; $i++) { $bytes[$i] = [Convert]::ToByte($hex.Substring(2 * $i, 2), 16) }
    , $bytes
}
# Every answer must be exactly one boolean that matches the expected verdict.
function Test-Cases([string[]]$lines, [string]$what) {
    $wrong = @(); $accepted = 0
    foreach ($line in $lines) {
        $label, $pk, $msg, $sig, $expect = $line -split ' '
        # A small-order part in A or R: refused here even where Rust accepts.
        if ($label -like 'mixed-*') { $expect = 'no' }
        $answer = @(Test-Ed25519 (ConvertFrom-TestHex $pk) (ConvertFrom-TestHex $msg) (ConvertFrom-TestHex $sig))
        if ($answer.Count -ne 1 -or $answer[0] -isnot [bool] -or $answer[0] -ne ($expect -eq 'ok')) { $wrong += $line }
        if ($expect -eq 'ok') { $accepted++ }
    }
    Check ($wrong.Count -eq 0) "$what`: $($lines.Count) cases ($accepted valid), $($wrong.Count) wrong"
    $wrong | Select-Object -First 5 | ForEach-Object { Write-Host "     $_" }
    return
}

$rfc = [IO.File]::ReadAllLines((Join-Path $PSScriptRoot 'ed25519-vectors.txt'))
Check (@($rfc -like 'rfc-* ok').Count -eq 5) 'the five RFC 8032 vectors are present'
Test-Cases $rfc 'RFC 8032 vectors and derived negatives'

$empty = New-Object byte[] 0
Check ((Test-Ed25519 $null $empty $empty) -eq $false) 'null key is rejected'
Check ((Test-Ed25519 'text' 'text' 'text') -eq $false) 'wrong types are rejected'
$label, $pk, $msg, $sig, $expect = $rfc[0] -split ' '
$pk = ConvertFrom-TestHex $pk; $sig = ConvertFrom-TestHex $sig
Check ((Test-Ed25519 $pk $null $sig) -eq $false) 'null message is rejected'
$library = $script:ed25519
$script:ed25519 = 'not the library'
$answer = Test-Ed25519 $pk $empty $sig
Check ($answer -is [bool] -and -not $answer) 'an exception while verifying means reject'
$script:ed25519 = $library
Check ((Test-Ed25519 $pk $empty $sig) -eq $true) '(the same input is valid without it)'

$tool = Join-Path $repoRoot 'tools\pak-sign'
$ErrorActionPreference = 'Continue'
& cargo build -q --release --locked --manifest-path "$tool\Cargo.toml" --target-dir "$tool\target" --example diffgen
if ($LASTEXITCODE -ne 0) { throw 'cannot build the case generator' }
$cases = @(& "$tool\target\release\examples\diffgen.exe" $Seed $Rounds)
if ($LASTEXITCODE -ne 0) { throw 'the case generator failed' }
$ErrorActionPreference = 'Stop'
# Sanity: the comparison is worthless if Rust says the same thing every time.
Check (@($cases -like 'valid * ok').Count -eq $Rounds) 'Rust accepts every honest signature'
Check (@($cases -like 'mixed-both * ok').Count -gt 0) 'some hand-made mixed-order signatures are valid for Rust'
Test-Cases $cases "never looser than Rust (seed $Seed)"

if ($failed) { Write-Host "$failed failed"; exit 1 }
Write-Host 'all passed'
