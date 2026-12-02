//! OLE drop input for a windowed WebView2. Copy/link effects keep the source intact.
use std::{cell::Cell, ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, ptr};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINTL},
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, TYMED_HGLOBAL},
            DataExchange::RegisterClipboardFormatW,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{
                CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK,
                DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, OleInitialize, OleUninitialize,
                RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::{
            Shell::{DragQueryFileW, HDROP},
            WindowsAndMessaging::EnumChildWindows,
        },
    },
    core::{BOOL, Ref, implement, w},
};

const MAX_ITEMS: u32 = 128;
const MAX_TEXT_BYTES: usize = 64 * 1024;

pub enum DropData {
    Paths { paths: Vec<PathBuf>, omitted: u32 },
    Urls(Vec<String>),
    Unsupported,
}

pub enum DropEvent {
    Over { x: i32, y: i32 },
    Leave,
    Drop { x: i32, y: i32, data: DropData },
}

/// Keep on the UI thread until the HWND is destroyed.
pub struct Registration {
    windows: Vec<HWND>,
}

impl Registration {
    /// The WebView2 child windows can own the OLE registration independently of
    /// the Tauri window. Register the same target throughout that window subtree.
    pub fn install(
        root: HWND,
        event: impl Fn(DropEvent) -> bool + 'static,
    ) -> windows::core::Result<Self> {
        unsafe extern "system" fn collect(hwnd: HWND, parameter: LPARAM) -> BOOL {
            let handles = unsafe { &mut *(parameter.0 as *mut Vec<HWND>) };
            handles.push(hwnd);
            true.into()
        }

        unsafe { OleInitialize(None)? };
        let mut registration = Self {
            windows: Vec::new(),
        };
        let mut handles = vec![root];
        let _ = unsafe {
            EnumChildWindows(
                Some(root),
                Some(collect),
                LPARAM(&mut handles as *mut _ as isize),
            )
        };
        let target: IDropTarget = Target {
            event: Box::new(event),
            entered: Cell::new(false),
            formats: UrlFormats::new(),
        }
        .into();
        let mut result = Ok(());
        for hwnd in handles {
            unsafe {
                let _ = RevokeDragDrop(hwnd);
            }
            match unsafe { RegisterDragDrop(hwnd, &target) } {
                Ok(()) => registration.windows.push(hwnd),
                Err(error) => result = Err(error),
            }
        }
        if registration.windows.is_empty() {
            result?;
        }
        Ok(registration)
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            for hwnd in self.windows.drain(..) {
                let _ = RevokeDragDrop(hwnd);
            }
            OleUninitialize();
        }
    }
}

struct UrlFormats {
    shell: u16,
    moz: u16,
    list: u16,
}

impl UrlFormats {
    fn new() -> Self {
        unsafe {
            Self {
                shell: RegisterClipboardFormatW(w!("UniformResourceLocatorW")) as u16,
                moz: RegisterClipboardFormatW(w!("text/x-moz-url")) as u16,
                list: RegisterClipboardFormatW(w!("text/uri-list")) as u16,
            }
        }
    }

    fn read(&self, object: &IDataObject) -> DropData {
        if let Some(medium) = Medium::get(object, CF_HDROP.0) {
            let hdrop = HDROP(medium.handle().0);
            let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
            if count > 0 {
                let paths = (0..count.min(MAX_ITEMS))
                    .map(|index| {
                        let size = unsafe { DragQueryFileW(hdrop, index, None) };
                        let mut path = vec![0; size as usize + 1];
                        let copied = unsafe { DragQueryFileW(hdrop, index, Some(&mut path)) };
                        PathBuf::from(OsString::from_wide(
                            &path[..(copied as usize).min(path.len())],
                        ))
                    })
                    .collect();
                return DropData::Paths {
                    paths,
                    omitted: count.saturating_sub(MAX_ITEMS),
                };
            }
        }
        if let Some(value) = Medium::get(object, self.shell).and_then(|medium| medium.text(true)) {
            return DropData::Urls(vec![value]);
        }
        if let Some(value) = Medium::get(object, self.list).and_then(|medium| medium.text(false)) {
            let urls = value
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .take(MAX_ITEMS as usize)
                .map(str::to_owned)
                .collect();
            return DropData::Urls(urls);
        }
        if let Some(value) = Medium::get(object, self.moz).and_then(|medium| medium.text(true))
            && let Some(url) = value.lines().next()
        {
            return DropData::Urls(vec![url.to_owned()]);
        }
        if let Some(value) =
            Medium::get(object, CF_UNICODETEXT.0).and_then(|medium| medium.text(true))
        {
            return DropData::Urls(vec![value]);
        }
        DropData::Unsupported
    }
}

