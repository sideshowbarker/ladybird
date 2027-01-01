//! Shows textures through DirectComposition in several ways, and prints the GPU memory of this process and of dwm.exe.
//!
//! surfaces                     runs every way in a process of its own
//! surfaces show <way> <secs>   shows one way
//! surfaces watch <secs> [name] prints the counters of dwm.exe and of processes whose name starts with the name given

use std::collections::{HashMap, VecDeque};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_U;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device, ID3D12Resource};
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Performance::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{IUnknown, Interface, PCWSTR, Result, w};

const WIDTH: u32 = 1024;
const HEIGHT: u32 = 512;
const FRAMES_PER_SECOND: u32 = 30;

const WAYS: [(&str, &str); 7] = [
    ("keep", "three textures, each with one composition texture for good"),
    (
        "recut",
        "three textures, a new composition texture of another part of one for each frame",
    ),
    ("new", "a new texture and composition texture for each frame, flushed"),
    ("new12", "as new, and opened on a Direct3D 12 device too"),
    ("new12-early", "as new12, but let go of without waiting for the fence"),
    ("ask", "as keep, and the fence asked for 200 times per frame"),
    ("swap", "a swap chain"),
];

struct Counters {
    query: PDH_HQUERY,
    counters: Vec<(&'static str, PDH_HCOUNTER)>,
}

impl Counters {
    fn open() -> Self {
        let mut query = PDH_HQUERY::default();
        let mut counters = Vec::new();
        unsafe {
            PdhOpenQueryW(PCWSTR::null(), 0, &mut query);
            for (name, path) in [
                ("shared", w!("\\GPU Process Memory(*)\\Shared Usage")),
                ("local", w!("\\GPU Process Memory(*)\\Local Usage")),
                ("committed", w!("\\GPU Process Memory(*)\\Total Committed")),
            ] {
                let mut counter = PDH_HCOUNTER::default();
                let status = PdhAddEnglishCounterW(query, path, 0, &mut counter);
                if status != 0 {
                    println!("counter {name}: no such counter, 0x{status:x}");
                    continue;
                }
                counters.push((name, counter));
            }
        }
        Self { query, counters }
    }

    /// Megabytes by process id and counter.
    fn read(&self) -> HashMap<(u32, &'static str), f64> {
        let mut values = HashMap::new();
        unsafe {
            PdhCollectQueryData(self.query);
            for (name, counter) in &self.counters {
                let (mut size, mut count) = (0u32, 0u32);
                PdhGetFormattedCounterArrayW(*counter, PDH_FMT_LARGE, &mut size, &mut count, None);
                if size == 0 {
                    continue;
                }
                let mut buffer = vec![0u64; size as usize / 8 + 1];
                let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                if PdhGetFormattedCounterArrayW(*counter, PDH_FMT_LARGE, &mut size, &mut count, Some(items)) != 0 {
                    continue;
                }
                for item in std::slice::from_raw_parts(items, count as usize) {
                    // An instance is named pid_<id>_luid_...
                    let instance = item.szName.to_string().unwrap_or_default();
                    let Some(pid) = instance.split('_').nth(1).and_then(|pid| pid.parse::<u32>().ok()) else {
                        continue;
                    };
                    *values.entry((pid, *name)).or_insert(0.0) += item.FmtValue.Anonymous.largeValue as f64 / 1048576.0;
                }
            }
        }
        values
    }
}

fn processes_named(prefix: &str) -> Vec<(u32, String)> {
    let output = Command::new("tasklist")
        .args(["/fo", "csv", "/nh"])
        .output()
        .expect("tasklist runs");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.trim_matches('"').split("\",\"");
            let name = fields.next()?.to_lowercase();
            let pid = fields.next()?.parse().ok()?;
            (name.starts_with("dwm") || (!prefix.is_empty() && name.starts_with(prefix))).then_some((pid, name))
        })
        .collect()
}

fn print_counters(counters: &Counters, prefix: &str, label: &str) {
    let values = counters.read();
    for (pid, name) in processes_named(prefix) {
        let value = |counter| values.get(&(pid, counter)).copied();
        if let Some(committed) = value("committed") {
            println!(
                "{label:>16} {name:<20} {pid:>6}  shared {:>9.1}  local {:>9.1}  committed {committed:>9.1} MB",
                value("shared").unwrap_or(0.0),
                value("local").unwrap_or(0.0),
            );
        }
    }
}

extern "system" fn window_procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

struct Shown {
    texture: ID3D11Texture2D,
    _opened: Option<ID3D12Resource>,
    composition: IDCompositionTexture,
}

