param([ValidateSet('keys', 'starts')] [string] $Part)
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
git apply --whitespace=nowarn "../$Part-without.patch"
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
$targets = if ($Part -eq 'keys') { 'ladybird','test-web','TestUIQt','TestLibWebCommon' }
    else { 'ladybird','WebDriver','TestLibWebView','TestLibCore','TestLibIPC' }
New-Item -ItemType Directory -Force ../results | Out-Null
$PSNativeCommandUseErrorActionPreference = $false

function Invoke-Build($name) {
    cmake --build Build/release --target @targets --parallel 4 -- -k 0 2>&1 | Tee-Object "../results/build-$name.log" | Select-String -Pattern 'error|FAILED|^\[\d+00/' | ForEach-Object Line
    $script:built = $LASTEXITCODE -eq 0
    "== build ${name}: $(if ($built) { 'ok' } else { 'FAILED' })"
}

# Each test runs in a process of its own, and never for longer than five minutes.
function Invoke-Test($phase, $expected, $directory, $program, $arguments) {
    $script:number++
    $log = "$env:GITHUB_WORKSPACE\results\$phase-$number-$program.log"
    $process = Start-Process "$PWD\Build\release\bin\$program.exe" -ArgumentList $arguments -WorkingDirectory "$PWD\$directory" -RedirectStandardOutput $log -RedirectStandardError "$log.err" -PassThru
    $null = $process.Handle
    if (!$process.WaitForExit(300000)) {
        taskkill /PID $process.Id /T /F | Out-Null
        $seen = 'TIMED OUT'
    } else {
        $seen = if ($process.ExitCode) { 'fails' } else { 'passes' }
    }
    $verdict = if ($seen -eq $expected) { 'as expected' } else { $script:bad++; "NOT as expected ($expected)" }
    "== $phase ${program} ${arguments}: $seen, $verdict"
    Get-Content $log, "$log.err" -Tail 40 | ForEach-Object { "   $_" }
}

# The programs report on their own if what they saw was expected.
function Invoke-Check($name, $expected) {
    python -u @args 2>&1 | Tee-Object "$env:GITHUB_WORKSPACE\results\$name.txt" | Out-Host
    $seen = if ($LASTEXITCODE) { 'fails' } else { 'passes' }
    if ($seen -ne $expected) { $script:bad++ }
    "== ${name}: $seen$(if ($seen -ne $expected) { ", NOT as expected ($expected)" })"
}

function Invoke-Change($name) {
    git apply --whitespace=nowarn "../$name.patch"
    if ($LASTEXITCODE) { throw "$name does not apply" }
    Invoke-Build $name
    if (!$built) { throw "$name does not build" }
}

$number = 0
$bad = 0
$bin = (New-Item -ItemType Directory -Force Build/release/bin).FullName
Invoke-Build 'without'
if (!$built) { throw 'The tests do not build without the fix' }

if ($Part -eq 'keys') {
    powershell -NoProfile -Command 'Set-WinUserLanguageList en-US, de-DE, es-ES -Force; Get-WinUserLanguageList | Select-Object LanguageTag, InputMethodTips | Format-Table'
    $chrome = "$env:ProgramFiles\Google\Chrome\Application\chrome.exe"
    "Chrome $((Get-Item $chrome).VersionInfo.ProductVersion)"
    Invoke-Check 'Chrome' 'passes' ../keys/check.py Chrome $chrome "--user-data-dir=$env:RUNNER_TEMP\chrome" --no-first-run --no-default-browser-check
    Invoke-Check 'Firefox' 'passes' ../keys/check.py Firefox geckodriver "$env:GECKOWEBDRIVER\geckodriver.exe"

    function Invoke-Keys($phase, $expected) {
        $profileDirectory = "$env:RUNNER_TEMP\$phase"
        New-Item -ItemType Directory -Force "$profileDirectory\config" | Out-Null
        '{"firstRunComplete": true}' | Set-Content "$profileDirectory\config\Settings.json"
        Invoke-Test $phase $expected 'Tests/LibWebCommon' 'TestLibWebCommon' '--suite TestKeyEvent'
        Invoke-Test $phase $expected 'Tests/UI/Qt' 'TestUIQt' '--suite TestKeyEventModifiers'
        $tests = '-j 1 --test-path Tests/LibWeb --results-dir ../results/web-{0} -f *UIEvents/AltGraph.html -f *UIEvents/KeyEvent-key-codes.html' -f $phase
        Invoke-Test $phase $expected '.' 'test-web' $tests
        Invoke-Check "Ladybird-$phase" $expected ../keys/check.py "Ladybird-$phase" "$bin\ladybird.exe" --profile-path $profileDirectory
    }
    Invoke-Keys 'without' 'fails'
    Invoke-Change 'keys'
    Invoke-Keys 'with' 'passes'
} else {
    $newTests = 'browser_starts_and_quits_without_unix_sockets', 'startup_without_unix_sockets_looks_at_the_process_in_the_pid_file'
    foreach ($name in $newTests) { Invoke-Test 'without' 'fails' 'Tests/LibWebView' 'TestLibWebView' $name }
    Invoke-Check 'starts-without' 'passes' ../starts/check.py without $bin $PWD
    Invoke-Change 'starts-1'
    Invoke-Test 'step-1' 'passes' 'Tests/LibWebView' 'TestLibWebView' '--suite TestProfile'
    Invoke-Check 'starts-step-1' 'passes' ../starts/check.py step-1 $bin $PWD
    Invoke-Change 'starts-2'
    Invoke-Test 'step-2' 'passes' 'Tests/LibCore' 'TestLibCore' '--suite TestLibCoreStream'
    Invoke-Test 'step-2' 'passes' 'Tests/LibCore' 'TestLibCore' '--suite TestLibCoreNotifierWindows'
    Invoke-Test 'step-2' 'passes' 'Tests/LibCore' 'TestLibCore' '--suite TestLibCoreProcessHandles'
    Invoke-Test 'step-2' 'passes' 'Tests/LibIPC' 'TestLibIPC' '--suite TestTransportWindows'
    Invoke-Test 'step-2' 'passes' 'Tests/LibWebView' 'TestLibWebView' '--suite TestProfile'
    Invoke-Check 'starts-step-2' 'passes' ../starts/check.py step-2 $bin $PWD
}
sccache --show-stats
"== $bad results not as expected"
exit [int]($bad -gt 0)
