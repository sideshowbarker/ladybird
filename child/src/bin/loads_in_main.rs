//! Loads libraries in main(), and says which one fails, and why.

use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;

const LOAD_LIBRARY_SEARCH_APPLICATION_DIR: u32 = 0x200;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
}

fn load(name: &str, flags: u32) {
    let wide: Vec<u16> = OsStr::new(name).encode_wide().chain([0]).collect();
    // SAFETY: The name ends with a null.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) };
    if module.is_null() {
        println!("    {name}: {}", std::io::Error::last_os_error());
    } else {
        println!("    {name}: loaded");
    }
}

fn main() {
    println!("    reached main()");
    for name in [
        "gdi32.dll",
        "user32.dll",
        "d3d11.dll",
        "d3d9.dll",
        "dcomp.dll",
        "d3dcompiler_47.dll",
    ] {
        load(name, LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    for name in ["failing.dll", "wrapper.dll"] {
        load(name, LOAD_LIBRARY_SEARCH_APPLICATION_DIR);
    }
}
