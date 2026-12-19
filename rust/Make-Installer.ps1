param(
    [ValidateSet('auto', 'arm64', 'x64')][string]$Architecture = 'auto',
    [switch]$SkipBuild,
    [switch]$Test
)
$ErrorActionPreference = 'Stop'
if ($Architecture -eq 'auto') {
    $Architecture = if ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString() -eq 'Arm64') { 'arm64' } else { 'x64' }
}
if (!$SkipBuild) {
    & (Join-Path $PSScriptRoot 'Build.ps1') -Architecture $Architecture -Test:$Test
    if ($LASTEXITCODE -ne 0) { throw 'Application build failed.' }
}
$package = Join-Path $PSScriptRoot "artifacts\win-$Architecture"
foreach ($file in 'KeySpeak.exe', 'pdfium.dll', 'sherpa-onnx-c-api.dll', 'onnxruntime.dll', 'THIRD-PARTY-NOTICES.txt', 'licenses') {
    if (!(Test-Path -LiteralPath (Join-Path $package $file))) { throw "Missing installer input: $file. Run Build.ps1 first." }
}
$compiler = (Get-Command makensis.exe -ErrorAction SilentlyContinue).Source
if (!$compiler) {
    $compiler = @(
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe",
        "$env:ProgramFiles\NSIS\makensis.exe"
    ) | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
}
if (!$compiler) { throw 'NSIS 3 is required to build the installer. Install NSIS, then run this script again.' }
$manifest = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'Cargo.toml') -Raw
$version = [regex]::Match($manifest, '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"').Groups[1].Value
if (!$version) { throw 'Cannot read the application version.' }

$cache = Join-Path $env:LOCALAPPDATA 'Speakaloud\build-tools\installer'
$null = New-Item -ItemType Directory -Force -Path $cache
$runtime = Join-Path $cache 'vc_redist.x64.exe'
if (!(Test-Path -LiteralPath $runtime)) {
    $download = "$runtime.download"
    Invoke-WebRequest -UseBasicParsing -Uri 'https://aka.ms/vc14/vc_redist.x64.exe' -OutFile $download
    $signature = Get-AuthenticodeSignature -LiteralPath $download
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation(?:,|$)') {
        Remove-Item -LiteralPath $download -Force
        throw 'Microsoft Visual C++ runtime signature verification failed.'
    }
    Move-Item -LiteralPath $download -Destination $runtime
}
$signature = Get-AuthenticodeSignature -LiteralPath $runtime
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation(?:,|$)') {
    throw 'Cached Visual C++ runtime signature verification failed.'
}
$output = Join-Path $PSScriptRoot "artifacts\KeySpeak-Setup-$Architecture.exe"
& $compiler /V3 /WX "/DARCH=$Architecture" "/DAPP_VERSION=$version" "/DPACKAGE_DIR=$package" "/DVC_REDIST=$runtime" "/DOUTPUT_FILE=$output" (Join-Path $PSScriptRoot 'installer\Speakaloud.nsi')
if ($LASTEXITCODE -ne 0) { throw "Installer compilation failed (exit $LASTEXITCODE)." }
Write-Host "`nWindows installer: $output"
