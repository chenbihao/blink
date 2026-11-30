//! Windows 平台特定的搜索实现：扫描开始菜单与桌面的 .lnk 文件 + UWP/MSIX 应用。
//!
//! 0.14.6 §2.3：Win32 Shell API 调用已迁至 `infra/platform/shell.rs`，
//! 本文件只负责用 infra 返回的原始数据构造 `AppEntry`。

use std::path::PathBuf;

use super::AppEntry;

/// 扫描 shell:AppsFolder 中的 UWP/MSIX 应用。
///
/// 0.14.6 §2.3：Win32 Shell API 调用委托到 `infra::platform::shell::scan_uwp_apps`，
/// 本函数只负责把原始 `(display_name, shell_path)` 数据构造成 `AppEntry`。
pub fn scan_apps_folder() -> Vec<AppEntry> {
    let raw = blink_infra::platform::shell::scan_uwp_apps();
    raw.into_iter()
        .map(|(display_name, lnk_path)| {
            let pinyin_name = super::to_pinyin_initials(&display_name);
            let pinyin_full = super::to_pinyin_full(&display_name);
            AppEntry {
                name: display_name,
                pinyin_name,
                pinyin_full,
                description: Some(lnk_path.clone()),
                lnk_path,
                is_calc: false,
                score: 0.0,
                is_placeholder: false,
                is_error: false,
                source: "start_menu".to_string(),
                actions: vec![super::Action::default()],
                ..Default::default()
            }
        })
        .collect()
}

/// 扫描开始菜单（用户 / 系统）与桌面（用户 / 公共），收集所有 .lnk 条目。
/// `max_depth` 对全部根目录生效，控制递归深度（1=只扫根目录，2=扫一层子目录…）。
pub fn scan_start_menu(max_depth: u32) -> Vec<AppEntry> {
    let mut entries = Vec::new();
    for root in shortcut_roots() {
        scan_dir(&root, &mut entries, max_depth, 0);
    }
    entries
}

fn scan_dir(dir: &PathBuf, entries: &mut Vec<AppEntry>, max_depth: u32, current_depth: u32) {
    if current_depth >= max_depth {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        // 目录类型直接取目录枚举结果：Windows 上不产生额外系统调用（桌面下的文件夹可能很大），
        // 也不会顺着 junction / 符号链接走进扫描范围之外。
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_dir {
            scan_dir(&path, entries, max_depth, current_depth + 1);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
        {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if !name.is_empty() {
                let pinyin_name = super::to_pinyin_initials(&name);
                let pinyin_full = super::to_pinyin_full(&name);
                let lnk_path = path.to_string_lossy().to_string();
                entries.push(AppEntry {
                    name,
                    pinyin_name,
                    pinyin_full,
                    description: Some(lnk_path.clone()), // 副行显示路径
                    lnk_path,
                    is_calc: false,
                    score: 0.0,
                    is_placeholder: false,
                    is_error: false,
                    source: "start_menu".to_string(),
                    actions: vec![super::Action::default()],
                    ..Default::default()
                });
            }
        }
    }
}

/// 启动应用：直接打开 lnk 文件，Windows 自动解析并启动对应 exe。
pub fn launch(lnk_path: &str) -> Result<(), String> {
    open::that(lnk_path).map_err(|e| e.to_string())
}

/// 扫描范围内全部目录（根目录及会被枚举的子目录）的 `(路径, mtime)`，按路径排序，用于缓存失效检测。
///
/// 目录内新增、删除、改名会更新该目录的 mtime，所以子文件夹里的变化同样能触发增量扫描。
/// 深度口径与 `scan_dir` 一致：只收录会被枚举的目录。
pub fn dir_mtimes(max_depth: u32) -> Vec<(PathBuf, Option<std::time::SystemTime>)> {
    let mut mtimes = Vec::new();
    for root in shortcut_roots() {
        collect_dir_mtimes(&root, max_depth, 0, &mut mtimes);
    }
    mtimes.sort();
    mtimes
}

fn collect_dir_mtimes(
    dir: &std::path::Path,
    max_depth: u32,
    current_depth: u32,
    mtimes: &mut Vec<(PathBuf, Option<std::time::SystemTime>)>,
) {
    if current_depth >= max_depth {
        return;
    }
    let mtime = std::fs::metadata(dir).ok().and_then(|m| m.modified().ok());
    mtimes.push((dir.to_path_buf(), mtime));
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            collect_dir_mtimes(&entry.path(), max_depth, current_depth + 1, mtimes);
        }
    }
}

