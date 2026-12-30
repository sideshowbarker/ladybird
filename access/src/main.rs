// Opens the certificate stores of Windows from a process that runs on a restricted, low-integrity token, and prints
// what it finds in them. Does the same for media decoders, network adapters, and a name lookup.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    windows::main();
}

#[cfg(windows)]
mod windows {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Cryptography::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::*;

    // winnt.h
    const SE_GROUP_INTEGRITY: u32 = 0x20;
    const WRITE_DAC: u32 = 0x4_0000;
    const SE_GROUP_LOGON_ID: u32 = 0xc000_0000;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn check(what: &str, result: i32) {
        if result == 0 {
            println!("ERROR: {what} failed with {}", unsafe { GetLastError() });
            std::process::exit(1);
        }
    }

    unsafe fn information(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Vec<u64> {
        let mut size = 0;
        unsafe { GetTokenInformation(token, class, null_mut(), 0, &mut size) };
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let result = unsafe { GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), size, &mut size) };
        check("GetTokenInformation", result);
        buffer
    }

    unsafe fn well_known(kind: WELL_KNOWN_SID_TYPE) -> Vec<u32> {
        let mut sid = vec![0u32; 17];
        let mut size = 68;
        let result = unsafe { CreateWellKnownSid(kind, null_mut(), sid.as_mut_ptr().cast(), &mut size) };
        check("CreateWellKnownSid", result);
        sid
    }

    unsafe fn integrity(token: HANDLE) -> u32 {
        unsafe {
            let label = information(token, TokenIntegrityLevel);
            let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            *GetSidSubAuthority(sid, *GetSidSubAuthorityCount(sid) as u32 - 1)
        }
    }

    unsafe fn read(name: &str, prints: bool) {
        let wanted = ["Starfield Root Certificate Authority - G2", "DigiCert Global Root G2", "ISRG Root X1"];
        unsafe {
            let store_name = wide(name);
            let store = CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                0,
                0,
                CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_READONLY_FLAG,
                store_name.as_ptr().cast(),
            );
            if store.is_null() {
                println!("  {name}: NOT OPENED, error {:#x}", GetLastError());
                return;
            }
            let (mut count, mut found) = (0, Vec::new());
            let mut certificate = null_mut();
            loop {
                certificate = CertEnumCertificatesInStore(store, certificate);
                if certificate.is_null() {
                    break;
                }
                count += 1;
                let mut subject = [0u16; 256];
                CertGetNameStringW(certificate, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, null(), subject.as_mut_ptr(), 256);
                let subject = String::from_utf16_lossy(&subject);
                let subject = subject.trim_end_matches('\0');
                if wanted.contains(&subject) {
                    found.push(subject.to_owned());
                }
            }
            let error = GetLastError();
            if prints {
                println!("  {name}: opened, {count} certificates, the enumeration ended with {error:#x}, has {found:?}");
            }
            CertCloseStore(store, 0);
        }
    }

    unsafe fn read_all(token: HANDLE) {
        unsafe {
            println!("integrity {:#x}, restricted {}", integrity(token), IsTokenRestricted(token) != 0);
            let names = ["ROOT", "CA", "Disallowed"];
            // The first round is the first use of the stores in a process that was just started.
            for round in 1..=3 {
                let start = std::time::Instant::now();
                for name in names {
                    let start = std::time::Instant::now();
                    read(name, round == 1);
                    println!("  {name}, round {round}: {:.1?}", start.elapsed());
                }
                println!("  all stores, round {round}: {:.1?}", start.elapsed());
            }
            super::decoders::list();
            let mut buffer = vec![0u64; 8192];
            let mut size = 65536;
            let result = windows_sys::Win32::NetworkManagement::IpHelper::GetAdaptersAddresses(
                0,
                0,
                null(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            );
            let (mut count, mut adapter) = (0, buffer.as_ptr().cast::<windows_sys::Win32::NetworkManagement::IpHelper::IP_ADAPTER_ADDRESSES_LH>());
            while result == 0 && !adapter.is_null() {
                count += 1;
                adapter = (*adapter).Next;
            }
            println!("  network adapters: result {result}, {count} found");
            let found = std::net::ToSocketAddrs::to_socket_addrs("example.com:443").map(Iterator::count);
            println!("  addresses of example.com: {found:?}");
        }
    }

    unsafe fn child() {
        unsafe {
            // The token that the first thread starts on may still open the token of the process. Then give it up, and
            // lower the integrity of the process.
            let mut token = null_mut();
            let access = TOKEN_QUERY | TOKEN_ADJUST_DEFAULT | WRITE_DAC;
            check("OpenProcessToken", OpenProcessToken(GetCurrentProcess(), access, &mut token));
            open_to_everyone(token);
            lower_integrity(token);
            check("SetThreadToken", SetThreadToken(null(), null_mut()));
            // A write to a protected place has to fail, or this process isn't restricted as intended.
            let directory = std::env::var("USERPROFILE").unwrap_or_default();
            let written = std::fs::write(format!("{directory}\\store-check.txt"), "x");
            println!("write to the user's profile: {written:?}");
            read_all(token);
        }
    }

    unsafe fn lower_integrity(token: HANDLE) {
        unsafe {
            let mut low = well_known(WinLowLabelSid);
            let label = TOKEN_MANDATORY_LABEL {
                Label: SID_AND_ATTRIBUTES { Sid: low.as_mut_ptr().cast(), Attributes: SE_GROUP_INTEGRITY },
            };
            let size = size_of::<TOKEN_MANDATORY_LABEL>() as u32 + GetLengthSid(label.Label.Sid);
            let result = SetTokenInformation(token, TokenIntegrityLevel, (&raw const label).cast(), size);
            check("SetTokenInformation", result);
        }
    }

    unsafe fn open_to_everyone(token: HANDLE) {
        unsafe {
            let mut descriptor: SECURITY_DESCRIPTOR = std::mem::zeroed();
            let pointer = (&raw mut descriptor).cast();
            check("InitializeSecurityDescriptor", InitializeSecurityDescriptor(pointer, 1));
            check("SetSecurityDescriptorDacl", SetSecurityDescriptorDacl(pointer, 1, null(), 0));
            check("SetKernelObjectSecurity", SetKernelObjectSecurity(token, DACL_SECURITY_INFORMATION, pointer));
        }
    }

    unsafe fn parent() {
        unsafe {
            let mut base = null_mut();
            check("OpenProcessToken", OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut base));
            println!("== The process as it was started");
            read_all(base);

            let user = information(base, TokenUser);
            let user = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let groups = information(base, TokenGroups);
            let groups = &*groups.as_ptr().cast::<TOKEN_GROUPS>();
            let groups = std::slice::from_raw_parts(groups.Groups.as_ptr(), groups.GroupCount as usize);

            let mut everyone = well_known(WinWorldSid);
            let mut users = well_known(WinBuiltinUsersSid);
            let mut interactive = well_known(WinInteractiveSid);
            let mut restricted_code = well_known(WinRestrictedCodeSid);
            let entry = |sid: *mut core::ffi::c_void| SID_AND_ATTRIBUTES { Sid: sid, Attributes: 0 };

            // As Libraries/LibSandbox/TokenWindows.cpp makes the final token of a process that may use the network.
            let kept = [everyone.as_mut_ptr(), users.as_mut_ptr(), interactive.as_mut_ptr()];
            let mut denied = Vec::new();
            let mut required = vec![
                entry(users.as_mut_ptr().cast()),
                entry(everyone.as_mut_ptr().cast()),
                entry(restricted_code.as_mut_ptr().cast()),
            ];
            let mut of_first_thread = vec![entry(user)];
            for group in groups {
                if group.Attributes & SE_GROUP_INTEGRITY != 0 {
                    continue;
                }
                of_first_thread.push(entry(group.Sid));
                if group.Attributes & SE_GROUP_LOGON_ID == SE_GROUP_LOGON_ID {
                    required.push(entry(group.Sid));
                } else if !kept.iter().any(|sid| EqualSid(sid.cast(), group.Sid) != 0) {
                    denied.push(entry(group.Sid));
                }
            }

            let mut final_token = null_mut();
            let result = CreateRestrictedToken(
                base,
                DISABLE_MAX_PRIVILEGE,
                denied.len() as u32,
                denied.as_ptr(),
                0,
                null(),
                required.len() as u32,
                required.as_ptr(),
                &mut final_token,
            );
            check("CreateRestrictedToken", result);
            open_to_everyone(final_token);

            let mut first = null_mut();
            let count = of_first_thread.len() as u32;
            let result =
                CreateRestrictedToken(base, 0, 0, null(), 0, null(), count, of_first_thread.as_ptr(), &mut first);
            check("CreateRestrictedToken for the first thread", result);
            let mut first_thread_token = null_mut();
            let result = DuplicateTokenEx(
                first,
                TOKEN_ALL_ACCESS,
                null(),
                SecurityImpersonation,
                TokenImpersonation,
                &mut first_thread_token,
            );
            check("DuplicateTokenEx", result);
            open_to_everyone(first_thread_token);

            println!("== A thread of this process on the restricted token");
            let mut low_thread_token = null_mut();
            let result = DuplicateTokenEx(
                final_token,
                TOKEN_ALL_ACCESS,
                null(),
                SecurityImpersonation,
                TokenImpersonation,
                &mut low_thread_token,
            );
            check("DuplicateTokenEx for the low token", result);
            open_to_everyone(low_thread_token);
            lower_integrity(low_thread_token);
            check("SetThreadToken for this thread", SetThreadToken(null(), low_thread_token));
            read_all(low_thread_token);
            check("SetThreadToken", SetThreadToken(null(), null_mut()));

            println!("== A process on the restricted token");
            let program = std::env::current_exe().unwrap();
            let mut command = wide(&format!("\"{}\" child", program.display()));
            let mut startup: STARTUPINFOW = std::mem::zeroed();
            startup.cb = size_of::<STARTUPINFOW>() as u32;
            let mut process: PROCESS_INFORMATION = std::mem::zeroed();
            let result = CreateProcessAsUserW(
                final_token,
                null(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_SUSPENDED,
                null(),
                null(),
                &startup,
                &mut process,
            );
            check("CreateProcessAsUserW", result);
            check("SetThreadToken for the child", SetThreadToken(&process.hThread, first_thread_token));
            ResumeThread(process.hThread);
            WaitForSingleObject(process.hProcess, 60_000);
            let mut code = 0;
            GetExitCodeProcess(process.hProcess, &mut code);
            println!("the process exited with {code:#x}");
            std::process::exit(i32::from(code != 0));
        }
    }

    pub fn main() {
        unsafe {
            if std::env::args().nth(1).as_deref() == Some("child") { child() } else { parent() }
        }
    }
}

