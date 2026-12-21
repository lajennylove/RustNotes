# Builds target/dist/RustNotes-<version>-x64.msi on Windows.
#
#   scripts/package-windows.ps1
#
# Needs the WiX Toolset v4 to v6 (`dotnet tool install --global wix --version "6.*"`;
# v7 requires accepting its Open Source Maintenance Fee EULA).
# Signing is optional: set SIGN_CERT_THUMBPRINT (a code-signing certificate
# in the certificate store) and, if you like, SIGN_TIMESTAMP_URL; the
# executables and the MSI are then signed with signtool.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
cargo build --release -p app -p rustnotes-cli
if ($LASTEXITCODE) { throw 'cargo build failed' }

function Invoke-Sign([string[]] $files) {
    if (-not $env:SIGN_CERT_THUMBPRINT) { return }
    $ts = if ($env:SIGN_TIMESTAMP_URL) { $env:SIGN_TIMESTAMP_URL } else { 'http://timestamp.digicert.com' }
    signtool sign /sha1 $env:SIGN_CERT_THUMBPRINT /fd sha256 /tr $ts /td sha256 @files
    if ($LASTEXITCODE) { throw 'signtool failed' }
}

Invoke-Sign @('target/release/rustnotes-app.exe', 'target/release/rustnotes.exe')
New-Item -ItemType Directory -Force target/dist | Out-Null
$msi = "target/dist/RustNotes-$version-x64.msi"
wix build packaging/windows/rustnotes.wxs -arch x64 -d "Version=$version" -d BinDir=target/release -o $msi
if ($LASTEXITCODE) { throw 'wix build failed' }
Invoke-Sign @($msi)
Write-Output $msi
