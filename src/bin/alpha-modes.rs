// Measures if the shared GPU memory of the desktop compositor grows while the composition textures of a surface take
// turns, or while the alpha mode of a shown one changes.
use std::time::Duration;
use windows::Win32::Foundation::*;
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

const TILE: (u32, u32) = (1024, 512);
const FRAMES: usize = 120;
const MODES: [DXGI_ALPHA_MODE; 2] = [DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED];

#[derive(Clone, Copy, PartialEq)]
enum Way {
    One,
    BothAtOnce,
    TakeTurns,
    TakeTurnsRepainted,
    SetMode,
    SetModeOfTwo,
}

const WAYS: [(Way, &str); 6] = [
    (Way::One, "one composition texture per surface, repainted in every frame"),
    (Way::BothAtOnce, "the same, with an opaque and a blended one of each surface shown at once"),
    (Way::TakeTurns, "the opaque and the blended one of a surface that stays the same take turns"),
    (Way::TakeTurnsRepainted, "the same, repainted in every frame"),
    (Way::SetMode, "one composition texture, whose alpha mode changes in every frame"),
    (Way::SetModeOfTwo, "the same, shown by two visuals"),
];

/// The shared GPU memory of the desktop compositor, in MB.
fn memory() -> f64 {
    unsafe {
        let (mut query, mut shared, mut id) = Default::default();
        PdhOpenQueryW(PCWSTR::null(), 0, &mut query);
        PdhAddEnglishCounterW(query, w!("\\Process(dwm*)\\ID Process"), 0, &mut id);
        PdhAddEnglishCounterW(query, w!("\\GPU Process Memory(*)\\Shared Usage"), 0, &mut shared);
        PdhCollectQueryData(query);
        let values = |counter| {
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
                .collect::<Vec<_>>()
        };
        let prefixes: Vec<_> = values(id).iter().map(|(_, id)| format!("pid_{}_", *id as u32)).collect();
        let sum: f64 = values(shared)
            .iter()
            .filter(|(name, _)| prefixes.iter().any(|prefix| name.starts_with(prefix)))
            .map(|(_, value)| value)
            .sum();
        PdhCloseQuery(query);
        if prefixes.is_empty() { f64::NAN } else { sum / 1048576.0 }
    }
}

struct Surface {
    view: ID3D11RenderTargetView,
    shown_by: Vec<IDCompositionTexture>,
}

impl Surface {
    fn new(d3d11: &ID3D11Device, device: &IDCompositionDevice4, modes: &[DXGI_ALPHA_MODE]) -> Result<Self> {
        let description = D3D11_TEXTURE2D_DESC {
            Width: TILE.0,
            Height: TILE.1,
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
            let mut shown_by = Vec::new();
            for mode in modes {
                let shown = device.CreateCompositionTexture(&texture)?;
                shown.SetAlphaMode(*mode)?;
                shown_by.push(shown);
            }
            Ok(Self { view: view.expect("a view"), shown_by })
        }
    }

    /// Paints red that isn't covering at all, so that the two alpha modes look different.
    fn paint(&self, d3d11: &ID3D11Device, frame: usize) -> Result<()> {
        unsafe {
            let context = d3d11.GetImmediateContext()?;
            context.ClearRenderTargetView(&self.view, &[0.8, (frame % 8) as f32 / 255.0, 0.0, 0.0]);
            context.Flush();
        }
        Ok(())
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

/// Shows the frames one way. Returns the color on screen after the last two of them.
fn show(d3d11: &ID3D11Device, way: Way) -> Result<[u32; 2]> {
    unsafe {
        let extra = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        let window = CreateWindowExW(
            extra,
            w!("modes"),
            w!("modes"),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            TILE.0 as i32,
            TILE.1 as i32,
            None,
            None,
            None,
            None,
        )?;
        let device: IDCompositionDesktopDevice = DCompositionCreateDevice3(None::<&IUnknown>)?;
        let composition: IDCompositionDevice4 = device.cast()?;
        let target = device.CreateTargetForHwnd(window, true)?;
        let root = device.CreateVisual()?;
        target.SetRoot(&root)?;
        let behind = Surface::new(d3d11, &composition, &[DXGI_ALPHA_MODE_IGNORE])?;
        d3d11.GetImmediateContext()?.ClearRenderTargetView(&behind.view, &[0.0, 0.0, 0.6, 1.0]);
        root.SetContent(&behind.shown_by[0])?;
        let mut visuals = Vec::new();
        for left in [0.0, 512.0] {
            let visual = device.CreateVisual()?;
            visual.SetOffsetX2(left)?;
            root.AddVisual(&visual, true, None)?;
            visuals.push(visual);
        }
        let modes = if matches!(way, Way::One | Way::SetMode | Way::SetModeOfTwo) { &MODES[1..] } else { &MODES[..] };
        let repaints = !matches!(way, Way::TakeTurns | Way::SetMode | Way::SetModeOfTwo);
        // Three surfaces take turns where they're repainted, so each of them changes its mode with every use.
        let surfaces = (0..if repaints { 3 } else { 1 })
            .map(|_| Surface::new(d3d11, &composition, modes))
            .collect::<Result<Vec<_>>>()?;
        surfaces[0].paint(d3d11, 0)?;
        let mut colors = [0; 2];
        let mut refused = None;
        for frame in 0..FRAMES {
            let surface = &surfaces[frame % surfaces.len()];
            if repaints {
                surface.paint(d3d11, frame)?;
            }
            match way {
                Way::One => visuals[0].SetContent(&surface.shown_by[0])?,
                Way::BothAtOnce => {
                    visuals[0].SetContent(&surface.shown_by[0])?;
                    visuals[1].SetContent(&surface.shown_by[1])?;
                }
                Way::TakeTurns | Way::TakeTurnsRepainted => visuals[0].SetContent(&surface.shown_by[frame % 2])?,
                Way::SetMode | Way::SetModeOfTwo => {
                    if let Err(error) = surface.shown_by[0].SetAlphaMode(MODES[frame % 2]) {
                        refused.get_or_insert((frame, error));
                    }
                    if frame == 0 {
                        visuals[0].SetContent(&surface.shown_by[0])?;
                        if way == Way::SetModeOfTwo {
                            visuals[1].SetContent(&surface.shown_by[0])?;
                        }
                    }
                }
            }
            device.Commit()?;
            for _ in 0..4 {
                pump();
                DwmFlush()?;
            }
            let screen = GetDC(None);
            colors[frame % 2] = GetPixel(screen, 100, 100).0;
            ReleaseDC(None, screen);
        }
        if let Some((frame, error)) = refused {
            println!("  SetAlphaMode() failed first in frame {frame}: {error}");
        }
        target.SetRoot(None::<&IDCompositionVisual>)?;
        device.Commit()?;
        DestroyWindow(window)?;
        Ok(colors)
    }
}

fn main() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), lpszClassName: w!("modes"), ..Default::default() };
        RegisterClassW(&class);
    }
    let d3d11 = graphics_device()?;
    for round in 1..=2 {
        println!("\nRound {round}, {FRAMES} frames each:");
        for (way, description) in WAYS {
            let before = memory();
            let colors = show(&d3d11, way)?;
            std::thread::sleep(Duration::from_secs(3));
            let [even, odd] = colors.map(|color| format!("{:06x}", color.swap_bytes() >> 8));
            println!("  {:+8.1} MB, last colors {even} and {odd}: {description}", memory() - before);
        }
    }
    Ok(())
}
