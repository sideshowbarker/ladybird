$Preset = 'Sanitizer'
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
Import-Module "$vs\Common7\Tools\Microsoft.VisualStudio.DevShell.dll"
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
$env:PATH = "$env:ProgramFiles\LLVM\bin;$env:PATH"
if (!(Get-Command clang-cl -ErrorAction SilentlyContinue) -or !(clang-cl --version | Select-String 'clang version 22\.1\.8')) {
    choco upgrade llvm -y --no-progress --allow-downgrade --version=22.1.8
}
choco install sccache pkgconfiglite -y --no-progress
clang-cl --version
if (!(clang-cl --version | Select-String 'clang version 22\.1\.8')) { throw 'Wrong compiler' }

Set-Location "$PSScriptRoot\..\source"
$env:LADYBIRD_SOURCE_DIR = "$PWD"
$env:VCPKG_ROOT = "$PWD\Build\vcpkg-$($Preset.ToLower())"
$env:VCPKG_MAX_CONCURRENCY = '4'
$env:CARGO_BUILD_JOBS = '3'
$env:CMAKE_BUILD_PARALLEL_LEVEL = '4'
$env:VCPKG_BINARY_SOURCES = ''
$env:X_VCPKG_ASSET_SOURCES = ''

# Use public upstream downloads and keep only the installed files and binary cache.
$environment = 'Meta/CMake/environment.cmake'
$contents = Get-Content $environment -Raw
$contents = $contents -replace 'set\(asset_sources "clear;x-azurl,[^"]+"\)', 'set(asset_sources "clear")'
if ($contents.Contains('vcpkg-assets.')) { throw 'Asset mirror still enabled' }
$contents.Replace('--no-print-usage', '--no-print-usage;--clean-buildtrees-after-build;--clean-packages-after-build') | Set-Content $environment

rustup toolchain install
rustc -V
$venv = python Meta/Utils/python_environment.py --print-bin
$env:PATH = "$venv;$env:PATH"
python Meta/ladybird.py vcpkg --preset $Preset -j 4

$cache = (Get-Command sccache.exe).Source
sccache --start-server
try {
    $build = "Build/$($Preset.ToLower())"
    $launcher = $cache.Replace('\', '/')
    cmake --preset $Preset -B $build -DBUILD_TESTING=ON -DLADYBIRD_BASELINE_CPU_TARGET=ON -DINCLUDE_WASM_SPEC_TESTS=OFF `
        "-DCMAKE_C_COMPILER_LAUNCHER=$launcher" "-DCMAKE_CXX_COMPILER_LAUNCHER=$launcher" "-DRUSTC_WRAPPER=$launcher" `
        "-DPython3_EXECUTABLE=$venv\python.exe"
    $logs = "$PSScriptRoot\..\logs"
    New-Item -ItemType Directory -Force $logs | Out-Null
    $env:ASAN_OPTIONS = "log_path=`"$($PWD.Path.Replace('\', '/'))/$build/asan.log`""

    foreach ($phase in 'without the fix', 'with the fix') {
        if ($phase -eq 'with the fix') { git apply --whitespace=nowarn "$PSScriptRoot\fix.patch" }
        cmake --build $build --parallel 4 --target test-web
        $left = [Math]::Floor(([long]$env:DEADLINE - [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()) / 60)
        $minutes = if ($phase -eq 'with the fix') { [Math]::Min(60, $left - 5) } else { [Math]::Min(40, ($left - 20) / 2) }
        if ($minutes -lt 10) { throw "Only $left minutes left: rerun the job, which starts from the saved objects" }
        python "$PSScriptRoot\stuck.py" --program "$PWD\$build\bin\test-web.exe" --name $phase.Replace(' ', '-') --minutes $minutes --logs $logs
    }
    Get-ChildItem $build -Filter 'asan.log.*' | Select-Object -First 3 | ForEach-Object { Write-Host "=== $($_.Name)"; Get-Content $_ -TotalCount 40 }
} finally {
    sccache --show-stats
    sccache --stop-server
}
