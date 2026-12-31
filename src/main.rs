//! Shows which ways to end a process on Windows reach its exception filter and its SIGABRT handler.
use std::alloc::{Layout, alloc, handle_alloc_error};
use std::ffi::{c_int, c_void};

unsafe extern "system" {
    fn SetUnhandledExceptionFilter(filter: extern "system" fn(*const *const u32) -> i32) -> *const c_void;
    fn TerminateProcess(process: *mut c_void, code: u32) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetStdHandle(which: u32) -> *mut c_void;
    fn WriteFile(file: *mut c_void, data: *const u8, length: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
}

unsafe extern "C" {
    fn signal(number: c_int, handler: extern "C" fn(c_int)) -> usize;
    #[link_name = "abort"]
    fn c_abort() -> !;
}

const SIGABRT: c_int = 22;

fn say(text: &[u8]) {
    let mut written = 0;
    unsafe {
        WriteFile(
            GetStdHandle(-11i32 as u32),
            text.as_ptr(),
            text.len() as u32,
            &mut written,
            std::ptr::null_mut(),
        )
    };
}

extern "system" fn on_exception(_: *const *const u32) -> i32 {
    say(b"exception filter ran\n");
    unsafe { TerminateProcess(GetCurrentProcess(), 101) };
    1
}

extern "C" fn on_abort(_: c_int) {
    say(b"SIGABRT handler ran\n");
    unsafe { TerminateProcess(GetCurrentProcess(), 102) };
}

fn too_big() -> Layout {
    Layout::from_size_align(isize::MAX as usize - 4096, 16).unwrap()
}

fn end(mode: &str) {
    match mode {
        "rust-abort" => std::process::abort(),
        "c-abort" => unsafe { c_abort() },
        "allocation" => {
            let layout = too_big();
            if unsafe { alloc(layout) }.is_null() {
                handle_alloc_error(layout);
            }
        }
        "vector" => drop(std::hint::black_box(Vec::<u8>::with_capacity(too_big().size()))),
        "panic" => panic!("on purpose"),
        "trap" => unsafe { std::arch::asm!("ud2") },
        "survived-allocation" => assert!(Vec::<u8>::new().try_reserve(too_big().size()).is_err()),
        _ => unreachable!(),
    }
}

fn main() {
    if let Some(mode) = std::env::args().nth(1) {
        unsafe {
            SetUnhandledExceptionFilter(on_exception);
            assert_ne!(signal(SIGABRT, on_abort), usize::MAX);
        }
        if mode.ends_with("-on-a-thread") {
            let mode = mode.trim_end_matches("-on-a-thread").to_string();
            std::thread::spawn(move || end(&mode)).join().unwrap();
        } else {
            end(&mode);
        }
        return;
    }
    for mode in [
        "trap",
        "c-abort",
        "rust-abort",
        "rust-abort-on-a-thread",
        "allocation",
        "vector",
        "panic",
        "survived-allocation",
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg(mode)
            .output()
            .unwrap();
        println!(
            "{mode}: exit {:#x}, handlers: {:?}, stderr: {:?}",
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim().replace('\n', " / ")
        );
    }
}
