param(
    [ValidateSet('auto', 'arm64', 'x64')][string]$Architecture = 'auto',
    [switch]$Test
)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$tools = Join-Path $env:LOCALAPPDATA 'Speakaloud\build-tools'
$hostArch = if ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString() -eq 'Arm64') { 'arm64' } else { 'x64' }
if ($Architecture -eq 'auto') { $Architecture = $hostArch }
$hostTriple = if ($hostArch -eq 'arm64') { 'aarch64' } else { 'x86_64' }
$targetArch = if ($Architecture -eq 'arm64') { 'aarch64' } else { 'x86_64' }
$target = "$targetArch-pc-windows-gnullvm"
$toolchain = "stable-$hostTriple-pc-windows-gnullvm"
$env:CARGO_HOME = Join-Path $tools 'rust\cargo'
$env:RUSTUP_HOME = Join-Path $tools 'rust\rustup'
$env:CARGO_TARGET_DIR = Join-Path $tools 'rust-target'
$cargo = Join-Path $env:CARGO_HOME 'bin\cargo.exe'
$rustup = Join-Path $env:CARGO_HOME 'bin\rustup.exe'

function Download([string]$Url, [string]$Path, [string]$Hash = '') {
    if (!(Test-Path -LiteralPath $Path)) {
        New-Item -ItemType Directory -Force -Path (Split-Path $Path) | Out-Null
        Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $Path
    }
    if ($Hash -and (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ine $Hash) {
        throw "Checksum mismatch: $Path"
    }
}
function Check-NativeExit([string]$What) {
    if ($LASTEXITCODE -ne 0) { throw "$What failed (exit $LASTEXITCODE)." }
}

if (!(Test-Path -LiteralPath $rustup)) {
    $installer = Join-Path $tools 'rust\rustup-init.exe'
    $url = "https://static.rust-lang.org/rustup/dist/$hostTriple-pc-windows-msvc/rustup-init.exe"
    Download $url $installer
    $hashText = (Invoke-WebRequest -UseBasicParsing "$url.sha256").Content
    $hash = ($hashText.Trim() -split '\s+')[0]
    if ((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash -ine $hash) { throw 'Rust bootstrap checksum mismatch.' }
    $env:RUSTUP_INIT_SKIP_MSVC_CHECK = 'yes'
    & $installer -y --no-modify-path --profile minimal --default-toolchain $toolchain
    Check-NativeExit 'Installing Rust'
}
$llvm = Join-Path $tools 'llvm-mingw'
if (!(Test-Path -LiteralPath (Join-Path $llvm "bin\$targetArch-w64-mingw32-clang.exe"))) {
    $name = "llvm-mingw-20261215-ucrt-$hostTriple"
    $zip = Join-Path $tools "$name.zip"
    $hash = if ($hostArch -eq 'arm64') { '229E7EE3A76C1A8A1814691508BBD1671976262F7B63B9C260AEAC3BAD047BC6' } else { '' }
    Download "https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/$name.zip" $zip $hash
    Expand-Archive -LiteralPath $zip -DestinationPath $tools -Force
    Move-Item -LiteralPath (Join-Path $tools $name) -Destination $llvm
}
$env:PATH = (Join-Path $llvm 'bin') + ';' + (Join-Path $env:CARGO_HOME 'bin') + ';' + $env:PATH
& $rustup toolchain install $toolchain --profile minimal
Check-NativeExit 'Selecting Rust host'
& $rustup target add $target --toolchain $toolchain
Check-NativeExit 'Installing target standard library'
[Environment]::SetEnvironmentVariable("CARGO_TARGET_$($target.ToUpper().Replace('-', '_'))_LINKER", "$targetArch-w64-mingw32-clang", 'Process')

$vendor = Join-Path $root "vendor\win-$Architecture"
if (!(Test-Path -LiteralPath (Join-Path $vendor 'bin\pdfium.dll'))) {
    New-Item -ItemType Directory -Force -Path $vendor | Out-Null
    $pdf = Join-Path $tools "pdfium-8206-win-$Architecture.tgz"
    $hash = if ($Architecture -eq 'arm64') { '3CC5480AE11832940B54D974B7F1030FB42503361AE8D9FFD235673D3C6CF93D' } else { '' }
    Download "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/8206/pdfium-win-$Architecture.tgz" $pdf $hash
    & tar -xzf $pdf -C $vendor
    Check-NativeExit 'Extracting PDFium'
}
$runtime = Join-Path $vendor 'bin'
$packageName = "org.k2fsa.sherpa.onnx.runtime.win-$Architecture"
$cached = Join-Path $env:USERPROFILE ".nuget\packages\$packageName\1.12.20\runtimes\win-$Architecture\native"
if (!(Test-Path -LiteralPath (Join-Path $cached 'sherpa-onnx-c-api.dll'))) {
    $package = Join-Path $tools "$packageName.1.12.20.zip"
    Download "https://api.nuget.org/v3-flatcontainer/$packageName/1.12.20/$packageName.1.12.20.nupkg" $package
    $extract = Join-Path $tools "$packageName-1.12.20"
    Expand-Archive -LiteralPath $package -DestinationPath $extract -Force
    $cached = Join-Path $extract "runtimes\win-$Architecture\native"
}
foreach ($dll in @('sherpa-onnx-c-api.dll', 'onnxruntime.dll')) {
    Copy-Item -LiteralPath (Join-Path $cached $dll) -Destination (Join-Path $runtime $dll) -Force
}

Push-Location $root
try {
    if ($Test) {
        & $rustup component add rustfmt clippy --toolchain $toolchain
        Check-NativeExit 'Installing Rust validation tools'
        & $cargo "+$toolchain" fmt -- --check
        Check-NativeExit 'Rust formatting'
        $previousRuntime = $env:SPEAKALOUD_RUNTIME_DIR
        try {
            $env:SPEAKALOUD_RUNTIME_DIR = $runtime
            & $cargo "+$toolchain" test --locked --target $target --lib
            Check-NativeExit 'Rust tests'
        } finally {
            $env:SPEAKALOUD_RUNTIME_DIR = $previousRuntime
        }
        & $cargo "+$toolchain" clippy --locked --target $target --all-targets -- -D warnings
        Check-NativeExit 'Rust lint'
    }
    & $cargo "+$toolchain" build --locked --release --target $target
    Check-NativeExit 'Rust release build'
    $out = Join-Path $root "artifacts\win-$Architecture"
    New-Item -ItemType Directory -Force -Path $out | Out-Null
    Copy-Item -LiteralPath (Join-Path $env:CARGO_TARGET_DIR "$target\release\KeySpeak.exe") -Destination $out -Force
    foreach ($dll in @('pdfium.dll', 'sherpa-onnx-c-api.dll', 'onnxruntime.dll')) {
        Copy-Item -LiteralPath (Join-Path $runtime $dll) -Destination $out -Force
    }
    $licenses = Join-Path $out 'licenses'
    New-Item -ItemType Directory -Force -Path $licenses | Out-Null
    Copy-Item -LiteralPath (Join-Path $vendor 'LICENSE') -Destination (Join-Path $licenses 'PDFium-LICENSE.txt') -Force
    if (!(Test-Path -LiteralPath (Join-Path $licenses 'pdfium'))) {
        Copy-Item -LiteralPath (Join-Path $vendor 'licenses') -Destination (Join-Path $licenses 'pdfium') -Recurse -Force
    }
    $noticeCache = Join-Path $tools 'licenses'
    $nativeNotices = @{
        'sherpa-onnx-LICENSE.txt' = 'https://raw.githubusercontent.com/k2-fsa/sherpa-onnx/v1.12.20/LICENSE'
        'ONNX-Runtime-LICENSE.txt' = 'https://raw.githubusercontent.com/microsoft/onnxruntime/8f5c79c/LICENSE'
        'ONNX-Runtime-ThirdPartyNotices.txt' = 'https://raw.githubusercontent.com/microsoft/onnxruntime/8f5c79c/ThirdPartyNotices.txt'
        'eSpeak-NG-COPYING.txt' = 'https://raw.githubusercontent.com/csukuangfj/espeak-ng/f6fed6c58b5e0998b8e68c6610125e2d07d595a7/COPYING'
        'Piper-phonemize-LICENSE.txt' = 'https://raw.githubusercontent.com/csukuangfj/piper-phonemize/78a788e0b719013401572d70fef372e77bff8e43/LICENSE.md'
    }
    foreach ($notice in $nativeNotices.GetEnumerator()) {
        $file = Join-Path $noticeCache $notice.Key
        Download $notice.Value $file
        Copy-Item -LiteralPath $file -Destination $licenses -Force
    }
    $metadataText = & $cargo "+$toolchain" metadata --locked --format-version 1 --filter-platform $target
    Check-NativeExit 'Reading Rust dependency notices'
    $metadata = $metadataText | ConvertFrom-Json
    $inventory = @()
    foreach ($package in $metadata.packages) {
        if ($package.name -eq 'speakaloud-rust') { continue }
        $inventory += "$($package.name) $($package.version) | $($package.license) | $($package.repository)"
        $folder = Split-Path $package.manifest_path
        $packageOut = Join-Path $licenses "rust\$($package.name)-$($package.version)"
        foreach ($file in (Get-ChildItem -LiteralPath $folder -File | Where-Object { $_.Name -match '^(LICENSE|COPYING|NOTICE)' })) {
            New-Item -ItemType Directory -Force -Path $packageOut | Out-Null
            Copy-Item -LiteralPath $file.FullName -Destination $packageOut -Force
        }
    }
    $inventory | Set-Content -LiteralPath (Join-Path $licenses 'rust-dependencies.txt') -Encoding UTF8
    if (Test-Path -LiteralPath (Join-Path $root 'THIRD-PARTY-NOTICES.txt')) {
        Copy-Item -LiteralPath (Join-Path $root 'THIRD-PARTY-NOTICES.txt') -Destination $out -Force
    }
    Write-Host "`nPortable Rust build: $out"
} finally {
    Pop-Location
}
