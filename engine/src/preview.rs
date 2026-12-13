//! The preview window: a borderless window the engine owns, rendered into by the backend. It starts
//! hidden; `preview.attach` makes it a child of the app's window (`WS_CHILD`, disabled so it never
//! takes focus or clicks), `preview.rect` moves it, `preview.detach` hides it again. Identical in
//! both repositories.

use std::sync::mpsc;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GWL_STYLE, GetClientRect, GetMessageW,
    HWND_TOP, IsWindow, MSG, RegisterClassW, SW_HIDE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WINDOW_STYLE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_DISABLED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
};
use windows::core::w;

use crate::protocol::{Error, ErrorKind, Rect};

/// A window handle as a number, so it can cross threads.
pub type RawHwnd = isize;

pub struct Preview {
    hwnd: RawHwnd,
    parent: Option<RawHwnd>,
}

fn hwnd(raw: RawHwnd) -> HWND {
    HWND(raw as *mut _)
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

impl Preview {
    /// Creates the (hidden) window on its own thread, which pumps its messages for the engine's life.
    pub fn new() -> Result<Self, Error> {
        // Rects from the app are physical pixels.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let (created, result) = mpsc::channel::<Result<RawHwnd, String>>();
        std::thread::Builder::new()
            .name("preview-window".into())
            .spawn(move || unsafe {
                let instance = match GetModuleHandleW(None) {
                    Ok(instance) => instance,
                    Err(error) => {
                        let _ = created.send(Err(error.to_string()));
                        return;
                    }
                };
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance.into(),
                    lpszClassName: w!("LumenMediaPreview"),
                    hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                    ..Default::default()
                };
                RegisterClassW(&class);
                let window = CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                    w!("LumenMediaPreview"),
                    w!("lumen-media preview"),
                    WS_POPUP | WS_CLIPCHILDREN,
                    0,
                    0,
                    640,
                    360,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                );
                match window {
                    Ok(window) => {
                        let _ = created.send(Ok(window.0 as RawHwnd));
                    }
                    Err(error) => {
                        let _ = created.send(Err(error.to_string()));
                        return;
                    }
                }
                let mut message = MSG::default();
                while GetMessageW(&mut message, None, 0, 0).as_bool() {
                    DispatchMessageW(&message);
                }
            })
            .map_err(|error| Error::new(ErrorKind::Internal, error.to_string()))?;
        let hwnd = result
            .recv()
            .map_err(|_| Error::new(ErrorKind::Internal, "The preview window thread failed."))?
            .map_err(|error| {
                Error::new(
                    ErrorKind::Internal,
                    format!("Could not create the preview window: {error}"),
                )
            })?;
        Ok(Self { hwnd, parent: None })
    }

    pub fn hwnd(&self) -> RawHwnd {
        self.hwnd
    }

    pub fn attach(&mut self, parent: RawHwnd, rect: Rect) -> Result<(), Error> {
        unsafe {
            if !IsWindow(Some(hwnd(parent))).as_bool() {
                return Err(Error::bad_request("`parentHwnd` is not a window."));
            }
            let style = WS_CHILD | WS_VISIBLE | WS_DISABLED | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
            SetWindowLongPtrW(hwnd(self.hwnd), GWL_STYLE, style.0 as isize);
            SetParent(hwnd(self.hwnd), Some(hwnd(parent)))
                .map_err(|error| Error::new(ErrorKind::Internal, error.to_string()))?;
        }
        self.parent = Some(parent);
        self.place(rect, true)
    }

    pub fn set_rect(&self, rect: Rect) -> Result<(), Error> {
        if self.parent.is_none() {
            return Err(Error::bad_request("The preview is not attached."));
        }
        self.place(rect, false)
    }

    fn place(&self, rect: Rect, frame_changed: bool) -> Result<(), Error> {
        // On attach, go above the parent's other children (an app's webview is one, covering its
        // client area); later moves keep the z-order.
        let flags = SWP_NOACTIVATE
            | SWP_SHOWWINDOW
            | if frame_changed {
                SWP_FRAMECHANGED
            } else {
                SWP_NOZORDER
            };
        unsafe {
            SetWindowPos(
                hwnd(self.hwnd),
                Some(HWND_TOP),
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                flags,
            )
        }
        .map_err(|error| Error::new(ErrorKind::Internal, error.to_string()))
    }

    pub fn detach(&mut self) {
        unsafe {
            let _ = ShowWindow(hwnd(self.hwnd), SW_HIDE);
            let style: WINDOW_STYLE = WS_POPUP | WS_CLIPCHILDREN;
            let _ = SetParent(hwnd(self.hwnd), None);
            SetWindowLongPtrW(hwnd(self.hwnd), GWL_STYLE, style.0 as isize);
        }
        self.parent = None;
    }

    /// The client size in physical pixels.
    #[allow(dead_code, reason = "used by backends that render themselves")]
    pub fn size(&self) -> (u32, u32) {
        client_size(self.hwnd)
    }
}

pub fn client_size(raw: RawHwnd) -> (u32, u32) {
    let mut rect = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd(raw), &mut rect);
    }
    (
        (rect.right - rect.left).max(0) as u32,
        (rect.bottom - rect.top).max(0) as u32,
    )
}
