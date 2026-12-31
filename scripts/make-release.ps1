# Builds and signs the three files a GitHub release needs. Publishes nothing.
# Asks for the passphrase of your signing key. Tag the release v<version>.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
function Find-Value($file, $pattern) {
    (Select-String -Path (Join-Path $root $file) -Pattern $pattern).Matches[0].Groups[1].Value
}
$version = Find-Value 'Cargo.toml' '^version = "(.+)"'
$pinned = Find-Value 'src\release.rs' '^pub const RELEASE_KEY: &str = "(.*)";'
if (-not $pinned -or $pinned -cne (Find-Value 'install.ps1' "^\`$releaseKey = '(.*)'")) {
    throw 'Pin the same public key in src\release.rs and install.ps1 first (see README, Releasing).'
}
$target = Join-Path $root 'target'
$ErrorActionPreference = 'Continue'
& cargo build --release --locked --manifest-path (Join-Path $root 'Cargo.toml') --target-dir $target
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed.' }

$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force -Path $dist | Out-Null
$exe = Join-Path $dist 'pak-windows-x86_64.exe'
# Remove all old and new metadata files before the built exe runs: a <exe>.manifest beside it
# makes Windows refuse to start it ("side-by-side configuration is incorrect").
$stale = "$exe.manifest", "$exe.manifest.sig", "$exe.release", "$exe.release.sig"
Remove-Item -LiteralPath $stale -Force -ErrorAction SilentlyContinue
Copy-Item -LiteralPath (Join-Path $target 'release\pak.exe') -Destination $exe -Force
# The signed version must be the one the program reports, or updates loop or go backwards.
$said = [string](& $exe version)
if ($said -cne "pak $version") { throw "The built pak.exe says '$said', not 'pak $version'. Nothing signed." }
& cargo run --release --locked --manifest-path (Join-Path $root 'tools\pak-sign\Cargo.toml') -- sign --version $version $exe
if ($LASTEXITCODE -ne 0) { throw 'signing failed.' }

Write-Host "`nCreate release v$version and attach:`n  $exe`n  $exe.release`n  $exe.release.sig"