struct Devices {
    d3d11: ID3D11Device,
    context: ID3D11DeviceContext,
    d3d12: Option<ID3D12Device>,
    composition4: IDCompositionDevice4,
}

impl Devices {
    fn texture(&self) -> Result<(ID3D11Texture2D, Option<ID3D12Resource>)> {
        let description = D3D11_TEXTURE2D_DESC {
            Width: WIDTH,
            Height: HEIGHT,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
        };
        let mut texture = None;
        unsafe { self.d3d11.CreateTexture2D(&description, None, Some(&mut texture)) }?;
        let texture = texture.expect("a texture");
        let mut opened = None;
        if let Some(d3d12) = &self.d3d12 {
            unsafe {
                let shareable: IDXGIResource1 = texture.cast()?;
                let handle = shareable.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())?;
                d3d12.OpenSharedHandle(handle, &mut opened)?;
                CloseHandle(handle)?;
            }
        }
        Ok((texture, opened))
    }

    fn paint(&self, texture: &ID3D11Texture2D, frame: u32) -> Result<()> {
        let mut view = None;
        unsafe {
            self.d3d11.CreateRenderTargetView(texture, None, Some(&mut view))?;
            let color = [(frame % 60) as f32 / 60.0, 0.5, 0.2, 1.0];
            self.context
                .ClearRenderTargetView(view.as_ref().expect("a view"), &color);
            self.context.Flush();
        }
        Ok(())
    }

    fn composition(&self, texture: &ID3D11Texture2D, part: u32) -> Result<IDCompositionTexture> {
        let rect = D2D_RECT_U {
            left: part,
            top: 0,
            right: part + WIDTH / 2,
            bottom: HEIGHT,
        };
        unsafe {
            let composition = self.composition4.CreateCompositionTexture(texture)?;
            composition.SetAlphaMode(DXGI_ALPHA_MODE_IGNORE)?;
            composition.SetSourceRect(&rect)?;
            Ok(composition)
        }
    }
}

/// How the window server answered when it was asked if it still reads a texture.
#[derive(Default, Debug)]
struct Answers {
    free: u64,
    still_read: u64,
    no_fence: u64,
}

fn is_read(composition: &IDCompositionTexture, answers: &mut Answers) -> bool {
    let mut value = 0;
    let Ok(fence) = (unsafe { composition.GetAvailableFence::<ID3D11Fence>(&mut value) }) else {
        answers.no_fence += 1;
        return true;
    };
    if unsafe { fence.GetCompletedValue() } < value {
        answers.still_read += 1;
        return true;
    }
    answers.free += 1;
    false
}

