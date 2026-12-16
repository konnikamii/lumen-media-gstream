//! `--shared`: the CLI plays the app's part of "Preview drawn into the page" (protocol.md). It
//! makes the memory and its header the way Lumen does, hands the engine its own handle
//! (`preview.attachShared`), and paints the newest published frame into its window with GDI, the
//! way Lumen's page draws it on a canvas. Identical in both repositories.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering, fence};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, RECT,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLACKNESS, COLORONCOLOR, DIB_RGB_COLORS, GetDC, PatBlt,
    ReleaseDC, SRCCOPY, SetStretchBltMode, StretchDIBits,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

const MAGIC: u32 = 0x464D_534C;
const HEADER_BYTES: usize = 256;
const SLOTS: usize = 3;
const SLOT_META: usize = 64;
const SLOT_META_BYTES: usize = 32;

pub struct SharedView {
    mapping: HANDLE,
    view: *mut u8,
    slot_bytes: usize,
    pub max: (u32, u32),
}

// Only read after creation (the header is written before anything else sees it).
unsafe impl Send for SharedView {}
unsafe impl Sync for SharedView {}

impl SharedView {
    /// Memory for frames up to `max` (width, height), with Lumen's header written.
    pub fn create(max: (u32, u32)) -> Result<Self, String> {
        let slot_bytes = max.0 as usize * max.1 as usize * 4;
        let bytes = HEADER_BYTES + SLOTS * slot_bytes;
        let mapping = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                (bytes >> 32) as u32,
                bytes as u32,
                None,
            )
        }
        .map_err(|error| format!("Can't make the shared memory: {error}"))?;
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, bytes) };
        if view.Value.is_null() {
            unsafe {
                let _ = CloseHandle(mapping);
            }
            return Err("Can't map the shared memory.".into());
        }
        let shared = Self {
            mapping,
            view: view.Value as *mut u8,
            slot_bytes,
            max,
        };
        let header = [
            MAGIC,
            1,
            SLOTS as u32,
            slot_bytes as u32,
            HEADER_BYTES as u32,
            max.0,
            max.1,
        ];
        for (i, value) in header.into_iter().enumerate() {
            shared.word(i * 4).store(value, Ordering::Relaxed);
        }
        fence(Ordering::Release);
        Ok(shared)
    }

    fn word(&self, byte: usize) -> &AtomicU32 {
        // A 4-aligned offset inside the mapped header.
        unsafe { &*(self.view.add(byte) as *const AtomicU32) }
    }

    /// `preview.attachShared`'s arguments, with a handle to the memory made for `process`.
    pub fn attach_args(&self, process: HANDLE) -> Result<Value, String> {
        let mut target = HANDLE::default();
        unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                self.mapping,
                process,
                &mut target,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
        }
        .map_err(|error| format!("Can't share the memory with the engine: {error}"))?;
        Ok(json!({
            "mapping": target.0 as usize,
            "bytes": HEADER_BYTES + SLOTS * self.slot_bytes,
            "version": 1,
            "headerBytes": HEADER_BYTES,
            "slots": SLOTS,
            "slotBytes": self.slot_bytes,
            "maxWidth": self.max.0,
            "maxHeight": self.max.1,
        }))
    }

    /// The newest published frame: serial, width, height, stride and its pixels.
    fn newest(&self) -> Option<(u32, u32, u32, u32, *const u8)> {
        let serial = self.word(32).load(Ordering::Acquire);
        if serial == 0 {
            return None;
        }
        let slot = self.word(36).load(Ordering::Relaxed) as usize % SLOTS;
        let meta = SLOT_META + slot * SLOT_META_BYTES;
        let (width, height, stride) = (
            self.word(meta + 4).load(Ordering::Relaxed),
            self.word(meta + 8).load(Ordering::Relaxed),
            self.word(meta + 12).load(Ordering::Relaxed),
        );
        let pixels = unsafe { self.view.add(HEADER_BYTES + slot * self.slot_bytes) };
        Some((serial, width, height, stride, pixels))
    }
}

impl Drop for SharedView {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view as *mut _,
            });
            let _ = CloseHandle(self.mapping);
        }
    }
}

/// Paints the newest frame into `hwnd`, centred with black bars like Lumen's page, whenever a new
/// one is published (and every 100 ms, for a window that was covered). Runs as long as the CLI;
/// once the window is gone it paints nothing.
pub fn paint(shared: Arc<SharedView>, hwnd: isize) {
    std::thread::spawn(move || {
        let window = HWND(hwnd as *mut _);
        let mut last = (0, Instant::now());
        let mut placed = (0, 0, 0, 0);
        loop {
            std::thread::sleep(Duration::from_millis(2));
            let Some((serial, width, height, stride, pixels)) = shared.newest() else {
                continue;
            };
            if serial == last.0 && last.1.elapsed() < Duration::from_millis(100) {
                continue;
            }
            last = (serial, Instant::now());
            let mut client = RECT::default();
            unsafe {
                let _ = GetClientRect(window, &mut client);
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: (stride / 4) as i32,
                        // Negative: rows top-down.
                        biHeight: -(height as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                // The largest rect with the frame's shape, centred.
                let scale = (client.right as f32 / width.max(1) as f32)
                    .min(client.bottom as f32 / height.max(1) as f32);
                let (w, h) = (
                    (width as f32 * scale).round() as i32,
                    (height as f32 * scale).round() as i32,
                );
                let rect = ((client.right - w) / 2, (client.bottom - h) / 2, w, h);
                let dc = GetDC(Some(window));
                if rect != placed {
                    placed = rect;
                    let _ = PatBlt(dc, 0, 0, client.right, client.bottom, BLACKNESS);
                }
                SetStretchBltMode(dc, COLORONCOLOR);
                StretchDIBits(
                    dc,
                    rect.0,
                    rect.1,
                    rect.2,
                    rect.3,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    Some(pixels as *const _),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                ReleaseDC(Some(window), dc);
            }
        }
    });
}
