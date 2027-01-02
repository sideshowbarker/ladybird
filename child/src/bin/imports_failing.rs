//! Has the failing library in its import table.

#[link(name = "failing", kind = "raw-dylib")]
unsafe extern "C" {
    fn failing_probe() -> u32;
}

fn main() {
    // SAFETY: It takes nothing, and only returns a number.
    println!("    reached main(), {}", unsafe { failing_probe() });
}
