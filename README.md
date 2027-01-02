# GPU memory test for Windows

Shows a small window with a changing color in five ways, for 12 seconds each, and prints how much GPU memory `dwm.exe`
takes meanwhile, and how much of it `dwm.exe` keeps after the window is gone. A way ends early once `dwm.exe` has grown
by 300 MB.

It's for https://github.com/LadybirdBrowser/ladybird/issues/21306. All of its code is in `src/main.rs`. It only reads
performance counters, needs no administrator rights, writes no files, and doesn't use the network.

To build and run it, with Rust from https://rustup.rs:

    cargo run --release
