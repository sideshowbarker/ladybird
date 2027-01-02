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
git apply --whitespace=nowarn ../session.patch
git apply --whitespace=nowarn ../diagnose.patch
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
$cache = (Get-Command sccache.exe).Source.Replace('\', '/')
sccache --start-server
cmake --preset Release -B Build/release -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=ON `
    -DLADYBIRD_ENABLE_LTO=OFF -DLADYBIRD_BASELINE_CPU_TARGET=ON -DINCLUDE_WASM_SPEC_TESTS=OFF `
    "-DCMAKE_C_COMPILER_LAUNCHER=$cache" "-DCMAKE_CXX_COMPILER_LAUNCHER=$cache" `
    "-DRUSTC_WRAPPER=$cache" "-DPython3_EXECUTABLE=$venv\python.exe"
$targets = @('ladybird')
New-Item -ItemType Directory -Force ../results | Out-Null
$PSNativeCommandUseErrorActionPreference = $false

function Invoke-Build($name) {
    cmake --build Build/release --target @targets --parallel 4 -- -k 0 2>&1 | Tee-Object "../results/build-$name.log" | Select-String -Pattern 'error|FAILED|^\[\d+00/' | ForEach-Object Line
    $script:built = $LASTEXITCODE -eq 0
    "== build ${name}: $(if ($built) { 'ok' } else { 'FAILED' })"
}

function Measure-Browser($name) {
    "== memory and picture, $name the fix"
    python -u ../tiles/measure.py (Resolve-Path Build/release/bin/ladybird.exe) "$env:RUNNER_TEMP\$name.picture"
    "== repaints, $name the fix"
    python -u ../tiles/repaints.py (Resolve-Path Build/release/bin/ladybird.exe)
}

Invoke-Build 'without'
if (!$built) { throw 'The base does not build' }
Measure-Browser 'without'
Copy-Item Build/release/bin Build/release/bin-without -Recurse
git apply --whitespace=nowarn ../tiles.patch
if ($LASTEXITCODE) { throw 'The fix does not apply' }
Invoke-Build 'with'
if (!$built) { throw 'The fix does not build' }
Measure-Browser 'with'
'== cost'
python -u ../tiles/cost.py (Resolve-Path Build/release/bin-without/ladybird.exe) (Resolve-Path Build/release/bin/ladybird.exe)
'== pictures'
python ../tiles/picture.py compare "$env:RUNNER_TEMP\without.picture" "$env:RUNNER_TEMP\with.picture"
python ../tiles/picture.py show "$env:RUNNER_TEMP\without.picture"
'== picture with the fix'
python ../tiles/picture.py show "$env:RUNNER_TEMP\with.picture"
'== tabs after the session ended'
python -u ../check-session.py (Resolve-Path Build/release/bin/ladybird.exe)
'== a tab moves to another window'
python -u ../tiles/move.py (Resolve-Path Build/release/bin/ladybird.exe)
git apply --whitespace=nowarn ../tiles-control.patch
if ($LASTEXITCODE) { throw 'The control does not apply' }
Invoke-Build 'control'
'== a tab moves to another window, with an alpha mode that fits only the newest frame'
python -u ../tiles/move.py (Resolve-Path Build/release/bin/ladybird.exe)
sccache --show-stats
