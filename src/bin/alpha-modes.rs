// Measures if the shared GPU memory of the desktop compositor grows while the composition textures of a surface take
// turns, or while the alpha mode of a shown one changes.
use std::collections::HashMap;
use std::process::Command;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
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

struct Counters {
    query: PDH_HQUERY,
    shared: PDH_HCOUNTER,
    window_manager: Vec<u32>,
}

impl Counters {
    fn open() -> Self {
        let (mut query, mut shared) = Default::default();
        unsafe {
            PdhOpenQueryW(PCWSTR::null(), 0, &mut query);
            PdhAddEnglishCounterW(query, w!("\\GPU Process Memory(*)\\Shared Usage"), 0, &mut shared);
        }
        let output = Command::new("tasklist")
            .args(["/fi", "imagename eq dwm.exe", "/fo", "csv", "/nh"])
            .output()
            .expect("tasklist runs");
        // Each line is "dwm.exe","<process id>",...
        let window_manager = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split('"').nth(3)?.parse().ok())
            .collect();
        Self { query, shared, window_manager }
    }

    fn read(&self) -> (f64, f64) {
        let mut by_process = HashMap::<u32, f64>::new();
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return (f64::NAN, f64::NAN);
            }
            let (mut size, mut count) = (0, 0);
            PdhGetFormattedCounterArrayW(self.shared, PDH_FMT_LARGE, &mut size, &mut count, None);
            let mut buffer = vec![0u64; size as usize / 8 + 1];
            let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(self.shared, PDH_FMT_LARGE, &mut size, &mut count, Some(items)) != 0 {
                return (f64::NAN, f64::NAN);
            }
            for item in std::slice::from_raw_parts(items, count as usize) {
                // The name is pid_<process id>_luid_...
                let name = item.szName.to_string().unwrap_or_default();
                if let Some(id) = name.split('_').nth(1).and_then(|id| id.parse().ok()) {
                    *by_process.entry(id).or_default() += item.FmtValue.Anonymous.largeValue as f64 / 1048576.0;
                }
            }
        }
        let of = |id| by_process.get(id).copied().unwrap_or(0.0);
        let dwm = self.window_manager.iter().filter_map(|id| by_process.get(id)).copied().reduce(|x, y| x + y);
        (dwm.unwrap_or(f64::NAN), of(&std::process::id()))
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

struct Painter {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    views: ID3D12DescriptorHeap,
    fence: ID3D12Fence,
    frames: u64,
}

impl Painter {
    fn new(adapter: &IDXGIAdapter1) -> Result<Self> {
        unsafe {
            let mut device = None;
            D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut device)?;
            let device: ID3D12Device = device.expect("a device");
            let allocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            Ok(Self {
                queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?,
                views: device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 1,
                    ..Default::default()
                })?,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                frames: 0,
                device,
                allocator,
                list,
            })
        }
    }

    fn begin(&self) -> Result<()> {
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)
        }
    }

    fn paint(&self, texture: &ID3D12Resource, picture: u32, is_frame: bool) {
        let transition = |before, after| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: Lends the texture without counting a reference, since nothing would release it.
                    pResource: unsafe { std::mem::transmute_copy(texture) },
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        };
        unsafe {
            let view = self.views.GetCPUDescriptorHandleForHeapStart();
            self.device.CreateRenderTargetView(texture, None, view);
            self.list.ResourceBarrier(&[transition(D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            if is_frame {
                let shade = 0.18 + (picture % 16) as f32 * 0.005;
                self.list.ClearRenderTargetView(view, &[shade, 0.24, 0.32, 1.0], None);
            } else {
                self.list.ClearRenderTargetView(view, &[0.08, 0.18, 0.28, 0.6], None);
                let lines: [RECT; 16] = std::array::from_fn(|i| {
                    let top = i as i32 * 32 + 8;
                    let right = 500 + ((picture * 37 + (i as u32 % 2) * 53) % 340) as i32;
                    RECT { left: 24, top, right, bottom: top + 10 }
                });
                self.list.ClearRenderTargetView(view, &[0.45, 0.61, 0.72, 0.8], Some(&lines));
            }
            self.list.ResourceBarrier(&[transition(D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON)]);
        }
    }

    fn finish(&mut self) -> Result<()> {
        unsafe {
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.frames += 1;
            self.queue.Signal(&self.fence, self.frames)?;
            // Without an event, this returns once the fence has the value.
            self.fence.SetEventOnCompletion(self.frames, HANDLE::default())
        }
    }
}

struct Surface {
    for_painting: ID3D12Resource,
    shown_by: Vec<IDCompositionTexture>,
}

impl Surface {
    fn new(
        d3d11: &ID3D11Device,
        d3d12: &ID3D12Device,
        device: &IDCompositionDevice4,
        modes: &[DXGI_ALPHA_MODE],
    ) -> Result<Self> {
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
            let (mut texture, mut for_painting) = (None, None);
            d3d11.CreateTexture2D(&description, None, Some(&mut texture))?;
            let texture = texture.expect("a texture");
            let handle = texture.cast::<IDXGIResource1>()?.CreateSharedHandle(None, GENERIC_ALL.0, None)?;
            let opened = d3d12.OpenSharedHandle(handle, &mut for_painting);
            CloseHandle(handle)?;
            opened?;
            let mut shown_by = Vec::new();
            for mode in modes {
                let shown = device.CreateCompositionTexture(&texture)?;
                shown.SetAlphaMode(*mode)?;
                shown_by.push(shown);
            }
            Ok(Self { for_painting: for_painting.expect("the texture"), shown_by })
        }
    }

    fn paint(&self, painter: &mut Painter, frame: usize, is_opaque: bool) -> Result<()> {
        painter.begin()?;
        painter.paint(&self.for_painting, frame as u32, is_opaque);
        painter.finish()
    }
}

fn graphics_device() -> Result<(ID3D11Device, Painter)> {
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
                return Ok((device, Painter::new(&adapter)?));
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
fn show(d3d11: &ID3D11Device, painter: &mut Painter, way: Way) -> Result<[u32; 2]> {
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
        let behind = Surface::new(d3d11, &painter.device, &composition, &[DXGI_ALPHA_MODE_IGNORE])?;
        behind.paint(painter, 0, true)?;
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
            .map(|_| Surface::new(d3d11, &painter.device, &composition, modes))
            .collect::<Result<Vec<_>>>()?;
        surfaces[0].paint(painter, 0, false)?;
        let mut colors = [0; 2];
        let mut refused = None;
        for frame in 0..FRAMES {
            let surface = &surfaces[frame % surfaces.len()];
            if repaints {
                surface.paint(painter, frame, false)?;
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
    let (d3d11, mut painter) = graphics_device()?;
    let counters = Counters::open();
    for round in 1..=2 {
        println!("\nRound {round}, {FRAMES} frames each:");
        for (way, description) in WAYS {
            let before = counters.read().0;
            let colors = show(&d3d11, &mut painter, way)?;
            std::thread::sleep(Duration::from_secs(3));
            let [even, odd] = colors.map(|color| format!("{:06x}", color.swap_bytes() >> 8));
            let after = counters.read().0;
            println!("  {before:6.1} to {after:6.1} MB, last colors {even} and {odd}: {description}");
        }
    }
    Ok(())
}
