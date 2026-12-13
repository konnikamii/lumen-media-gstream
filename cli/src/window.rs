//! A plain top-level window for the engine's preview to attach to. Its key presses and size
//! changes come out as `UiEvent`s.

use std::sync::{Mutex, OnceLock, mpsc};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, IDC_ARROW, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SW_SHOW, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY,
    WM_KEYDOWN, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, w};

pub enum UiEvent {
    Key { vk: u16, shift: bool, ctrl: bool },
    Resized { width: i32, height: i32 },
    Closed,
}

static EVENTS: OnceLock<Mutex<mpsc::Sender<UiEvent>>> = OnceLock::new();

fn emit(event: UiEvent) {
    if let Some(events) = EVENTS.get()
        && let Ok(events) = events.lock()
    {
        let _ = events.send(event);
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_KEYDOWN => {
                emit(UiEvent::Key {
                    vk: wparam.0 as u16,
                    shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
                    ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
                });
                LRESULT(0)
            }
            WM_SIZE => {
                let size = lparam.0 as u32;
                emit(UiEvent::Resized {
                    width: (size & 0xffff) as i32,
                    height: (size >> 16) as i32,
                });
                LRESULT(0)
            }
            WM_CLOSE => {
                emit(UiEvent::Closed);
                let _ = DestroyWindow(window);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Window {
    hwnd: isize,
}

impl Window {
    /// Opens the window on its own thread. Only one per process.
    pub fn open(title: &str, events: mpsc::Sender<UiEvent>) -> Result<Self, String> {
        EVENTS
            .set(Mutex::new(events))
            .map_err(|_| "The window is already open.".to_string())?;
        let title = HSTRING::from(title);
        let (created, result) = mpsc::channel::<Result<isize, String>>();
        std::thread::spawn(move || unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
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
                lpszClassName: w!("LumenMediaCli"),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = match CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("LumenMediaCli"),
                &title,
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                1296,
                759,
                None,
                None,
                Some(instance.into()),
                None,
            ) {
                Ok(window) => window,
                Err(error) => {
                    let _ = created.send(Err(error.to_string()));
                    return;
                }
            };
            let _ = ShowWindow(window, SW_SHOW);
            let _ = created.send(Ok(window.0 as isize));
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        });
        let hwnd = result
            .recv()
            .map_err(|_| "The window thread failed.".to_string())??;
        Ok(Self { hwnd })
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    pub fn client_size(&self) -> (i32, i32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(HWND(self.hwnd as *mut _), &mut rect);
        }
        (rect.right - rect.left, rect.bottom - rect.top)
    }

    pub fn close(&self) {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.hwnd as *mut _)),
                WM_CLOSE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    pub fn set_title(&self, title: &str) {
        unsafe {
            let _ = SetWindowTextW(HWND(self.hwnd as *mut _), &HSTRING::from(title));
        }
    }
}
