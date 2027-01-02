//! A library whose start fails where the environment says so.

use std::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetEnvironmentVariableA(name: *const u8, buffer: *mut u8, size: u32) -> u32;
}

const DLL_PROCESS_ATTACH: u32 = 1;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    let mut value = [0u8; 8];
    // SAFETY: The name ends with a null, and the buffer is as long as it says.
    let length = unsafe { GetEnvironmentVariableA(c"FAIL_AT_START".as_ptr().cast(), value.as_mut_ptr(), 8) };
    i32::from(reason != DLL_PROCESS_ATTACH || length == 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn failing_probe() -> u32 {
    1
}
