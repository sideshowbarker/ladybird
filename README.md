# GPU memory test for Windows

Run `gpu-memory-test.exe` without arguments from a terminal. It covers the primary screen’s work area for six
15-second runs. Allow about two minutes. The window should change twice a second. Please keep other windows still
and save the terminal output, including the last table. Mention if the picture was missing or stopped changing.

This tests [Ladybird’s Windows GPU memory issue](https://github.com/LadybirdBrowser/ladybird/issues/21306).
The executable needs no administrator rights, writes no files, uses no network, and installs nothing.

| Run | What changes |
| --- | --- |
| `frame` | A full-size frame changes color in a borderless window. |
| `child` | Another process hosts the page in a layered child window with a translucent strip above it. |
| `tiles` | Six translucent tiles show changing bars across a centered 1920×1080 stage. |
| `scale` | A transform fits the stage to the work area. A rectangle clips the group to the stage. |
| `pack` | The two short bottom tiles use separate rectangles of one 1024×512 texture. |
| `fade` | DirectComposition applies 80% opacity to the whole tile group. |

Each run keeps the preceding changes. The bars stand in for changing text. A fresh process paints each run.
The program checks the shared GPU memory of `dwm.exe` before each picture and stops that run if the increase
reaches 300 MB. Memory can grow between readings. The output labels MiB as MB.

The picture rate is the average since the run started. Texture counts and “this program” cover the painting
process. “Held” counts the shared textures it still owns, including spares. The last table shows the change in
`dwm.exe` from before setup to four seconds after the windows close. Look for steady growth that survives
closing the windows. Other programs can affect that number. A failed run shows `NaN`.

## Building locally

All program code is in `src/main.rs`. On Windows with the MSVC Rust toolchain, use PowerShell to embed the
Windows compatibility manifest for layered child windows. The workflow embeds it too. Only the executable is
needed to run the test.

```powershell
$manifest = (New-TemporaryFile).FullName
try {
    @'
<assembly manifestVersion="1.0" xmlns="urn:schemas-microsoft-com:asm.v1">
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application>
  </compatibility>
</assembly>
'@ | Set-Content -Encoding ascii $manifest
    cargo rustc --release --locked -- -C link-arg=/MANIFEST:EMBED -C "link-arg=/MANIFESTINPUT:$manifest"
    if ($LASTEXITCODE -eq 0) { .\target\release\gpu-memory-test.exe }
} finally {
    Remove-Item -LiteralPath $manifest
}
```