fn show(way: &str, seconds: u64) -> Result<()> {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            lpszClassName: w!("surfaces"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST,
            w!("surfaces"),
            w!("surfaces"),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            WIDTH as i32,
            HEIGHT as i32,
            None,
            None,
            None,
            None,
        )?;
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let adapter = factory.EnumAdapters1(0)?;
        let description = adapter.GetDesc1()?;
        let name = String::from_utf16_lossy(&description.Description);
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
        let d3d11: ID3D11Device = d3d11.expect("a device");
        let context = d3d11.GetImmediateContext()?;
        let mut d3d12: Option<ID3D12Device> = None;
        if way.starts_with("new12") {
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut d3d12)?;
        }
        let composition_device: IDCompositionDesktopDevice = DCompositionCreateDevice3(None::<&IUnknown>)?;
        let composition4: IDCompositionDevice4 = composition_device.cast()?;
        let supported = composition4.CheckCompositionTextureSupport(&d3d11)?.as_bool();
        println!(
            "{way}: {} composition textures: {supported}",
            name.trim_end_matches('\0')
        );
        let target = composition_device.CreateTargetForHwnd(window, true)?;
        let visual = composition_device.CreateVisual()?;
        target.SetRoot(&visual)?;
        let devices = Devices {
            d3d11,
            context,
            d3d12,
            composition4,
        };
        let counters = Counters::open();

        let mut swap_chain = None;
        if way == "swap" {
            let description = DXGI_SWAP_CHAIN_DESC1 {
                Width: WIDTH,
                Height: HEIGHT,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let chain = factory.CreateSwapChainForComposition(&devices.d3d11, &description, None)?;
            visual.SetContent(&chain)?;
            composition_device.Commit()?;
            swap_chain = Some(chain);
        } else if !supported {
            return Ok(());
        }

        let mut kept: VecDeque<Shown> = VecDeque::new();
        let mut let_go: VecDeque<Shown> = VecDeque::new();
        let (mut shown_index, mut frame, mut made, mut waits) = (None, 0u32, 0u32, 0u32);
        let mut answers = Answers::default();
        print_counters(&counters, "surfaces", "before");
        let start = Instant::now();
        let mut next_print = Duration::from_secs(5);
        while start.elapsed() < Duration::from_secs(seconds) {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            if let Some(chain) = &swap_chain {
                let buffer: ID3D11Texture2D = chain.GetBuffer(0)?;
                devices.paint(&buffer, frame)?;
                chain.Present(0, DXGI_PRESENT(0)).ok()?;
            } else if way.starts_with("new") {
                let (texture, opened) = devices.texture()?;
                devices.paint(&texture, frame)?;
                let shown = Shown {
                    composition: devices.composition(&texture, 0)?,
                    texture,
                    _opened: opened,
                };
                made += 1;
                visual.SetContent(&shown.composition)?;
                composition_device.Commit()?;
                let_go.push_back(shown);
                // Asked also where the answer makes no difference, so that it's counted.
                while let_go.len() > 1 && (!is_read(&let_go[0].composition, &mut answers) || way == "new12-early") {
                    let_go.pop_front();
                }
                // Direct3D 11 destroys what was let go of only once it's flushed.
                devices.context.Flush();
            } else {
                while kept.len() < 3 {
                    let (texture, opened) = devices.texture()?;
                    kept.push_back(Shown {
                        composition: devices.composition(&texture, 0)?,
                        texture,
                        _opened: opened,
                    });
                    made += 1;
                }
                let free = (0..3).find(|&index| {
                    Some(index) != shown_index && (frame < 3 || !is_read(&kept[index].composition, &mut answers))
                });
                if let Some(index) = free {
                    devices.paint(&kept[index].texture, frame)?;
                    if way == "recut" {
                        let part = frame * 8 % (WIDTH / 2);
                        kept[index].composition = devices.composition(&kept[index].texture, part)?;
                        made += 1;
                    }
                    visual.SetContent(&kept[index].composition)?;
                    composition_device.Commit()?;
                    shown_index = Some(index);
                } else {
                    waits += 1;
                }
                if way == "ask" {
                    for count in 0..200 {
                        is_read(&kept[count % 3].composition, &mut answers);
                    }
                }
            }
            frame += 1;
            if start.elapsed() >= next_print {
                next_print += Duration::from_secs(5);
                print_counters(&counters, "surfaces", &format!("{way} {}s", start.elapsed().as_secs()));
                println!(
                    "{:>16} frames {frame}, made {made}, not let go of {}, waits {waits}, {answers:?}",
                    "",
                    let_go.len()
                );
            }
            std::thread::sleep(Duration::from_millis(1000 / u64::from(FRAMES_PER_SECOND)));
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
        for index in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(index) else {
                break;
            };
            let description = adapter.GetDesc1()?;
            let name = String::from_utf16_lossy(&description.Description);
            let driver = adapter.CheckInterfaceSupport(&IDXGIDevice::IID).unwrap_or(0);
            let part = |shift: u32| (driver >> shift) & 0xffff;
            println!(
                "GPU {index}: {}, driver {}.{}.{}.{}, dedicated {} MB, shared {} MB",
                name.trim_end_matches('\0'),
                part(48),
                part(32),
                part(16),
                part(0),
                description.DedicatedVideoMemory >> 20,
                description.SharedSystemMemory >> 20,
            );
        }
    }
    Ok(())
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match arguments[..] {
        ["show", way, seconds] => {
            if let Err(error) = show(way, seconds.parse().expect("seconds")) {
                println!("{way}: {error}");
            }
        }
        ["watch", seconds, ref names @ ..] => {
            let counters = Counters::open();
            let start = Instant::now();
            while start.elapsed().as_secs() < seconds.parse().expect("seconds") {
                print_counters(
                    &counters,
                    names.first().unwrap_or(&""),
                    &format!("{}s", start.elapsed().as_secs()),
                );
                std::thread::sleep(Duration::from_secs(5));
            }
        }
        _ => {
            if let Err(error) = describe_system() {
                println!("The system can't be described: {error}");
            }
            let counters = Counters::open();
            for (way, description) in WAYS {
                println!("== {way}: {description}");
                let _ = Command::new(std::env::current_exe().expect("a path"))
                    .args(["show", way, "31"])
                    .status();
                std::thread::sleep(Duration::from_secs(4));
                print_counters(&counters, "", "after exit");
            }
        }
    }
}
