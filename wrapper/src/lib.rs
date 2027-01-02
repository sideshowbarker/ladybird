//! A library that needs the failing one.

#[link(name = "failing", kind = "raw-dylib")]
unsafe extern "C" {
    fn failing_probe() -> u32;
}

#[unsafe(no_mangle)]
pub extern "C" fn wrapper_probe() -> u32 {
    // SAFETY: It takes nothing, and only returns a number.
    unsafe { failing_probe() + 1 }
}
