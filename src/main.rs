use std::collections::HashMap;
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_RECT_U};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Performance::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{IUnknown, Interface, PCWSTR, Result, w};
use windows_numerics::Matrix3x2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Alone,
    Offset,
    TwoRects,
    TwoHandles,
    TwoViews,
    OneView,
}

use Way::*;

const WAYS: [(Way, &str, &str); 6] = [
    (Alone, "alone", "each tile in a texture of its own"),
    (Offset, "offset", "the same, with one tile further down in its texture"),
    (TwoRects, "two-rects", "two tiles in one texture, with a composition texture for each tile"),
    (TwoHandles, "two-handles", "the same, with the texture opened a second time for the second tile"),
    (TwoViews, "two-views", "the same as two-rects, but each tile clips a composition texture of the whole texture"),
    (OneView, "one-view", "two tiles in one texture, with one composition texture that each tile clips"),
];

impl Way {
    fn packs(self) -> bool {
        !matches!(self, Alone | Offset)
    }
}

const TILE: (u32, u32) = (1024, 512);
const STAGE: (u32, u32) = (1920, 1080);
const TIME_PER_PICTURE: Duration = Duration::from_millis(500);
const TIME_PER_WAY: Duration = Duration::from_secs(15);
const MOST_GROWTH_IN_MEGABYTES: f64 = 300.0;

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
    texture: ID3D11Texture2D,
    opened_again: Option<ID3D11Texture2D>,
    views: Vec<IDCompositionTexture>,
    replaced: Option<Instant>,
}

impl Surface {
    fn new(d3d11: &ID3D11Device1, d3d12: &ID3D12Device, (width, height): (u32, u32), way: Way) -> Result<Self> {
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
            let (mut texture, mut for_painting) = (None, None);
            d3d11.CreateTexture2D(&description, None, Some(&mut texture))?;
            let texture = texture.expect("a texture");
            let handle = texture.cast::<IDXGIResource1>()?.CreateSharedHandle(None, GENERIC_ALL.0, None)?;
            let opened = d3d12.OpenSharedHandle(handle, &mut for_painting);
            let opened_again = if way == TwoHandles { Some(d3d11.OpenSharedResource1(handle)) } else { None };
            CloseHandle(handle)?;
            opened?;
            Ok(Self {
                for_painting: for_painting.expect("the texture"),
                opened_again: opened_again.transpose()?,
                views: Vec::new(),
                texture,
                replaced: None,
            })
        }
    }

    fn free(&self) -> bool {
        self.views.iter().all(|view| unsafe {
            let mut value = 0;
            view.GetAvailableFence::<ID3D11Fence>(&mut value).is_ok_and(|fence| fence.GetCompletedValue() >= value)
        })
    }
}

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

struct Layer {
    size: (u32, u32),
    parts: Vec<(IDCompositionVisual2, D2D_RECT_U)>,
    shown: Option<Surface>,
    spare: Vec<Surface>,
}

impl Layer {
    fn new(size: (u32, u32)) -> Self {
        Self { size, parts: Vec::new(), shown: None, spare: Vec::new() }
    }

    fn present(
        &mut self,
        mut surface: Surface,
        device: &IDCompositionDevice4,
        alpha: DXGI_ALPHA_MODE,
        way: Way,
    ) -> Result<usize> {
        let mut created = 0;
        unsafe {
            if surface.views.is_empty() {
                let count = if way == OneView { 1 } else { self.parts.len() };
                for (index, (_, rect)) in self.parts.iter().take(count).enumerate() {
                    let texture = surface.opened_again.as_ref().filter(|_| index > 0).unwrap_or(&surface.texture);
                    let view = device.CreateCompositionTexture(texture)?;
                    view.SetAlphaMode(alpha)?;
                    view.SetSourceRect(rect)?;
                    surface.views.push(view);
                    created += 1;
                }
            }
            for ((visual, _), view) in self.parts.iter().zip(surface.views.iter().cycle()) {
                visual.SetContent(view)?;
            }
        }
        if let Some(mut previous) = self.shown.replace(surface) {
            previous.replaced = Some(Instant::now());
            if alpha == DXGI_ALPHA_MODE_IGNORE {
                self.spare.insert(0, previous);
            } else {
                self.spare.push(previous);
            }
        }
        Ok(created)
    }
}

fn add_visual(device: &IDCompositionDesktopDevice, parent: &IDCompositionVisual2) -> Result<IDCompositionVisual2> {
    unsafe {
        let child = device.CreateVisual()?;
        parent.AddVisual(&child, true, None)?;
        Ok(child)
    }
}

