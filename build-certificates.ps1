$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
Import-Module "$vs\Common7\Tools\Microsoft.VisualStudio.DevShell.dll"
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
$env:PATH = "C:\Program Files\LLVM\bin;$env:PATH"
if (!(clang-cl --version | Select-String 'clang version 22\.1\.8')) {
    choco upgrade llvm -y --no-progress --allow-downgrade --version=22.1.8
}
choco install sccache pkgconfiglite -y --no-progress
clang-cl --version
if (!(clang-cl --version | Select-String 'clang version 22\.1\.8')) { throw 'Wrong compiler' }
Set-Location source
git apply --whitespace=nowarn ../page.patch
git apply --whitespace=nowarn ../certificates.patch
$env:LADYBIRD_SOURCE_DIR = "$PWD"
$env:VCPKG_ROOT = "$PWD\Build\vcpkg-release"
$env:VCPKG_MAX_CONCURRENCY = '4'
$env:CARGO_BUILD_JOBS = '3'
$env:CMAKE_BUILD_PARALLEL_LEVEL = '4'
$env:VCPKG_BINARY_SOURCES = ''
$env:X_VCPKG_ASSET_SOURCES = ''
$environment = 'Meta/CMake/environment.cmake'
$contents = Get-Content $environment -Raw
$contents = $contents -replace 'set\(asset_sources "clear;x-azurl,[^"]+"\)', 'set(asset_sources "clear")'
if ($contents.Contains('vcpkg-assets.')) { throw 'Asset mirror still enabled' }
$contents.Replace('--no-print-usage', '--no-print-usage;--clean-buildtrees-after-build;--clean-packages-after-build') | Set-Content $environment
rustup toolchain install
rustc -V
$venv = python Meta/Utils/python_environment.py --print-bin
$env:PATH = "$venv;$env:PATH"
python Meta/ladybird.py vcpkg --preset Release -j 4
$cache = (Get-Command sccache.exe).Source
sccache --start-server
cmake --preset Release -B Build/release -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF `
    -DLADYBIRD_ENABLE_LTO=OFF -DLADYBIRD_BASELINE_CPU_TARGET=ON -DINCLUDE_WASM_SPEC_TESTS=OFF `
    "-DCMAKE_C_COMPILER_LAUNCHER=$cache" "-DCMAKE_CXX_COMPILER_LAUNCHER=$cache" `
    "-DRUSTC_WRAPPER=$cache" "-DPython3_EXECUTABLE=$venv\python.exe"
cmake --build Build/release --target ladybird WebDriver --parallel 4
sccache --show-stats
Set-Location Build/release
foreach ($file in 'bin/ladybird.exe','bin/ladybird-driver.exe','bin/page_provider.dll','bin/platforms/qwindows.dll','share/Lagom') {
    if (!(Test-Path $file)) { throw "Missing $file" }
}
7z a -tzip -mx=1 "$env:GITHUB_WORKSPACE\runtime.zip" bin share/Lagom '-xr!*.pdb' '-xr!*.lib' '-xr!*.exp'
