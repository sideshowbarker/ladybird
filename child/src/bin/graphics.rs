//! Has the graphics libraries in its import table, so the system loads them before main().

use std::ffi::c_void;

#[link(name = "d3d11", kind = "raw-dylib")]
unsafe extern "system" {
    fn D3D11CreateDevice();
}
#[link(name = "d3d9", kind = "raw-dylib")]
unsafe extern "system" {
    fn Direct3DCreate9();
}
#[link(name = "dcomp", kind = "raw-dylib")]
unsafe extern "system" {
    fn DCompositionCreateDevice3();
}
#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateCompatibleDC();
}

fn main() {
    let imported: [*const c_void; 4] = [
        D3D11CreateDevice as *const c_void,
        Direct3DCreate9 as *const c_void,
        DCompositionCreateDevice3 as *const c_void,
        CreateCompatibleDC as *const c_void,
    ];
    std::hint::black_box(imported);
    println!("    reached main()");
}
