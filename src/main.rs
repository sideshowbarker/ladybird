//! Shows pictures in a window in five ways, and prints how much GPU memory dwm.exe (the window manager of Windows) takes
//! meanwhile, and how much of it dwm.exe keeps after the window is gone.
//!
//! Run without arguments, it runs itself once for each way, so that Windows gets back all that belongs to the window.

use std::collections::HashMap;
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_U;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Performance::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{IUnknown, Interface, PCWSTR, Result, w};

const WAYS: [(&str, &str); 5] = [
    ("swapchain", "a plain swap chain, without composition textures"),
    (
        "reuse",
        "textures that are reused once Windows is done with them, as Ladybird does",
    ),
    ("recut", "the same, but with a new composition texture for each picture"),
    (
        "new-wait",
        "a new texture for each picture, released once Windows is done with it",
    ),
    ("new-early", "a new texture for each picture, released without waiting"),
];

const WIDTH: u32 = 1024;
const HEIGHT: u32 = 512;
const TIME_PER_PICTURE: Duration = Duration::from_millis(33);
const TIME_PER_WAY: Duration = Duration::from_secs(12);
const MOST_GROWTH_IN_MEGABYTES: f64 = 300.0;

// --- Measuring ---

/// Reads the same counters that the Performance Monitor of Windows shows under "GPU Process Memory".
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
        Self {
            query,
            shared,
            window_manager,
        }
    }

    /// The shared GPU memory of dwm.exe and of this process, in megabytes.
    fn read(&self) -> (f64, f64) {
        let mut by_process = HashMap::<u32, f64>::new();
        unsafe {
            PdhCollectQueryData(self.query);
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
        (self.window_manager.iter().map(of).sum(), of(&std::process::id()))
    }
}

// --- Painting ---

