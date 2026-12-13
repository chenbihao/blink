//! 内置 Capability 集合（0.9.7 Step 2）。
//!
//! 每个能力一个文件 + 一个 `inventory::submit!`，自动进 `CapabilityRegistry`。
//! 新增能力 = 新建文件 + 写一行 submit，注册表零改动。
//!
//! **内置能力**（文档 §4.1）：
//! - [`screenshot`] — 0.11.7-f 统一入口，`op=list_displays|capture|crop|window`
//! - [`ocr_image`] — OCR 文字识别（0.11.7-c）
//! - [`read_clipboard`] — 读剪贴板 → `Text`/`Blob{png}`（0.19.1 图片分支）
//! - [`read_clipboard_history_image`] — 按 id 读剪贴板历史图片 → `Blob{png}`（0.19.1）
//! - [`list_clipboard_images`] — 列出剪贴板图片历史 → `Items`（0.19.1，sensitive=true）
//! - [`list_windows`] — 列出桌面可见窗口 → `Items`（0.19.2，sensitive=true）
//! - [`write_clipboard`] — 写剪贴板 → `Done`（图/文双模式）
//! - [`search_files`] — 搜文件 → `Items`（包装 FileEngine）
//! - [`read_text_file`] — 受控分页读取 UTF-8 文本文件（0.19.5，sensitive=true）
//! - [`search_apps`] — 搜应用 → `Items`（0.11.2 改进 5，共享 StartMenuEngine）
//! - [`search_clipboard_history`] — 搜剪贴板历史 → `Items`（0.11.5 改进 6，sensitive=true）
//! - [`open_url`] — 打开 URL → `Done`（0.14.2 从 Action 提升为 Capability）
//! - [`open_path`] — 打开文件/目录 → `Done`（0.14.2 从 Action 提升为 Capability）
//! - [`reveal_in_explorer`] — 资源管理器定位 → `Done`（0.14.2 从 Action 提升为 Capability）
//! - [`create_sticky`] — 创建便签并显示窗口 → `Done`（0.19.3，sensitive=true）
//! - [`set_sticky_geometry`] — 更新便签位置/尺寸 → `Done`（0.19.3）
//! - [`list_sticky`] — 列出全部便签（含已收起）→ `Items`（0.19.3，sensitive=true）
//! - [`read_sticky`] / [`update_sticky`] / [`set_sticky_visibility`] — 便签读写与显隐；
//!   回收站的 `trash_sticky` 已随删除回收功能退役（0.31.9）
//! - [`pin_image`] — 将 PNG 图片钉到桌面 → `Done`（0.19.3）
//! - [`analyze_image_palette`] — 分析图片配色方案 → `Text{JSON}`（0.20.7）

pub mod analyze_image_palette;
pub mod copy_clipboard_file_paths;
pub mod copy_clipboard_files;
pub mod create_sticky;
pub mod decode_qr;
pub mod diagnostics;
pub mod edit_clipboard_image;
pub mod get_settings;
pub mod image_input;
pub mod list_clipboard_images;
pub mod list_sticky;
pub mod list_windows;
pub mod manage_clipboard_history;
pub mod manage_window;
pub mod ocr_engine;
pub mod ocr_image;
pub mod open_chat;
pub mod open_clipboard_mode;
pub mod open_logs_data_dir;
pub mod open_path;
pub mod open_settings;
pub mod open_gif_editor; // 0.28.23：录制编辑器统一入口（激活会话/最近录制首页）
pub mod open_system_entry;
pub mod open_url;
pub mod pin_image;
pub mod pin_clipboard_entry;
pub mod read_attachment_text;
pub mod read_clipboard;
pub mod read_clipboard_history_image;
pub mod read_sticky;
pub mod read_text_file;
pub mod reveal_in_explorer;
mod quick_panel;
pub mod save_image_as; // 0.31.0：内容动作“另存为…”
pub mod screenshot;
pub mod search_apps;
pub mod search_clipboard_history;
pub mod search_files;
pub mod set_sticky_geometry;
pub mod set_sticky_visibility;
pub mod stage_quick_panel_image; // 0.31.0：内容动作“暂存到快捷面板”
pub mod start_content_editor;
pub mod start_region_capture;
pub mod sticky_common;
pub mod sticky_manager;
pub mod system_ops;
pub mod transcribe_audio;
pub mod update_setting;
pub mod update_sticky;
pub mod write_clipboard;
pub mod write_text_file;

#[cfg(test)]
mod tests {
    #[test]
    fn phase_0_19_5_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        for id in [
            "read_sticky",
            "update_sticky",
            "set_sticky_visibility",
            "read_text_file",
        ] {
            assert!(registry.get(id).is_some(), "{id} 应通过 inventory 注册");
        }
    }

    /// 0.31.9：删除与回收功能退役，旧能力 ID 不再注册——调用方按能力缺失处理。
    #[test]
    fn trash_sticky_is_no_long_registered() {
        let registry = crate::capability::CapabilityRegistry::new();
        assert!(registry.get("trash_sticky").is_none());
    }

    #[test]
    fn phase_0_23_2_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        for id in ["write_text_file"] {
            assert!(registry.get(id).is_some(), "{id} 应通过 inventory 注册");
        }
    }

    #[test]
    fn phase_0_19_8_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        for id in ["get_settings", "update_setting"] {
            assert!(registry.get(id).is_some(), "{id} 应通过 inventory 注册");
        }
    }

    #[test]
    fn phase_0_20_7_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        {
            let id = "analyze_image_palette";
            assert!(registry.get(id).is_some(), "{id} 应通过 inventory 注册");
        }
    }

    #[test]
    fn phase_0_21_1_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        for id in [
            "open_settings",
            "sticky_manager",
            "edit_clipboard_image",
            "lock",
            "shutdown",
            "restart",
            "sleep",
            "clear_history",
            "exit_blink",
            "open_logs",
            "open_data_dir",
            "blink_print_debug_info",
            "blink_debug_inithook",
        ] {
            assert!(registry.get(id).is_some(), "{id} 应通过 inventory 注册");
        }
    }

    #[test]
    fn phase_0_21_2_chord_starter_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        for id in [
            "open_chat",
            "start_region_capture",
            "open_clipboard_mode",
            "start_content_editor",
        ] {
            assert!(registry.get(id).is_some(), "{id} 应通过 inventory 注册");
        }
    }

    #[test]
    fn phase_0_26_16_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        assert!(
            registry.get("pin_clipboard_entry").is_some(),
            "pin_clipboard_entry 应通过 inventory 注册"
        );
    }

    #[test]
    fn phase_0_22_14_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        assert!(
            registry.get("manage_window").is_some(),
            "manage_window 应通过 inventory 注册"
        );
    }

    #[test]
    fn phase_0_22_16_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        assert!(
            registry.get("transcribe_audio").is_some(),
            "transcribe_audio 应通过 inventory 注册"
        );
    }

    #[test]
    fn phase_0_26_9_file_entry_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        for id in ["copy_clipboard_files", "copy_clipboard_file_paths"] {
            assert!(registry.get(id).is_some(), "{id} 应通过 inventory 注册");
        }
    }

    #[test]
    fn phase_0_31_0_content_action_capabilities_are_in_inventory() {
        let registry = crate::capability::CapabilityRegistry::new();
        for id in ["save_image_as", "stage_quick_panel_image"] {
            assert!(registry.get(id).is_some(), "{id} 应通过 inventory 注册");
        }
    }
}
