//! Windows Shell API——UWP/MSIX 应用枚举（0.14.6 §2.3 从 domain/search/windows.rs 迁入），
//! 以及读取 `.lnk` 快捷方式指向哪里（0.31.14）。
//!
//! 把 Win32 Shell API 调用（COM init / SHCreateItemFromParsingName / IPropertyStore /
//! IShellLinkW）收进 infra，返回原始数据。domain 层用这些数据构造 `AppEntry` 和
//! 工作台的判定，不直接 `use windows::`。

/// 本线程的 COM 已按 STA 初始化，离开作用域时释放。线程原本是别的模型时
/// （`RPC_E_CHANGED_MODE`）这里没有初始化成功，也就不释放：那不是这里初始化的。
#[cfg(target_os = "windows")]
struct ComApartment(bool);

#[cfg(target_os = "windows")]
impl ComApartment {
    fn enter() -> Self {
        let initialized = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        }
        .is_ok();
        Self(initialized)
    }
}

#[cfg(target_os = "windows")]
impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// `CLSID_ShellLink`：系统的快捷方式对象。
#[cfg(target_os = "windows")]
const SHELL_LINK: windows::core::GUID =
    windows::core::GUID::from_u128(0x00021401_0000_0000_C000_000000000046);

/// 扫描 shell:AppsFolder 中的 UWP/MSIX 应用，返回 `(display_name, shell_path)` 列表。
///
/// `shell_path` 格式为 `shell:AppsFolder\{AppUserModelId}`，Windows Shell 原生支持此格式启动。
#[cfg(target_os = "windows")]
pub fn scan_uwp_apps() -> Vec<(String, String)> {
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{
        BHID_PropertyStore, BHID_StorageEnum, IEnumShellItems, IShellItem,
        SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY,
    };

    let start = std::time::Instant::now();
    let mut results = Vec::new();

    let _com = ComApartment::enter();

    let result = (|| -> Result<(), windows::core::Error> {
        unsafe {
            // 打开 shell:AppsFolder
            let apps_folder: IShellItem =
                SHCreateItemFromParsingName(windows::core::w!("shell:AppsFolder"), None)?;

            // 枚举子项
            let enum_items: IEnumShellItems = apps_folder.BindToHandler(None, &BHID_StorageEnum)?;

            let mut fetched: u32 = 0;
            let mut item_array: [Option<IShellItem>; 1] = [None];

            while enum_items.Next(&mut item_array, Some(&mut fetched)).is_ok() && fetched > 0 {
                let Some(ref item) = item_array[0] else {
                    continue;
                };

                // 获取显示名
                let display_name = match item.GetDisplayName(SIGDN_NORMALDISPLAY) {
                    Ok(pwstr) => {
                        let name = pwstr.to_string().unwrap_or_default();
                        // 释放 PWSTR（CoTaskMemAlloc 分配的）
                        if !pwstr.is_null() {
                            windows::Win32::System::Com::CoTaskMemFree(Some(
                                pwstr.as_ptr() as *const _
                            ));
                        }
                        name
                    }
                    Err(_) => continue,
                };

                if display_name.is_empty() {
                    continue;
                }

                // 获取 AppUserModelId
                let app_user_model_id = match item
                    .BindToHandler::<_, IPropertyStore>(None, &BHID_PropertyStore)
                {
                    Ok(prop_store) => {
                        let prop_var = prop_store.GetValue(&PKEY_AppUserModel_ID);
                        match prop_var {
                            Ok(var) if var.Anonymous.Anonymous.vt == VT_LPWSTR => {
                                let pwstr = var.Anonymous.Anonymous.Anonymous.pwszVal;
                                let id = if !pwstr.is_null() {
                                    pwstr.to_string().unwrap_or_default()
                                } else {
                                    String::new()
                                };
                                // PropVariantClear 释放内部资源
                                let mut var_mut = var;
                                let _ = windows::Win32::System::Com::StructuredStorage::PropVariantClear(&mut var_mut);
                                id
                            }
                            Ok(mut var) => {
                                let _ = windows::Win32::System::Com::StructuredStorage::PropVariantClear(&mut var);
                                String::new()
                            }
                            Err(_) => String::new(),
                        }
                    }
                    Err(_) => String::new(),
                };

                if app_user_model_id.is_empty() {
                    continue;
                }

                let shell_path = format!("shell:AppsFolder\\{}", app_user_model_id);
                results.push((display_name, shell_path));
            }
        }
        Ok(())
    })();

    if let Err(e) = result {
        tracing::debug!(error = %e, "scan_uwp_apps 失败");
    }

    let elapsed = start.elapsed();
    tracing::debug!(
        count = results.len(),
        elapsed_ms = elapsed.as_millis(),
        "AppsFolder 扫描完成"
    );

    results
}

#[cfg(not(target_os = "windows"))]
pub fn scan_uwp_apps() -> Vec<(String, String)> {
    Vec::new()
}

