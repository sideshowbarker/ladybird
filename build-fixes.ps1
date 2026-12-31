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
git apply --whitespace=nowarn ../fixes-tests.patch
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
$targets = 'ladybird','TestHyperlinkLabelWindows','TestUIQt','TestLibCore','TestLibWebView'
New-Item -ItemType Directory -Force ../results | Out-Null
$PSNativeCommandUseErrorActionPreference = $false

function Invoke-Build($name) {
    cmake --build Build/release --target @targets --parallel 4 -- -k 0 2>&1 | Tee-Object "../results/build-$name.log" | Select-String -Pattern 'error|FAILED|^\[\d+00/' | ForEach-Object Line
    $script:built = $LASTEXITCODE -eq 0
    "== build ${name}: $(if ($built) { 'ok' } else { 'FAILED' })"
}

# Each test runs in a process of its own, and never for longer than two minutes.
function Invoke-Test($phase, $directory, $program, $name) {
    $log = "$env:GITHUB_WORKSPACE\results\$phase-$program-$name.log"
    $process = Start-Process "$PWD\Build\release\bin\$program.exe" -ArgumentList $name -WorkingDirectory "$PWD\$directory" -RedirectStandardOutput $log -RedirectStandardError "$log.err" -PassThru
    $null = $process.Handle
    if (!$process.WaitForExit(120000)) {
        taskkill /PID $process.Id /T /F | Out-Null
        "== $phase ${program} ${name}: TIMED OUT"
    } else {
        "== $phase ${program} ${name}: exit $('0x{0:x}' -f $process.ExitCode)"
    }
    Get-Content $log, "$log.err" -Tail 40 | ForEach-Object { "   $_" }
}

function Invoke-Tests($phase) {
    foreach ($line in Get-Content ../fixes-tests.txt) {
        $directory, $program, $name = $line -split ' '
        Invoke-Test $phase $directory $program $name
    }
}

Invoke-Build 'without'
if (!$built) { throw 'The tests do not build without the fixes' }
Invoke-Tests 'without'
git apply --whitespace=nowarn ../fixes.patch
if ($LASTEXITCODE) { throw 'The fixes do not apply' }
Invoke-Build 'with'
if (!$built) { throw 'The fixes do not build' }
Invoke-Tests 'with'
sccache --show-stats