fn layers(
    device: &IDCompositionDesktopDevice,
    frame: &IDCompositionVisual2,
    way: Way,
    size: (u32, u32),
) -> Result<Vec<Layer>> {
    let mut store = Layer::new(size);
    store.parts.push((frame.clone(), D2D_RECT_U { right: size.0, bottom: size.1, ..Default::default() }));
    let mut layers = vec![store];

    let (w, h) = (size.0 as f32, size.1 as f32);
    let scale = (w / STAGE.0 as f32).min(h / STAGE.1 as f32);
    let x = (w - STAGE.0 as f32 * scale) / 2.0;
    let y = (h - STAGE.1 as f32 * scale) / 2.0;
    unsafe {
        let raster = add_visual(device, frame)?;
        raster.SetOpacityMode(DCOMPOSITION_OPACITY_MODE_MULTIPLY)?;
        let group = add_visual(device, &raster)?;
        let clip = device.CreateRectangleClip()?;
        clip.SetLeft2(x)?;
        clip.SetTop2(y)?;
        clip.SetRight2(w - x)?;
        clip.SetBottom2(h - y)?;
        group.SetClip(&clip)?;
        group.SetOpacityMode(DCOMPOSITION_OPACITY_MODE_MULTIPLY)?;
        let stage = add_visual(device, &group)?;
        stage.SetOpacityMode(DCOMPOSITION_OPACITY_MODE_MULTIPLY)?;
        stage.SetTransform2(&Matrix3x2 { M31: x, M32: y, ..Matrix3x2::scale(scale, scale) })?;

        let (cw, ch) = (TILE.0 - 2, TILE.1 - 2);
        for row in (0..STAGE.1).step_by(ch as usize) {
            for column in (0..STAGE.0).step_by(cw as usize) {
                let width = cw.min(STAGE.0 - column);
                let height = ch.min(STAGE.1 - row);
                let visual = add_visual(device, &stage)?;
                visual.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
                visual.SetBorderMode(DCOMPOSITION_BORDER_MODE_HARD)?;
                let is_second_small_tile = row == 2 * ch && column == cw;
                let top = if is_second_small_tile && way != Alone { (height + 2).next_multiple_of(8) + 1 } else { 1 };
                if !is_second_small_tile || !way.packs() {
                    layers.push(Layer::new(TILE));
                }
                let mut rect = D2D_RECT_U { left: 1, top, right: width + 1, bottom: height + top };
                let (mut left, mut above) = (column as f32, row as f32);
                if matches!(way, TwoViews | OneView) {
                    // The visual shows the whole texture, so it moves the tile to its place, and clips the rest.
                    visual.SetClip2(&D2D_RECT_F {
                        left: rect.left as f32,
                        top: rect.top as f32,
                        right: rect.right as f32,
                        bottom: rect.bottom as f32,
                    })?;
                    left -= rect.left as f32;
                    above -= rect.top as f32;
                    rect = D2D_RECT_U { left: 0, top: 0, right: TILE.0, bottom: TILE.1 };
                }
                visual.SetTransform2(&Matrix3x2::translation(left, above))?;
                layers.last_mut().unwrap().parts.push((visual, rect));
            }
        }
    }
    Ok(layers)
}

