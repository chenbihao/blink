//! 平台抽象层：热键、窗口、本地化、上下文采集、选区抓取、剪贴板监听、截图、密钥、音频采集、文本注入、GPU 检测
//!
//! 0.14.6 §2.3：收纳从 domain 泄漏的 Win32 调用——icon 提取 / shell 枚举 / lock。

pub mod audio;
pub mod caret; // 0.23.x：前台文本光标矩形（G2 语音浮窗跟随光标）
pub mod clipboard;
pub mod context;
pub mod disk_space;
pub mod drop_target;
#[cfg(windows)]
pub mod dpi;
pub mod file_identity; // 0.22.16 H03：平台文件身份原语（AudioResourceRegistry 消费）
pub mod fs_guard; // 0.26.9：文件内容读取前的受限路径防御（UNC/网络盘/云占位/重解析点）
pub mod gpu; // 0.22.10：原 platform::python 随 PythonVenv Provider 退役，仅保留 CUDA 检测
pub mod hotkey;
#[cfg(windows)]
pub mod icon; // 0.14.6 §2.3：从 domain/search/icon.rs 迁入
pub mod image_editor;
pub mod inject;
pub mod locale;
pub mod lock; // 0.14.6 §2.3：从 domain/execution/builtin.rs 迁入
pub mod mapped_file;
pub mod ocr; // 0.14.7 W2：从 domain/capability/builtins/ocr_engine.rs 迁入
pub mod process;
pub mod screenshot;
pub mod secret;
pub mod selection;
pub mod shell; // 0.14.6 §2.3：从 domain/search/windows.rs 迁入
pub mod system_entries;
#[cfg(windows)]
pub mod uia;
pub mod window;

// ── 子进程窗口抑制（CREATE_NO_WINDOW）─────────────────────────────────────

/// Windows CreateProcess 标志：不创建控制台窗口。
///
/// Blink 是 GUI 应用（Tauri），从 GUI 进程 spawn 控制台子进程时
/// Windows 会为每个子进程创建一个新的控制台窗口，导致用户看到闪烁的
/// 黑色终端窗口。设置此标志可抑制该行为。
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 为 `std::process::Command` 设置 CREATE_NO_WINDOW（仅 Windows 生效）。
#[cfg(windows)]
pub fn no_window(mut cmd: std::process::Command) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(not(windows))]
pub fn no_window(cmd: std::process::Command) -> std::process::Command {
    cmd
}

/// 为 `tokio::process::Command` 设置 CREATE_NO_WINDOW（仅 Windows 生效）。
#[cfg(windows)]
pub fn no_window_tokio(mut cmd: tokio::process::Command) -> tokio::process::Command {
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(not(windows))]
pub fn no_window_tokio(cmd: tokio::process::Command) -> tokio::process::Command {
    cmd
}

/// 媒体计算使用低于普通交互的优先级，保护快捷键与输入线程。
pub fn background_media_command(cmd: tokio::process::Command) -> tokio::process::Command {
    let mut cmd = no_window_tokio(cmd);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW | 0x00004000); // BELOW_NORMAL_PRIORITY_CLASS
    cmd
}
