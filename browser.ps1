# Runs the released browser on the page, as it is and with CPU painting, and prints the GPU memory meanwhile.
$ErrorActionPreference = 'Stop'
$installer = "$env:RUNNER_TEMP\ladybird.exe"
Invoke-WebRequest 'https://download.ladybird.org/windows/2026.53.0/ladybird-2026.53.0-Windows-x64.exe' -OutFile $installer
if ((Get-FileHash $installer).Hash -ne '85115a546c21ca76d06085b0e9f901cca710f47da6d627a4e3cb2415b09cd060') { throw 'Wrong file' }
$directory = "$env:RUNNER_TEMP\browser"
$setup = Start-Process $installer -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/CURRENTUSER',"/DIR=$directory" -PassThru
if (!$setup.WaitForExit(180000)) { throw 'The installer did not finish' }
$browser = Get-ChildItem $directory -Recurse -Filter ladybird.exe | Select-Object -First 1
if (!$browser) { throw 'No browser was installed' }
Get-Process ladybird* | Stop-Process -Force
$surfaces = "$PWD\target\release\surfaces.exe"
$page = ([Uri]"$PWD\page.html").AbsoluteUri

function Show($name, $extra) {
    "== $name"
    $log = "$env:RUNNER_TEMP\$name.log"
    # A new profile would show the Welcome page in front of this one.
    $profile_directory = "$env:RUNNER_TEMP\profile-$name"
    New-Item -ItemType Directory -Force "$profile_directory\config" | Out-Null
    Set-Content "$profile_directory\config\Settings.json" '{"firstRunComplete": true}'
    $arguments = @('--profile-path', $profile_directory) + $extra + @($page)
    $process = Start-Process $browser.FullName -ArgumentList $arguments -RedirectStandardOutput "$log.out" -RedirectStandardError $log -PassThru
    & $surfaces watch 100 ladybird
    Get-Process ladybird* | Group-Object Name | ForEach-Object { "   $($_.Count) $($_.Name)" }
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $bounds = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = New-Object Drawing.Bitmap $bounds.Width, $bounds.Height
    [Drawing.Graphics]::FromImage($image).CopyFromScreen(0, 0, 0, 0, $image.Size)
    # How many different colors are on the screen says if the page was drawn.
    $colors = @{}
    for ($x = 0; $x -lt $image.Width; $x += 16) { for ($y = 0; $y -lt $image.Height; $y += 16) { $colors[$image.GetPixel($x, $y).ToArgb()] = 1 } }
    "   screen $($image.Width)x$($image.Height), $($colors.Count) colors"
    Get-Process ladybird* | Stop-Process -Force
    Start-Sleep 4
    & $surfaces watch 1
    Get-Content $log, "$log.out" -ErrorAction SilentlyContinue | Select-String 'Compositor|composition|Direct3D|GPU' | Select-Object -First 30 | ForEach-Object { "   $_" }
}

Show 'as-it-is' @()
Show 'cpu-painting' @('--force-cpu-painting')