fn graphics_device(adapter: &IDXGIAdapter1) -> Result<ID3D11Device> {
    unsafe {
        let mut device = None;
        let levels = [D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
        Ok(device.unwrap())
    }
}

fn show(way: Way, window: HWND, size: (u32, u32), before: f64) -> Result<()> {
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let mut index = 0;
        let adapter = loop {
            let candidate = factory.EnumAdapters1(index)?;
            if D3D12CreateDevice::<_, ID3D12Device>(&candidate, D3D_FEATURE_LEVEL_11_0, std::ptr::null_mut()).is_ok() {
                break candidate;
            }
            index += 1;
        };
        let output = adapter.EnumOutputs(0).ok();
        let mut painter = Painter::new(&adapter)?;
        let d3d11 = graphics_device(&adapter)?;
        let probe: IDCompositionDesktopDevice = DCompositionCreateDevice3(None::<&IUnknown>)?;
        if !probe.cast::<IDCompositionDevice4>()?.CheckCompositionTextureSupport(&d3d11)?.as_bool() {
            return Err(windows::core::Error::new(E_FAIL, "This GPU has no composition textures."));
        }
        drop(probe);
        let d3d11: ID3D11Device1 = d3d11.cast()?;
        let device: IDCompositionDesktopDevice = DCompositionCreateDevice3(None::<&IUnknown>)?;
        let composition: IDCompositionDevice4 = device.cast()?;
        let target = device.CreateTargetForHwnd(window, true)?;
        let root = device.CreateVisual()?;
        let frame = add_visual(&device, &root)?;
        frame.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
        target.SetRoot(&root)?;
        device.Commit()?;
        let mut layers = layers(&device, &frame, way, size)?;
        let visuals = 5 + layers.iter().skip(1).map(|l| l.parts.len()).sum::<usize>();
        println!("  Frame {}x{}, tiles {}x{}, {visuals} visuals", size.0, size.1, TILE.0, TILE.1);
        let counters = Counters::open();
        for _ in 0..3 {
            layers[0].spare.push(Surface::new(&d3d11, &painter.device, size, way)?);
        }
        let (mut pictures, mut textures_made, mut composition_textures_made) = (0u32, 3usize, 0usize);
        let start = Instant::now();
        let mut next_picture = Duration::ZERO;
        let mut next_line = Duration::from_secs(2);
        loop {
            pump();
            if !IsWindow(Some(window)).as_bool() {
                break;
            }
            let elapsed = start.elapsed();
            if elapsed < next_picture && elapsed < TIME_PER_WAY {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let (dwm, own) = counters.read();
            let growth = dwm - before;
            if !growth.is_finite() {
                return Err(windows::core::Error::new(E_FAIL, "No shared GPU memory reading for dwm.exe."));
            }
            let stop = growth >= MOST_GROWTH_IN_MEGABYTES;
            if elapsed >= next_line || stop || elapsed >= TIME_PER_WAY {
                let held: usize = layers.iter().map(|l| l.spare.len() + usize::from(l.shown.is_some())).sum();
                let rate = pictures as f64 / elapsed.as_secs_f64();
                println!(
                    "  {:>2} s: dwm.exe {dwm:>7.1} MB ({growth:>+7.1}), this program {own:>6.1} MB, \
                     {pictures} pictures, {textures_made} textures, {composition_textures_made} composition textures, \
                     {held} held, {rate:.2} pictures per second",
                    elapsed.as_secs()
                );
                next_line += Duration::from_secs(2);
            }
            if stop {
                println!("  Stopped early, so that dwm.exe doesn't grow any further.");
                break;
            }
            if elapsed >= TIME_PER_WAY {
                break;
            }
            next_picture = (next_picture + TIME_PER_PICTURE).max(elapsed);
            if let Some(output) = &output {
                let _ = output.WaitForVBlank();
            }
            let mut pending = Vec::new();
            painter.begin()?;
            for (index, layer) in layers.iter_mut().enumerate() {
                let surface = if let Some(i) = layer.spare.iter().position(Surface::free) {
                    layer.spare.remove(i)
                } else {
                    if index == 0 && layer.spare.len() == 7 {
                        break;
                    }
                    textures_made += 1;
                    Surface::new(&d3d11, &painter.device, layer.size, way)?
                };
                painter.paint(&surface.for_painting, pictures, index == 0);
                pending.push(surface);
            }
            painter.finish()?;
            if pending.is_empty() {
                continue;
            }
            for (i, (layer, surface)) in layers.iter_mut().zip(pending).enumerate() {
                let alpha = if i == 0 { DXGI_ALPHA_MODE_IGNORE } else { DXGI_ALPHA_MODE_PREMULTIPLIED };
                composition_textures_made += layer.present(surface, &composition, alpha, way)?;
            }
            frame.SetTransform2(&Matrix3x2::identity())?;
            frame.SetClip2(&D2D_RECT_F { right: size.0 as f32, bottom: size.1 as f32, ..Default::default() })?;
            if pictures == 0 {
                let flags = SWP_NOACTIVATE | SWP_NOCOPYBITS | SWP_NOREDRAW | SWP_SHOWWINDOW;
                SetWindowPos(window, Some(HWND_BOTTOM), 0, 0, size.0 as i32, size.1 as i32, flags)?;
            }
            device.Commit()?;
            pictures += 1;
            let mut released = false;
            for layer in &mut layers[1..] {
                let old = layer.spare.len();
                layer.spare.retain(|s| s.replaced.unwrap().elapsed() < Duration::from_secs(2));
                released |= layer.spare.len() < old;
            }
            if released {
                d3d11.GetImmediateContext()?.Flush();
            }
        }
        for layer in &layers {
            for (visual, _) in &layer.parts {
                visual.SetContent(None::<&IUnknown>)?;
            }
        }
        frame.RemoveAllVisuals()?;
        target.SetRoot(None::<&IDCompositionVisual>)?;
        device.Commit()?;
        drop(layers);
        d3d11.GetImmediateContext()?.Flush();
    }
    Ok(())
}

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(window, message, w, l) },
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