/// Fills textures with a color on a Direct3D 12 device, and waits until that is done.
struct Painter {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    views: ID3D12DescriptorHeap,
    fence: ID3D12Fence,
    fills: u64,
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
                fills: 0,
                device,
                allocator,
                list,
            })
        }
    }

    fn fill(&mut self, texture: &ID3D12Resource, picture: u32) -> Result<()> {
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
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            let view = self.views.GetCPUDescriptorHandleForHeapStart();
            self.device.CreateRenderTargetView(texture, None, view);
            self.list.ResourceBarrier(&[transition(
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )]);
            let color = [(picture % 60) as f32 / 60.0, 0.5, 0.2, 1.0];
            self.list.ClearRenderTargetView(view, &color, None);
            self.list.ResourceBarrier(&[transition(
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.fills += 1;
            self.queue.Signal(&self.fence, self.fills)?;
            // Without an event, this returns once the fence has the value.
            self.fence.SetEventOnCompletion(self.fills, HANDLE::default())
        }
    }
}

// --- Composition textures ---

/// A texture of a Direct3D 11 device that Direct3D 12 paints, and that DirectComposition shows without copying it.
struct Surface {
    for_painting: ID3D12Resource,
    texture: ID3D11Texture2D,
    shown_by: IDCompositionTexture,
    last_shown: Instant,
}

fn composition_texture(
    device: &IDCompositionDevice4,
    texture: &ID3D11Texture2D,
    inset: u32,
) -> Result<IDCompositionTexture> {
    unsafe {
        let shown_by = device.CreateCompositionTexture(texture)?;
        shown_by.SetAlphaMode(DXGI_ALPHA_MODE_IGNORE)?;
        shown_by.SetSourceRect(&D2D_RECT_U {
            left: inset,
            top: 1,
            right: WIDTH - 1,
            bottom: HEIGHT - 1,
        })?;
        Ok(shown_by)
    }
}

impl Surface {
    fn new(d3d11: &ID3D11Device, d3d12: &ID3D12Device, composition: &IDCompositionDevice4) -> Result<Self> {
        let description = D3D11_TEXTURE2D_DESC {
            Width: WIDTH,
            Height: HEIGHT,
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
            let handle = texture
                .cast::<IDXGIResource1>()?
                .CreateSharedHandle(None, GENERIC_ALL.0, None)?;
            let opened = d3d12.OpenSharedHandle(handle, &mut for_painting);
            CloseHandle(handle)?;
            opened?;
            Ok(Self {
                for_painting: for_painting.expect("the texture"),
                shown_by: composition_texture(composition, &texture, 1)?,
                texture,
                last_shown: Instant::now(),
            })
        }
    }

    /// Whether dwm.exe may still read the texture. There is no fence to ask for as long as it is shown.
    fn is_busy(&self) -> bool {
        let mut done_at = 0;
        unsafe {
            match self.shown_by.GetAvailableFence::<ID3D11Fence>(&mut done_at) {
                Ok(fence) => fence.GetCompletedValue() < done_at,
                Err(_) => true,
            }
        }
    }
}

// --- Showing ---

extern "system" fn window_procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn show(way: &str) -> Result<()> {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            lpszClassName: w!("test"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let (style, width, height) = (WS_POPUP | WS_VISIBLE, WIDTH as i32, HEIGHT as i32);
        let extended_style = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let window = CreateWindowExW(
            extended_style,
            w!("test"),
            w!("test"),
            style,
            0,
            0,
            width,
            height,
            None,
            None,
            None,
            None,
        )?;

        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let adapter = factory.EnumAdapters1(0)?;
        let mut painter = Painter::new(&adapter)?;
        let mut d3d11 = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[
                D3D_FEATURE_LEVEL_12_1,
                D3D_FEATURE_LEVEL_12_0,
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
            ]),
            D3D11_SDK_VERSION,
            Some(&mut d3d11),
            None,
            None,
        )?;
        let d3d11 = d3d11.expect("a device");
        let context = d3d11.GetImmediateContext()?;

        let composition: IDCompositionDesktopDevice = DCompositionCreateDevice3(None::<&IUnknown>)?;
        let composition4: IDCompositionDevice4 = composition.cast()?;
        let target = composition.CreateTargetForHwnd(window, true)?;
        let visual = composition.CreateVisual()?;
        target.SetRoot(&visual)?;

        let swap_chain: Option<IDXGISwapChain3> = if way == "swapchain" {
            let description = DXGI_SWAP_CHAIN_DESC1 {
                Width: WIDTH,
                Height: HEIGHT,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let chain = factory.CreateSwapChainForComposition(&painter.queue, &description, None)?;
            visual.SetContent(&chain)?;
            composition.Commit()?;
            Some(chain.cast()?)
        } else if composition4.CheckCompositionTextureSupport(&d3d11)?.as_bool() {
            None
        } else {
            println!("  This GPU has no composition textures.");
            return Ok(());
        };

        let counters = Counters::open();
        let (window_manager_before, _) = counters.read();
        // The surface that is shown is the last one.
        let mut surfaces: Vec<Surface> = Vec::new();
        let (mut pictures, mut textures_made, mut composition_textures_made) = (0, 0, 0);
        let start = Instant::now();
        let mut next_line = Duration::from_secs(2);
        while start.elapsed() < TIME_PER_WAY {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }

            pictures += 1;
            if let Some(chain) = &swap_chain {
                painter.fill(&chain.GetBuffer(chain.GetCurrentBackBufferIndex())?, pictures)?;
                chain.Present(0, DXGI_PRESENT(0)).ok()?;
            } else {
                let hidden = surfaces.len().saturating_sub(1);
                let free = match way {
                    "reuse" | "recut" => (0..hidden).find(|&index| !surfaces[index].is_busy()),
                    _ => None,
                };
                let mut surface = if let Some(index) = free {
                    surfaces.remove(index)
                } else {
                    textures_made += 1;
                    composition_textures_made += 1;
                    Surface::new(&d3d11, &painter.device, &composition4)?
                };
                painter.fill(&surface.for_painting, pictures)?;
                if way == "recut" && free.is_some() {
                    // Ladybird does this when it shows another part of a texture.
                    composition_textures_made += 1;
                    surface.shown_by = composition_texture(&composition4, &surface.texture, 1 + pictures % 500)?;
                }
                visual.SetContent(&surface.shown_by)?;
                composition.Commit()?;
                surface.last_shown = Instant::now();
                surfaces.push(surface);

                let shown = surfaces.pop();
                surfaces.retain(|surface| match way {
                    "new-early" => false,
                    "new-wait" => surface.is_busy(),
                    // Ladybird releases what it hasn't needed for two seconds, without asking if it's busy.
                    _ => surface.last_shown.elapsed() < Duration::from_secs(2),
                });
                surfaces.extend(shown);
                // Direct3D 11 only destroys released textures when it's flushed.
                context.Flush();
            }

            if start.elapsed() >= next_line {
                next_line += Duration::from_secs(2);
                let (window_manager, own) = counters.read();
                let growth = window_manager - window_manager_before;
                println!(
                    "  {:>2} s: dwm.exe {window_manager:>7.1} MB ({growth:>+7.1}), this program {own:>6.1} MB, \
                     {pictures} pictures, {textures_made} textures, {composition_textures_made} composition textures, \
                     {} held",
                    start.elapsed().as_secs(),
                    surfaces.len(),
                );
                if growth > MOST_GROWTH_IN_MEGABYTES {
                    println!("  Stopped early, so that dwm.exe doesn't grow any further.");
                    break;
                }
            }
            std::thread::sleep(TIME_PER_PICTURE);
        }
    }
    Ok(())
}

/// Prints the version of Windows, and the name and the driver version of each GPU.
fn describe_system() -> Result<()> {
    let version = Command::new("cmd").args(["/c", "ver"]).output().expect("cmd runs");
    println!("{}", String::from_utf8_lossy(&version.stdout).trim());
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        for adapter in (0..).map_while(|index| factory.EnumAdapters1(index).ok()) {
            let name = String::from_utf16_lossy(&adapter.GetDesc1()?.Description);
            let driver = adapter.CheckInterfaceSupport(&IDXGIDevice::IID).unwrap_or(0);
            let [a, b, c, d] = [48, 32, 16, 0].map(|shift| (driver >> shift) & 0xffff);
            println!("GPU: {}, driver {a}.{b}.{c}.{d}", name.trim_end_matches('\0'));
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    if let Some(way) = std::env::args().nth(1) {
        return show(&way);
    }
    describe_system()?;
    let counters = Counters::open();
    let mut kept = Vec::new();
    for (way, description) in WAYS {
        println!("{way}: {description}");
        let (before, _) = counters.read();
        let status = Command::new(std::env::current_exe().expect("a path"))
            .arg(way)
            .status()
            .expect("it runs");
        if !status.success() {
            println!("  Failed: {status}");
        }
        std::thread::sleep(Duration::from_secs(4));
        kept.push((way, counters.read().0 - before));
    }
    println!("\nWhat dwm.exe kept after each way ended:");
    for (way, megabytes) in kept {
        println!("  {way:<10} {megabytes:>+8.1} MB");
    }
    Ok(())
}