/// `.lnk` 指向的文件系统路径（0.31.14）。
///
/// 路径里的环境变量已由 Shell 展开。目标还在不在由调用方到磁盘上判断：
/// 快捷方式指向哪里，和它现在打不打得开，是两件事。
///
/// 返回 `None`：文件读不成快捷方式，或者它指向的不是文件系统路径
/// （网址，或控制面板、打包应用这类 Shell 命名空间里的对象）。
#[cfg(target_os = "windows")]
pub fn read_shortcut_target(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ,
    };
    use windows::Win32::UI::Shell::IShellLinkW;
    use windows::core::{Interface, PCWSTR};

    // Shell 给快捷方式目标留的缓冲（INFOTIPSIZE）。
    const MAX_TARGET: usize = 1024;

    let _com = ComApartment::enter();
    let read = || -> windows::core::Result<String> {
        unsafe {
            let path: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            let link: IShellLinkW = CoCreateInstance(&SHELL_LINK, None, CLSCTX_INPROC_SERVER)?;
            let file: IPersistFile = link.cast()?;
            file.Load(PCWSTR(path.as_ptr()), STGM_READ)?;
            let mut buffer = vec![0u16; MAX_TARGET];
            let mut found = WIN32_FIND_DATAW::default();
            link.GetPath(&mut buffer, &mut found, 0)?;
            Ok(PCWSTR(buffer.as_ptr()).to_string()?)
        }
    };
    match read() {
        Ok(target) => {
            let target = target.trim();
            (!target.is_empty()).then(|| target.to_owned())
        }
        Err(error) => {
            tracing::debug!(%path, error = %error, "读取快捷方式目标失败");
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn read_shortcut_target(_path: &str) -> Option<String> {
    None
}

/// 以管理员权限运行指定程序（UAC 提权，0.26.14）。
///
/// ShellExecuteW verb="runas"：弹 UAC 确认框，用户同意后以提升权限启动；
/// 拒绝时返回 `Cancelled`。用于 Everything 服务的显式安装
/// （`everything.exe -instance blink -install-service`）——**只在用户显式
/// 点击设置页按钮时调用**，绝不在后台静默提权。
///
/// 返回 `Ok(())` 仅表示提权请求已受理（ShellExecuteAsync 语义），安装是否
/// 成功由用户侧 UAC 与服务安装结果决定，调用方不据此断言服务已装好。
#[cfg(target_os = "windows")]
pub fn run_elevated(exe: &std::path::Path, args: &str) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe_w: Vec<u16> = exe
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let args_w: Vec<u16> = args.encode_utf16().chain(std::iter::once(0)).collect();
    let verb_w: Vec<u16> = "runas\0".encode_utf16().collect();

    // ShellExecuteW 返回值 > 32 表示成功（Win32 惯例）。
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(exe_w.as_ptr()),
            PCWSTR(args_w.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as usize > 32 {
        Ok(())
    } else {
        // SE_ERR_ACCESSDENIED(5) 之外的常见失败：用户取消 UAC 通常表现为 5。
        Err(format!("ShellExecuteW runas 失败（code={}）", result.0 as i32))
    }
}

#[cfg(not(target_os = "windows"))]
pub fn run_elevated(_exe: &std::path::Path, _args: &str) -> Result<(), String> {
    Err("run_elevated 仅支持 Windows".to_string())
}

/// 查询 Blink 命名服务当前是否正在运行。缺失、不可读或过渡状态返回 None。
#[cfg(windows)]
pub fn managed_everything_service_running() -> Option<bool> {
    use windows::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_HANDLE,
        SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS, SERVICE_STOPPED,
    };
    use windows::core::w;

    struct ServiceHandle(SC_HANDLE);
    impl Drop for ServiceHandle {
        fn drop(&mut self) {
            unsafe { let _ = CloseServiceHandle(self.0); }
        }
    }

    unsafe {
        let manager = ServiceHandle(OpenSCManagerW(None, None, SC_MANAGER_CONNECT).ok()?);
        let service = ServiceHandle(OpenServiceW(manager.0, w!("Everything (blink)"), SERVICE_QUERY_STATUS).ok()?);
        let mut status = SERVICE_STATUS::default();
        QueryServiceStatus(service.0, &mut status).ok()?;
        match status.dwCurrentState {
            SERVICE_RUNNING => Some(true),
            SERVICE_STOPPED => Some(false),
            _ => None,
        }
    }
}

/// 只读取 Blink 命名实例服务，拒绝接管指向其他可执行文件的同名服务。
#[cfg(target_os = "windows")]
pub fn managed_everything_service_installed(exe: &std::path::Path) -> Result<bool, String> {
    use winreg::{RegKey, enums::{HKEY_LOCAL_MACHINE, KEY_READ}};
    let key = match RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Services\Everything (blink)", KEY_READ) {
        Ok(key) => key,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    let command: String = key.get_value("ImagePath").map_err(|e| e.to_string())?;
    let command = command.trim();
    let path = if let Some(rest) = command.strip_prefix('"') {
        rest.split('"').next().unwrap_or_default()
    } else { command.split_whitespace().next().unwrap_or_default() };
    if !path.eq_ignore_ascii_case(&exe.to_string_lossy()) {
        return Err("同名 Everything (blink) 服务属于其他安装，未修改该服务".to_string());
    }
    Ok(true)
}

#[cfg(not(target_os = "windows"))]
pub fn managed_everything_service_installed(_exe: &std::path::Path) -> Result<bool, String> { Ok(false) }

/// 显式服务管理使用：在 blocking 线程等待提权程序退出，成功后才能删除文件。
#[cfg(target_os = "windows")]
pub fn run_elevated_wait(exe: &std::path::Path, args: &str) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NOASYNC};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let file: Vec<u16> = exe.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
    let parameters: Vec<u16> = args.encode_utf16().chain(Some(0)).collect();
    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(verb.as_ptr()), lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(parameters.as_ptr()), nShow: SW_HIDE.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info).map_err(|e| e.to_string())?;
        let outcome = (|| {
            if WaitForSingleObject(info.hProcess, 120_000) != WAIT_OBJECT_0 {
                return Err("等待服务管理程序超时，请检查服务状态后重试".to_string());
            }
            let mut code = 0;
            GetExitCodeProcess(info.hProcess, &mut code).map_err(|e| e.to_string())?;
            if code == 0 { Ok(()) } else { Err(format!("服务管理程序退出码 {code}")) }
        })();
        let _ = CloseHandle(info.hProcess);
        outcome
    }
}