struct Medium(STGMEDIUM);

impl Medium {
    fn get(object: &IDataObject, format: u16) -> Option<Self> {
        if format == 0 {
            return None;
        }
        let format = FORMATETC {
            cfFormat: format,
            ptd: ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let result = Self(unsafe { object.GetData(&format).ok()? });
        (result.0.tymed == TYMED_HGLOBAL.0 as u32).then_some(result)
    }

    fn handle(&self) -> windows::Win32::Foundation::HGLOBAL {
        // get accepts only a medium whose active union member is hGlobal.
        unsafe { self.0.u.hGlobal }
    }

    fn text(&self, wide: bool) -> Option<String> {
        let handle = self.handle();
        let bytes = unsafe { GlobalSize(handle) };
        if bytes == 0 || bytes > MAX_TEXT_BYTES {
            return None;
        }
        let memory = unsafe { GlobalLock(handle) };
        if memory.is_null() {
            return None;
        }
        let result = if wide {
            let data = unsafe { std::slice::from_raw_parts(memory.cast::<u16>(), bytes / 2) };
            let end = data
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(data.len());
            String::from_utf16(&data[..end]).ok()
        } else {
            let data = unsafe { std::slice::from_raw_parts(memory.cast::<u8>(), bytes) };
            let end = data
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(data.len());
            std::str::from_utf8(&data[..end]).ok().map(str::to_owned)
        };
        let _ = unsafe { GlobalUnlock(handle) };
        result
    }
}

impl Drop for Medium {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

#[implement(IDropTarget)]
struct Target {
    event: Box<dyn Fn(DropEvent) -> bool>,
    entered: Cell<bool>,
    formats: UrlFormats,
}

fn effect(output: *mut DROPEFFECT, accepted: bool) {
    if let Some(output) = unsafe { output.as_mut() } {
        *output = if accepted && output.contains(DROPEFFECT_COPY) {
            DROPEFFECT_COPY
        } else if accepted && output.contains(DROPEFFECT_LINK) {
            DROPEFFECT_LINK
        } else {
            DROPEFFECT_NONE
        };
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        _: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        output: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        self.entered.set(true);
        self.DragOver(MODIFIERKEYS_FLAGS(0), point, output)
    }

    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        output: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let accepted = (self.event)(DropEvent::Over {
            x: point.x,
            y: point.y,
        });
        effect(output, accepted);
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        if self.entered.replace(false) {
            (self.event)(DropEvent::Leave);
        }
        Ok(())
    }

    fn Drop(
        &self,
        object: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        output: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        self.entered.set(false);
        if !unsafe { output.as_ref() }.is_some_and(|allowed| {
            allowed.contains(DROPEFFECT_COPY) || allowed.contains(DROPEFFECT_LINK)
        }) {
            (self.event)(DropEvent::Leave);
            effect(output, false);
            return Ok(());
        }
        let data = object
            .as_ref()
            .map_or(DropData::Unsupported, |object| self.formats.read(object));
        let accepted = (self.event)(DropEvent::Drop {
            x: point.x,
            y: point.y,
            data,
        });
        effect(output, accepted);
        Ok(())
    }
}