#[cfg(windows)]
mod decoders {
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};

    pub fn list() {
        // SAFETY: The arrays that MFTEnumEx() writes are read for as many entries as it says, and then freed.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                println!("  Media Foundation didn't start: {error}");
                return;
            }
            let kinds = [
                ("H.264", MFT_CATEGORY_VIDEO_DECODER, MFMediaType_Video, MFVideoFormat_H264),
                ("HEVC", MFT_CATEGORY_VIDEO_DECODER, MFMediaType_Video, MFVideoFormat_HEVC),
                ("AAC", MFT_CATEGORY_AUDIO_DECODER, MFMediaType_Audio, MFAudioFormat_AAC),
            ];
            for (name, category, major, subtype) in kinds {
                let input = MFT_REGISTER_TYPE_INFO { guidMajorType: major, guidSubtype: subtype };
                for (which, flags) in [
                    ("software", MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER),
                    ("hardware", MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER),
                ] {
                    let mut found: *mut Option<IMFActivate> = std::ptr::null_mut();
                    let mut count = 0;
                    if let Err(error) = MFTEnumEx(category, flags, Some(&input), None, &mut found, &mut count) {
                        println!("  {name} {which} decoders: {error}");
                        continue;
                    }
                    let mut usable = Vec::new();
                    for index in 0..count as usize {
                        if let Some(activate) = (*found.add(index)).take() {
                            usable.push(match activate.ActivateObject::<IMFTransform>() {
                                Ok(_) => "usable".to_owned(),
                                Err(error) => error.to_string(),
                            });
                        }
                    }
                    CoTaskMemFree(Some(found.cast_const().cast()));
                    println!("  {name} {which} decoders: {count} found, {usable:?}");
                }
            }
            let _ = MFShutdown();
        }
    }
}
