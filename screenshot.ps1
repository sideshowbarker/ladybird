param([string] $Path, [int] $Left, [int] $Top, [int] $Right, [int] $Bottom)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
if ($Right) {
    $width = $Right - $Left
    $height = $Bottom - $Top
} else {
    Add-Type -AssemblyName System.Windows.Forms
    $bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $width = $bounds.Width
    $height = $bounds.Height
    $Left = $bounds.Left
    $Top = $bounds.Top
}
$bitmap = New-Object System.Drawing.Bitmap $width, $height
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$graphics.CopyFromScreen($Left, $Top, 0, 0, $bitmap.Size)
$graphics.Dispose()
if ($Right) { $bitmap.Save($Path, [System.Drawing.Imaging.ImageFormat]::Bmp) }
else { $bitmap.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png) }
$bitmap.Dispose()