#[cfg(not(target_os = "windows"))]
pub fn run_elevated_wait(_exe: &std::path::Path, _args: &str) -> Result<(), String> {
    Err("服务管理仅支持 Windows".to_string())
}

/// 快捷文件的读法。每份都在进程自己的临时目录里写一个真实的 `.lnk`，不碰用户的文件。
/// 指向网址或 Shell 命名空间对象的 `.lnk` 在这里造不出来，那两种留待实机复验。
#[cfg(all(test, target_os = "windows"))]
mod shortcut_tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
    use windows::Win32::UI::Shell::IShellLinkW;
    use windows::core::{Interface, PCWSTR};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// `directory` 里名为 `name` 的快捷方式，指向 `target`，由 Shell 自己写下。
    fn write_shortcut(directory: &Path, name: &str, target: &Path) -> PathBuf {
        let _com = ComApartment::enter();
        let shortcut = directory.join(name);
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&SHELL_LINK, None, CLSCTX_INPROC_SERVER)
                .expect("系统的快捷方式对象可以创建");
            link.SetPath(PCWSTR(wide(&target.to_string_lossy()).as_ptr()))
                .expect("可以设置快捷方式的目标");
            let file: IPersistFile = link.cast().expect("快捷方式对象也是 IPersistFile");
            file.Save(PCWSTR(wide(&shortcut.to_string_lossy()).as_ptr()), true)
                .expect("快捷方式可以保存");
        }
        shortcut
    }

    /// Shell 回报路径时大小写与分隔符可能与写入时不同，比的是同一个位置。
    fn same_place(read: &str, expected: &Path) -> bool {
        read.replace('/', "\\").eq_ignore_ascii_case(&expected.to_string_lossy().replace('/', "\\"))
    }

    #[test]
    fn a_shortcut_says_what_it_points_to() {
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("tool.exe");
        std::fs::write(&program, b"").unwrap();
        let folder = directory.path().join("projects");
        std::fs::create_dir(&folder).unwrap();

        let to_program = write_shortcut(directory.path(), "Tool.lnk", &program);
        let to_folder = write_shortcut(directory.path(), "Projects.lnk", &folder);
        let program = read_shortcut_target(&to_program.to_string_lossy()).unwrap();
        let folder = read_shortcut_target(&to_folder.to_string_lossy()).unwrap();
        assert!(same_place(&program, &directory.path().join("tool.exe")), "{program}");
        assert!(same_place(&folder, &directory.path().join("projects")), "{folder}");
    }

    #[test]
    fn a_shortcut_keeps_saying_where_it_pointed_once_the_target_is_gone() {
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("tool.exe");
        std::fs::write(&program, b"").unwrap();
        let shortcut = write_shortcut(directory.path(), "Tool.lnk", &program);
        std::fs::remove_file(&program).unwrap();

        let read = read_shortcut_target(&shortcut.to_string_lossy()).unwrap();
        assert!(same_place(&read, &program), "目标没了，快捷方式仍说出它指向哪里：{read}");
    }

    #[test]
    fn what_is_not_a_shortcut_points_nowhere() {
        let directory = tempfile::tempdir().unwrap();
        let plain = directory.path().join("notes.txt");
        std::fs::write(&plain, b"").unwrap();
        assert_eq!(read_shortcut_target(&plain.to_string_lossy()), None);
        assert_eq!(
            read_shortcut_target(&directory.path().join("missing.lnk").to_string_lossy()),
            None
        );
    }
}
