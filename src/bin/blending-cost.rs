// Measures what the desktop compositor spends on scrolling tiles that show opaque pixels, once when it knows that they
// are opaque, and once when it blends them with what's behind them.
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Performance::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{IUnknown, Interface, PCWSTR, Result, w};
use windows_numerics::Matrix3x2;

const SIZES: [(u32, u32); 2] = [(1920, 1080), (3840, 2160)];
const TILE: (u32, u32) = (1024, 512);
const TIME_PER_RUN: Duration = Duration::from_secs(8);
const ROUNDS: u32 = 4;

#[derive(Clone, Copy)]
enum Tiles {
    Absent,
    Opaque,
    Blended,
}

const KINDS: [(Tiles, &str); 3] =
    [(Tiles::Absent, "no tiles"), (Tiles::Opaque, "opaque tiles"), (Tiles::Blended, "blended tiles")];

struct Load {
    query: PDH_HQUERY,
    processor: PDH_HCOUNTER,
    graphics: PDH_HCOUNTER,
    id: PDH_HCOUNTER,
}

impl Load {
    fn start() -> Self {
        let (mut query, mut processor, mut graphics, mut id) = Default::default();
        unsafe {
            PdhOpenQueryW(PCWSTR::null(), 0, &mut query);
            PdhAddEnglishCounterW(query, w!("\\Process(dwm*)\\% Processor Time"), 0, &mut processor);
            PdhAddEnglishCounterW(query, w!("\\Process(dwm*)\\ID Process"), 0, &mut id);
            PdhAddEnglishCounterW(query, w!("\\GPU Engine(*)\\Utilization Percentage"), 0, &mut graphics);
            PdhCollectQueryData(query);
        }
        Self { query, processor, graphics, id }
    }

    fn values(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
        unsafe {
            let (mut size, mut count) = (0, 0);
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
            let mut buffer = vec![0u64; size as usize / 8 + 1];
            let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
                return Vec::new();
            }
            std::slice::from_raw_parts(items, count as usize)
                .iter()
                .map(|item| (item.szName.to_string().unwrap_or_default(), item.FmtValue.Anonymous.doubleValue))
                .collect()
        }
    }

    /// The use of one processor core, and of the GPU's engines, in percent since the start.
    fn finish(self) -> (f64, f64) {
        unsafe { PdhCollectQueryData(self.query) };
        let processor = Self::values(self.processor).iter().map(|(_, value)| value).sum();
        let prefixes: Vec<_> = Self::values(self.id).iter().map(|(_, id)| format!("pid_{}_", *id as u32)).collect();
        let graphics = Self::values(self.graphics)
            .iter()
            .filter(|(name, _)| prefixes.iter().any(|prefix| name.starts_with(prefix)))
            .map(|(_, value)| value)
            .sum();
        unsafe { PdhCloseQuery(self.query) };
        (processor, graphics)
    }
}

fn graphics_device() -> Result<ID3D11Device> {
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let mut index = 0;
        loop {
            let adapter = factory.EnumAdapters1(index)?;
            index += 1;
            let mut device = None;
            let created = D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            );
            if let (Ok(()), Some(device)) = (created, device) {
                let name = adapter.GetDesc1()?.Description;
                println!("GPU: {}", String::from_utf16_lossy(&name).trim_end_matches('\0'));
                return Ok(device);
            }
        }
    }
}

fn composition_texture(
    d3d11: &ID3D11Device,
    device: &IDCompositionDevice4,
    (width, height): (u32, u32),
    shade: f32,
    alpha: DXGI_ALPHA_MODE,
) -> Result<IDCompositionTexture> {
    let description = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
        ..Default::default()
    };
    unsafe {
        let (mut texture, mut view) = (None, None);
        d3d11.CreateTexture2D(&description, None, Some(&mut texture))?;
        let texture = texture.expect("a texture");
        d3d11.CreateRenderTargetView(&texture, None, Some(&mut view))?;
        let context = d3d11.GetImmediateContext()?;
        context.ClearRenderTargetView(&view.expect("a view"), &[shade, 0.3, 0.4, 1.0]);
        context.Flush();
        let shown = device.CreateCompositionTexture(&texture)?;
        shown.SetAlphaMode(alpha)?;
        Ok(shown)
    }
}