/// 获取开始菜单根目录列表。
pub fn start_menu_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(appdata).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Ok(program_data) = std::env::var("ProgramData") {
        roots.push(PathBuf::from(program_data).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    roots
}

/// 桌面根目录列表：用户桌面 + 公共桌面（资源管理器把两者合并显示为同一个桌面）。
///
/// 用户桌面经 Known Folder 解析，被重定向到 OneDrive 或其他盘时同样命中；公共桌面取
/// `%PUBLIC%\Desktop`（系统默认位置，dirs-next 未暴露对应的 Known Folder）。
pub fn desktop_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(desktop) = dirs_next::desktop_dir() {
        roots.push(desktop);
    }
    if let Some(public) = dirs_next::public_dir() {
        roots.push(public.join("Desktop"));
    }
    roots
}

/// 应用快捷方式的全部扫描根：开始菜单在前、桌面在后。扫描与 mtime 监测共用这一份清单。
pub fn shortcut_roots() -> Vec<PathBuf> {
    start_menu_roots()
        .into_iter()
        .chain(desktop_roots())
        .collect()
}

/// 解析单个 .lnk 文件为 AppEntry（用于增量扫描）。
pub fn parse_lnk_entry(lnk_path: &str) -> Option<AppEntry> {
    let path = PathBuf::from(lnk_path);
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();

    if name.is_empty() {
        return None;
    }

    let pinyin_name = super::to_pinyin_initials(&name);
    let pinyin_full = super::to_pinyin_full(&name);
    Some(AppEntry {
        name,
        pinyin_name,
        pinyin_full,
        description: Some(lnk_path.to_string()),
        lnk_path: lnk_path.to_string(),
        is_calc: false,
        score: 0.0,
        is_placeholder: false,
        is_error: false,
        source: "start_menu".to_string(),
        actions: vec![super::Action::default()],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `scan_dir` 的深度与扩展名语义：按 max_depth 递归、`.LNK` 不分大小写、非快捷方式不收。
    #[test]
    fn scan_dir_follows_depth_and_accepts_any_case_lnk_extension() {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::write(root.path().join("root.lnk"), b"").unwrap();
        std::fs::write(root.path().join("notes.txt"), b"").unwrap();
        let sub = root.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("nested.LNK"), b"").unwrap();
        let deeper = sub.join("deeper");
        std::fs::create_dir(&deeper).unwrap();
        std::fs::write(deeper.join("too-deep.lnk"), b"").unwrap();

        let mut entries = Vec::new();
        scan_dir(&root.path().to_path_buf(), &mut entries, 2, 0);

        let mut names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["nested", "root"]);
        assert!(entries
            .iter()
            .all(|e| std::path::Path::new(&e.lnk_path).starts_with(root.path())));
    }

    #[test]
    fn scan_dir_at_depth_one_stays_in_root() {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(root.path().join("sub")).unwrap();
        std::fs::write(root.path().join("sub").join("nested.lnk"), b"").unwrap();
        std::fs::write(root.path().join("root.lnk"), b"").unwrap();

        let mut entries = Vec::new();
        scan_dir(&root.path().to_path_buf(), &mut entries, 1, 0);

        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["root"]
        );
    }

    /// 指纹只收录会被枚举的目录：深度口径与 scan_dir 一致，更深一层的目录不进清单。
    #[test]
    fn dir_mtimes_cover_only_directories_within_scan_depth() {
        let root = tempfile::tempdir().expect("tempdir");
        let sub = root.path().join("sub");
        std::fs::create_dir_all(sub.join("deeper")).unwrap();

        let mut mtimes = Vec::new();
        collect_dir_mtimes(root.path(), 2, 0, &mut mtimes);

        assert_eq!(
            mtimes.iter().map(|(dir, _)| dir.as_path()).collect::<Vec<_>>(),
            [root.path(), sub.as_path()]
        );
        assert!(mtimes.iter().all(|(_, mtime)| mtime.is_some()));
    }

    /// 子文件夹里新增文件只改变该文件夹的 mtime——增量扫描据此发现收进文件夹的新快捷方式。
    #[test]
    fn new_file_in_subfolder_changes_only_that_folders_mtime_entry() {
        let root = tempfile::tempdir().expect("tempdir");
        let sub = root.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let mut before = Vec::new();
        collect_dir_mtimes(root.path(), 2, 0, &mut before);
        // 文件时间戳精度受系统时钟节拍限制，留出足够间隔再制造变化。
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(sub.join("new.lnk"), b"").unwrap();
        let mut after = Vec::new();
        collect_dir_mtimes(root.path(), 2, 0, &mut after);

        assert_eq!(before.len(), 2);
        assert_eq!(after.len(), 2);
        assert_eq!(before[0], after[0], "根目录 mtime 不应变化");
        assert_eq!(before[1].0, after[1].0);
        assert_ne!(before[1].1, after[1].1, "子文件夹 mtime 应前移");
    }
}
