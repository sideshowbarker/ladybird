//! Starts programs under conditions that may keep the system from starting them, and prints how each of them ends.

use std::ffi::{OsStr, c_void};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

type Handle = *mut c_void;

const CREATE_SUSPENDED: u32 = 0x4;
const DESKTOP_ALL_ACCESS: u32 = 0x1ff;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x100;
const SDDL_REVISION_1: u32 = 1;
const SEM_FAILCRITICALERRORS: u32 = 1;
const WAIT_OBJECT_0: u32 = 0;

#[repr(C)]
struct StartupInfo {
    size: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    position_and_size: [u32; 8],
    show_window: u16,
    reserved_size: u16,
    reserved_bytes: *mut u8,
    standard_handles: [Handle; 3],
}

#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    process_id: u32,
    thread_id: u32,
}

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit: i32,
}

#[repr(C)]
struct ExtendedLimits {
    per_process_user_time: i64,
    per_job_user_time: i64,
    flags: u32,
    minimum_working_set: usize,
    maximum_working_set: usize,
    active_processes: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
    io_counters: [u64; 6],
    process_memory: usize,
    job_memory: usize,
    peak_process_memory: usize,
    peak_job_memory: usize,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> Handle;
    fn CreateProcessW(
        application: *const u16,
        command_line: *mut u16,
        process_attributes: *const c_void,
        thread_attributes: *const c_void,
        inherit_handles: i32,
        flags: u32,
        environment: *const c_void,
        directory: *const u16,
        startup_info: *const StartupInfo,
        process_information: *mut ProcessInformation,
    ) -> i32;
    fn GetExitCodeProcess(process: Handle, exit_code: *mut u32) -> i32;
    fn ResumeThread(thread: Handle) -> u32;
    fn SetErrorMode(mode: u32) -> u32;
    fn SetInformationJobObject(job: Handle, class: i32, information: *const c_void, size: u32) -> i32;
    fn TerminateProcess(process: Handle, exit_code: u32) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CloseDesktop(desktop: Handle) -> i32;
    fn CreateDesktopExW(
        name: *const u16,
        device: *const u16,
        mode: *const c_void,
        flags: u32,
        access: u32,
        attributes: *const SecurityAttributes,
        heap_size_in_kilobytes: u32,
        reserved: *const c_void,
    ) -> Handle;
    fn CreateWindowExW(
        extended_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        parameter: *const c_void,
    ) -> Handle;
    fn EnumWindows(callback: unsafe extern "system" fn(Handle, isize) -> i32, parameter: isize) -> i32;
    fn GetWindowTextW(window: Handle, text: *mut u16, size: i32) -> i32;
    fn SetThreadDesktop(desktop: Handle) -> i32;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn last_error() -> std::io::Error {
    std::io::Error::last_os_error()
}

unsafe extern "system" fn add_title(window: Handle, titles: isize) -> i32 {
    let mut text = [0u16; 256];
    // SAFETY: The buffer is as long as it says, and the caller passed a live vector that nothing else uses meanwhile.
    unsafe {
        let length = GetWindowTextW(window, text.as_mut_ptr(), 256);
        (*(titles as *mut Vec<String>)).push(String::from_utf16_lossy(&text[..length.max(0) as usize]));
    }
    1
}

fn titles_of_windows_about(program: &str) -> Vec<String> {
    let mut titles: Vec<String> = Vec::new();
    // SAFETY: The vector outlives the call.
    unsafe { EnumWindows(add_title, &raw mut titles as isize) };
    titles.retain(|title| title.contains(program) && title.contains(" - "));
    titles
}

#[derive(Default)]
struct Conditions<'a> {
    desktop: Option<&'a str>,
    memory_limit_in_mebibytes: Option<usize>,
}

/// Starts `program`, and prints with what and after how long it ended, and if the system showed a window about it.
fn start(description: &str, program: &str, conditions: Conditions<'_>) {
    println!("\n{description}");
    let mut path: PathBuf = std::env::current_exe().unwrap();
    path.set_file_name(program);
    let application = wide(&path);
    let mut command_line = wide(program);
    let mut desktop = conditions.desktop.map(wide);

    // SAFETY: Zeros are valid for both, every pointer in them lives through the call, and the handles are closed once.
    unsafe {
        let mut startup_info: StartupInfo = zeroed();
        startup_info.size = size_of::<StartupInfo>() as u32;
        startup_info.desktop = desktop.as_mut().map_or(null_mut(), |name| name.as_mut_ptr());
        let mut information: ProcessInformation = zeroed();
        let started = CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_SUSPENDED,
            null(),
            null(),
            &raw const startup_info,
            &raw mut information,
        );
        if started == 0 {
            println!("    not created: {}", last_error());
            return;
        }

        let job = conditions.memory_limit_in_mebibytes.map(|limit| {
            let job = CreateJobObjectW(null(), null());
            let mut limits: ExtendedLimits = zeroed();
            limits.flags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            limits.process_memory = limit * 1024 * 1024;
            let size = size_of::<ExtendedLimits>() as u32;
            let limits = (&raw const limits).cast();
            if SetInformationJobObject(job, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, limits, size) == 0
                || AssignProcessToJobObject(job, information.process) == 0
            {
                println!("    no memory limit: {}", last_error());
            }
            job
        });

        let begin = Instant::now();
        ResumeThread(information.thread);
        let mut titles = Vec::new();
        let mut ended = false;
        while begin.elapsed() < Duration::from_secs(5) {
            if WaitForSingleObject(information.process, 20) == WAIT_OBJECT_0 {
                ended = true;
                break;
            }
            if titles.is_empty() {
                titles = titles_of_windows_about(program);
            }
        }
        let elapsed = begin.elapsed().as_millis();
        if ended {
            let mut exit_code = 0;
            GetExitCodeProcess(information.process, &raw mut exit_code);
            println!("    ended by itself after {elapsed} ms with {exit_code:#010x}");
        } else {
            println!("    still there after {elapsed} ms, so it's ended now");
            TerminateProcess(information.process, 99);
            WaitForSingleObject(information.process, 5000);
        }
        println!("    windows about it: {titles:?}");

        if let Some(job) = job {
            CloseHandle(job);
        }
        CloseHandle(information.thread);
        CloseHandle(information.process);
    }
}