fn window(style: WINDOW_STYLE, extra: WINDOW_EX_STYLE, parent: Option<HWND>, area: RECT) -> Result<HWND> {
    let (x, y, w, h) = (area.left, area.top, area.right - area.left, area.bottom - area.top);
    unsafe { CreateWindowExW(extra, w!("test"), w!("test"), style, x, y, w, h, parent, None, None, None) }
}

fn popup(area: RECT, extra: WINDOW_EX_STYLE) -> Result<HWND> {
    window(WS_POPUP | WS_VISIBLE, WS_EX_TOPMOST | WS_EX_NOACTIVATE | extra, None, area)
}

fn overlay(host: HWND, width: u32) -> Result<(IDCompositionDevice, IDCompositionTarget)> {
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let gpu = graphics_device(&factory.EnumAdapters1(0)?)?;
        let device: IDCompositionDevice = DCompositionCreateDevice(&gpu.cast::<IDXGIDevice>()?)?;
        let target = device.CreateTargetForHwnd(host, true)?;
        let root = device.CreateVisual()?;
        let bar = device.CreateVisual()?;
        let surface = device.CreateSurface(1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
        let mut offset = POINT::default();
        let pixel: ID3D11Texture2D = surface.BeginDraw(None, &mut offset)?;
        let (left, top) = (offset.x as u32, offset.y as u32);
        let rect = D3D11_BOX { left, top, front: 0, right: left + 1, bottom: top + 1, back: 1 };
        let color = [40u8, 30, 20, 210];
        gpu.GetImmediateContext()?.UpdateSubresource(&pixel, 0, Some(&rect), color.as_ptr().cast(), 4, 0);
        surface.EndDraw()?;
        bar.SetContent(&surface)?;
        bar.SetTransform2(&Matrix3x2::scale(width as f32, 32.0))?;
        root.AddVisual(&bar, true, None)?;
        target.SetRoot(&root)?;
        device.Commit()?;
        Ok((device, target))
    }
}

fn main() -> Result<()> {
    unsafe {
        if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).0.is_null() {
            return Err(windows::core::Error::new(E_FAIL, "Cannot set DPI awareness."));
        }
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), lpszClassName: w!("test"), ..Default::default() };
        RegisterClassW(&class);
        let mut area = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&raw mut area).cast()), Default::default())?;
        let size = ((area.right - area.left) as u32, (area.bottom - area.top) as u32);
        let selected = std::env::args().nth(1);
        if let Some(baseline) = std::env::args().nth(2) {
            let name = selected.unwrap();
            let (way, _, _) = WAYS.into_iter().find(|(_, id, _)| *id == name).expect("a known way");
            let before = baseline.parse().unwrap();
            let address: usize = std::env::args().nth(3).unwrap().parse().unwrap();
            let unit = RECT { right: 1, bottom: 1, ..Default::default() };
            let parking = window(WS_POPUP | WS_DISABLED, WS_EX_TOOLWINDOW, None, unit)?;
            let flags = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOPARENTNOTIFY;
            let page = window(WS_CHILD | WS_DISABLED, flags, Some(parking), unit)?;
            SetParent(page, Some(HWND(address as _)))?;
            if GetWindowLongW(page, GWL_EXSTYLE) as u32 & flags.0 != flags.0 {
                return Err(windows::core::Error::new(E_FAIL, "Missing child window styles. Check the manifest."));
            }
            DestroyWindow(parking)?;
            let result = show(way, page, size, before);
            let _ = DestroyWindow(page);
            return result;
        }
        describe_system()?;
        let counters = Counters::open();
        let mut kept = Vec::new();
        for (_, name, description) in WAYS {
            if selected.as_deref().is_some_and(|id| id != name) {
                continue;
            }
            println!("{name}: {description}");
            let (before, _) = counters.read();
            let mut command = Command::new(std::env::current_exe().expect("a path"));
            command.arg(name).arg(before.to_string());
            let window = popup(area, WINDOW_EX_STYLE::default())?;
            command.arg((window.0 as usize).to_string());
            let (device, target) = overlay(window, size.0)?;
            let mut process = command.spawn().expect("it runs");
            let status = loop {
                pump();
                if let Some(status) = process.try_wait().expect("child status") {
                    break status;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            target.SetRoot(None::<&IDCompositionVisual>)?;
            device.Commit()?;
            DestroyWindow(window)?;
            if !status.success() {
                println!("  Failed: {status}");
            }
            std::thread::sleep(Duration::from_secs(4));
            kept.push((name, if status.success() { counters.read().0 - before } else { f64::NAN }));
        }
        println!("\nWhat dwm.exe kept after each way ended:");
        for (name, megabytes) in kept {
            println!("  {name:<12} {megabytes:>+8.1} MB");
        }
    }
    Ok(())
}
