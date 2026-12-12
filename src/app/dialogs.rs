//! 系统文件对话框的本地化（0.31.5）：界面语言读取、中英择一，以及内容动作集
//! “另存为…”用的“另存为 PNG”对话框。
//!
//! 域层不读界面语言：Capability 只给出默认文件名的中英两种
//! （`SurfacePort::save_image_as_dialog`），用哪一种、过滤器怎么写由这里按
//! 当前界面语言决定。

use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::domain::config::shards::AppearanceConfig;
use crate::domain::config::store::ConfigStore;
use crate::infra::data::pools::DbPools;

/// 当前界面语言（`AppearanceConfig.language`，BCP47 前缀，如 `zh` / `en`）。
pub(crate) async fn ui_language(app: &AppHandle) -> String {
    let pool = &app.state::<DbPools>().config;
    ConfigStore::get::<AppearanceConfig>(pool)
        .await
        .language
}

/// 中英择一：英文界面取后者，其余（含缺省）取前者。
pub(crate) fn localized<'a>(pair: (&'a str, &'a str), language: &str) -> &'a str {
    if language.starts_with("en") {
        pair.1
    } else {
        pair.0
    }
}

const PNG_FILTER: (&str, &str) = ("PNG 图片", "PNG image");

/// “另存为 PNG”对话框：默认文件名与过滤器按界面语言给，返回用户选定的绝对
/// 路径；取消返回 `None`。对话框是阻塞调用，放进阻塞线程池。
pub(crate) async fn save_png_as(
    app: &AppHandle,
    parent: Option<WebviewWindow>,
    default_name: (&str, &str),
) -> Result<Option<String>, String> {
    let language = ui_language(app).await;
    let default_name = localized(default_name, &language).to_string();
    let filter = localized(PNG_FILTER, &language);
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let mut dialog = app
            .dialog()
            .file()
            .add_filter(filter, &["png"])
            .set_file_name(default_name);
        if let Some(window) = parent {
            dialog = dialog.set_parent(&window);
        }
        dialog.blocking_save_file().map(|path| path.to_string())
    })
    .await
    .map_err(|error| format!("保存对话框任务失败: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localized_picks_by_the_language_prefix() {
        assert_eq!(localized(PNG_FILTER, "zh"), "PNG 图片");
        assert_eq!(localized(PNG_FILTER, "en"), "PNG image");
        assert_eq!(localized(PNG_FILTER, "en-US"), "PNG image");
        assert_eq!(localized(PNG_FILTER, "zh-TW"), "PNG 图片");
        assert_eq!(localized(PNG_FILTER, ""), "PNG 图片", "缺省按中文");
    }
}