/// Makes a desktop that is open to whom `access` says, in the language of security descriptors.
fn create_desktop(name: &str, access: &str, heap_size_in_kilobytes: u32) -> Handle {
    // SAFETY: Every string ends with a null, and what the calls read lives through them. The descriptor is never freed.
    unsafe {
        let mut descriptor = null_mut();
        let access = wide(access);
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            access.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            null_mut(),
        ) == 0
        {
            println!("no descriptor: {}", last_error());
            return null_mut();
        }
        let attributes = SecurityAttributes {
            length: size_of::<SecurityAttributes>() as u32,
            descriptor,
            inherit: 0,
        };
        let desktop = CreateDesktopExW(
            wide(name).as_ptr(),
            null(),
            null(),
            0,
            DESKTOP_ALL_ACCESS,
            &raw const attributes,
            heap_size_in_kilobytes,
            null(),
        );
        if desktop.is_null() {
            println!("no desktop: {}", last_error());
        }
        desktop
    }
}

/// Makes windows on `desktop` until the memory that it has for them is used up.
fn fill_desktop(desktop: Handle) -> std::thread::JoinHandle<()> {
    let desktop = desktop as usize;
    let (filled, wait_until_filled) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        // SAFETY: The desktop is open, the thread has no window yet, and the strings end with nulls.
        unsafe {
            if SetThreadDesktop(desktop as Handle) == 0 {
                println!("thread not on the desktop: {}", last_error());
            }
            let class = wide("STATIC");
            let title = wide("x".repeat(2000));
            let mut count = 0;
            loop {
                let window = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    0,
                    0,
                    0,
                    1,
                    1,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                );
                if window.is_null() || count == 9000 {
                    println!("\n{count} windows on the small desktop, then: {}", last_error());
                    break;
                }
                count += 1;
            }
            filled.send(()).unwrap();
        }
        // The windows last as long as the thread that made them.
        std::thread::sleep(Duration::from_secs(20));
    });
    wait_until_filled.recv().unwrap();
    thread
}

fn main() {
    for error_mode in [0, SEM_FAILCRITICALERRORS] {
        // SAFETY: It only sets what this process, and the ones that it starts, do about errors.
        unsafe { SetErrorMode(error_mode) };
        println!("\n==== error mode {error_mode}");

        start("Graphics libraries, no trouble", "graphics.exe", Conditions::default());
        start("Own library, no trouble", "imports_failing.exe", Conditions::default());

        // SAFETY: No other thread reads or writes the environment now.
        unsafe { std::env::set_var("FAIL_AT_START", "1") };
        start(
            "Own library fails, before main()",
            "imports_failing.exe",
            Conditions::default(),
        );
        start(
            "Own library fails, in main()",
            "loads_in_main.exe",
            Conditions::default(),
        );
        // SAFETY: As above.
        unsafe { std::env::remove_var("FAIL_AT_START") };

        for limit in [1, 2, 3, 4, 6, 8] {
            for program in ["graphics.exe", "loads_in_main.exe"] {
                let conditions = Conditions {
                    memory_limit_in_mebibytes: Some(limit),
                    ..Conditions::default()
                };
                start(&format!("{program} with {limit} MiB of memory"), program, conditions);
            }
        }
    }

    println!("\n==== desktops");
    // Open to the system only: "SY" is the system, and "GA" everything.
    let closed = create_desktop("closed", "D:(A;;GA;;;SY)", 0);
    // Open to everyone.
    let open = create_desktop("open", "D:(A;;GA;;;WD)", 0);
    let small = create_desktop("small", "D:(A;;GA;;;WD)", 128);
    for program in ["graphics.exe", "loads_in_main.exe"] {
        for name in ["closed", "open", "missing", "small"] {
            let conditions = Conditions {
                desktop: Some(name),
                ..Conditions::default()
            };
            start(&format!("{program} on the desktop \"{name}\""), program, conditions);
        }
    }
    let _filling = fill_desktop(small);
    for program in ["graphics.exe", "loads_in_main.exe"] {
        let conditions = Conditions {
            desktop: Some("small"),
            ..Conditions::default()
        };
        start(
            &format!("{program} on the desktop \"small\", which is full"),
            program,
            conditions,
        );
    }
    for desktop in [closed, open, small] {
        // SAFETY: Each was opened once. One that a thread still uses stays open, and ends with this process.
        unsafe { CloseDesktop(desktop) };
    }
}
