use super::*;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GWL_EXSTYLE, WINDOW_EX_STYLE, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

#[test]
#[ignore = "creates an isolated hidden HWND to verify recording style transitions"]
fn recording_overlay_keeps_transparent_identity_when_mouse_interaction_changes() {
    struct Probe(HWND);
    impl Drop for Probe {
        fn drop(&mut self) {
            OVERLAY_RECORD_ACTIVE.store(false, Ordering::SeqCst);
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }
    let window = Probe(
        unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                windows::core::w!("STATIC"),
                windows::core::w!("Blink recording style test"),
                WS_POPUP,
                0,
                0,
                200,
                100,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap(),
    );
    assert!(
        unsafe {
            SetWindowSubclass(
                window.0,
                Some(screenshot_overlay_dpichanged_proc),
                SCREENSHOT_OVERLAY_SUBCLASS_ID,
                0,
            )
        }
        .as_bool()
    );
    let original = unsafe { GetWindowLongPtrW(window.0, GWL_EXSTYLE) } as u32;
    OVERLAY_RECORD_ACTIVE.store(true, Ordering::SeqCst);
    for pass_through in [true, false, true, false] {
        let requested = original
            | if pass_through {
                WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0
            } else {
                0
            };
        unsafe {
            SetWindowLongPtrW(window.0, GWL_EXSTYLE, requested as isize);
        }
        let actual = WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(window.0, GWL_EXSTYLE) } as u32);
        assert!(actual.contains(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE));
        assert_eq!(actual.contains(WS_EX_TRANSPARENT), pass_through);
    }
    OVERLAY_RECORD_ACTIVE.store(false, Ordering::SeqCst);
    unsafe {
        SetWindowLongPtrW(window.0, GWL_EXSTYLE, original as isize);
    }
    assert_eq!(
        unsafe { GetWindowLongPtrW(window.0, GWL_EXSTYLE) } as u32,
        original
    );
}

#[test]
fn virtual_desktop_rect_handles_mixed_dpi_and_negative_offsets() {
    use crate::platform::screenshot::DisplayGeometry;

    assert_eq!(virtual_desktop_rect(&[]), None);

    let dual = vec![
        DisplayGeometry {
            id: 0,
            name: "Primary".into(),
            x: 0,
            y: 0,
            w: 2560,
            h: 1440,
            dpi: 96,
            primary: true,
        },
        DisplayGeometry {
            id: 1,
            name: "Laptop".into(),
            x: 2560,
            y: -109,
            w: 3072,
            h: 1920,
            dpi: 192,
            primary: false,
        },
    ];
    assert_eq!(virtual_desktop_rect(&dual), Some((0, -109, 5632, 1920)));

    let left_secondary = vec![
        DisplayGeometry {
            id: 0,
            name: "Left".into(),
            x: -1920,
            y: -200,
            w: 1920,
            h: 1080,
            dpi: 144,
            primary: false,
        },
        DisplayGeometry {
            id: 1,
            name: "Primary".into(),
            x: 0,
            y: 0,
            w: 2560,
            h: 1440,
            dpi: 96,
            primary: true,
        },
    ];
    assert_eq!(
        virtual_desktop_rect(&left_secondary),
        Some((-1920, -200, 4480, 1640))
    );
}

#[test]
fn pack_lparam_i16_preserves_signed_coords_and_clamps_bounds() {
    let packed = pack_lparam_i16(5632, 1920).0 as usize;
    assert_eq!((packed & 0xFFFF) as u16, 5632);
    assert_eq!(((packed >> 16) & 0xFFFF) as u16, 1920);

    let neg = pack_lparam_i16(0, -109).0 as usize;
    assert_eq!((neg & 0xFFFF) as u16 as i16, 0);
    assert_eq!(((neg >> 16) & 0xFFFF) as u16 as i16, -109);

    let clamped = pack_lparam_i16(100_000, -100_000).0 as usize;
    assert_eq!((clamped & 0xFFFF) as u16 as i16, i16::MAX);
    assert_eq!(((clamped >> 16) & 0xFFFF) as u16 as i16, i16::MIN);
}