fn pump() {
    unsafe {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// Scrolls the tiles for a while. Returns the frames per second, and the desktop compositor's use of processor and GPU.
fn scroll(d3d11: &ID3D11Device, size: (u32, u32), tiles: Tiles) -> Result<(f64, f64, f64)> {
    unsafe {
        let extra = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        let (width, height) = (size.0 as i32, size.1 as i32);
        let style = WS_POPUP | WS_VISIBLE;
        let window =
            CreateWindowExW(extra, w!("cost"), w!("cost"), style, 0, 0, width, height, None, None, None, None)?;
        let device: IDCompositionDesktopDevice = DCompositionCreateDevice3(None::<&IUnknown>)?;
        let composition: IDCompositionDevice4 = device.cast()?;
        let target = device.CreateTargetForHwnd(window, true)?;
        let root = device.CreateVisual()?;
        root.SetContent(&composition_texture(d3d11, &composition, size, 0.9, DXGI_ALPHA_MODE_IGNORE)?)?;
        root.SetClip2(&D2D_RECT_F { right: size.0 as f32, bottom: size.1 as f32, ..Default::default() })?;
        target.SetRoot(&root)?;
        let page = device.CreateVisual()?;
        root.AddVisual(&page, true, None)?;
        let (across, down) = (TILE.0 - 2, TILE.1 - 2);
        let alpha = match tiles {
            Tiles::Absent => None,
            Tiles::Opaque => Some(DXGI_ALPHA_MODE_IGNORE),
            Tiles::Blended => Some(DXGI_ALPHA_MODE_PREMULTIPLIED),
        };
        if let Some(alpha) = alpha {
            for (index, top) in (0..size.1 + down).step_by(down as usize).enumerate() {
                for (column, left) in (0..size.0).step_by(across as usize).enumerate() {
                    let tile = device.CreateVisual()?;
                    let shade = ((index * 3 + column) % 7) as f32 / 10.0;
                    tile.SetContent(&composition_texture(d3d11, &composition, TILE, shade, alpha)?)?;
                    tile.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
                    tile.SetBorderMode(DCOMPOSITION_BORDER_MODE_HARD)?;
                    let (right, bottom) = ((across + 1) as f32, (down + 1) as f32);
                    tile.SetClip2(&D2D_RECT_F { left: 1.0, top: 1.0, right, bottom })?;
                    tile.SetTransform2(&Matrix3x2::translation(left as f32 - 1.0, top as f32 - 1.0))?;
                    page.AddVisual(&tile, true, None)?;
                }
            }
        }
        device.Commit()?;
        let mut frames = 0u32;
        let mut step = || -> Result<()> {
            pump();
            frames += 1;
            page.SetTransform2(&Matrix3x2::translation(0.0, -((frames * 6 % down) as f32)))?;
            // Keeps the desktop compositor at work in every frame, also without tiles.
            root.SetOffsetX2((frames % 2) as f32 * 0.001)?;
            device.Commit()?;
            DwmFlush()
        };
        let warm_up = Instant::now();
        while warm_up.elapsed() < Duration::from_secs(1) {
            step()?;
        }
        let load = Load::start();
        let start = Instant::now();
        let mut shown = 0u32;
        while start.elapsed() < TIME_PER_RUN {
            step()?;
            shown += 1;
        }
        let elapsed = start.elapsed();
        let (processor, graphics) = load.finish();
        target.SetRoot(None::<&IDCompositionVisual>)?;
        device.Commit()?;
        DestroyWindow(window)?;
        Ok((f64::from(shown) / elapsed.as_secs_f64(), processor, graphics))
    }
}

/// Gives the screen the wanted size, if it can have it. Returns its size afterward.
fn set_screen_size((width, height): (u32, u32)) -> (i32, i32) {
    unsafe {
        let mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            dmPelsWidth: width,
            dmPelsHeight: height,
            dmFields: DM_PELSWIDTH | DM_PELSHEIGHT,
            ..Default::default()
        };
        let result = ChangeDisplaySettingsW(Some(&mode), CDS_FULLSCREEN);
        if result != DISP_CHANGE_SUCCESSFUL {
            println!("The screen can't be {width}x{height}: {}", result.0);
        }
        std::thread::sleep(Duration::from_secs(2));
        (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
    }
}

fn main() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), lpszClassName: w!("cost"), ..Default::default() };
        RegisterClassW(&class);
    }
    let d3d11 = graphics_device()?;
    for size in SIZES {
        let screen = set_screen_size(size);
        println!("\nWindow {}x{} on a screen of {}x{}:", size.0, size.1, screen.0, screen.1);
        let mut sums = [(0.0, 0.0, 0.0); KINDS.len()];
        for round in 1..=ROUNDS {
            for (index, (tiles, name)) in KINDS.into_iter().enumerate() {
                let (rate, processor, graphics) = scroll(&d3d11, size, tiles)?;
                // The use of one core in percent, divided by the frames per second, times 10, is milliseconds per frame.
                let (per_frame, gpu_per_frame) = (processor * 10.0 / rate, graphics * 10.0 / rate);
                println!(
                    "  round {round}, {name:<13} {rate:>6.1} frames per second, processor {per_frame:>7.2} ms and GPU \
                     {gpu_per_frame:>6.2} ms per frame"
                );
                let sum = &mut sums[index];
                *sum = (sum.0 + rate, sum.1 + per_frame, sum.2 + gpu_per_frame);
            }
        }
        for ((_, name), (rate, processor, graphics)) in KINDS.into_iter().zip(sums) {
            let count = f64::from(ROUNDS);
            println!(
                "  average, {name:<13} {:>6.1} frames per second, processor {:>7.2} ms and GPU {:>6.2} ms per frame",
                rate / count,
                processor / count,
                graphics / count
            );
        }
    }
    unsafe { ChangeDisplaySettingsW(None, CDS_TYPE(0)) };
    Ok(())
}
