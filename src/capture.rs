//! Screenshot of a part of the screen.
//!
//! The whole desktop is captured first and shown dimmed in a full-screen
//! overlay. Drag to choose the area (it lights up), release to take it. The
//! picture is the frozen one you were looking at, so moving content cannot
//! spoil the capture. Esc or a right-click cancels.

use std::{
    cell::RefCell,
    fs::File,
    io::BufWriter,
    mem::{size_of, zeroed},
    path::Path,
    ptr::{null, null_mut},
    sync::{
        Once,
        atomic::{AtomicIsize, Ordering},
    },
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
        CreateCompatibleDC, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint, FrameRect, GetDC,
        GetDIBits, HBITMAP, HDC, HGDIOBJ, InvalidateRect, PAINTSTRUCT, ReleaseDC, SRCCOPY, SelectObject, SetBkMode,
        SetDIBits, SetTextColor, TRANSPARENT, TextOutW,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE},
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, IDC_CROSS, LoadCursorW,
            MSG, PostQuitMessage, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN, SW_SHOW, SetCursor, SetForegroundWindow, ShowWindow, TranslateMessage, WM_DESTROY,
            WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN,
            WM_SETCURSOR, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, GetSystemMetrics,
        },
    },
};

use crate::win::{WM_CANCEL_SELECTION, wide};

/// A cut-out of the screen, as 8-bit RGB rows.
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// The whole desktop as BGRA rows, with the position of its top-left corner
/// (negative when a monitor sits left of or above the main one).
struct Screen {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    bgra: Vec<u8>,
}

const CLASS_NAME: &str = "ChatGPTHotkey.Selection";
/// Smaller selections are treated as an accidental click and ignored.
const MIN_SELECTION: i32 = 6;
/// BGR colour of the selection frame.
const FRAME_COLOR: u32 = 0x00FF_9600;

static OVERLAY: AtomicIsize = AtomicIsize::new(0);

/// The selection overlay while it is open, otherwise null.
pub fn overlay_hwnd() -> HWND {
    OVERLAY.load(Ordering::Relaxed) as HWND
}

// ---- Pure pixel helpers (unit tested) ---------------------------------------

/// Halves the brightness of every pixel.
fn dim(bgra: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bgra.len());
    for pixel in bgra.chunks_exact(4) {
        let value = u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
        out.extend_from_slice(&((value >> 1) & 0x7F7F_7F7F).to_ne_bytes());
    }
    out
}

/// Cuts the rectangle `[left, right) x [top, bottom)` out of the screen.
fn crop(screen: &Screen, left: i32, top: i32, right: i32, bottom: i32) -> Shot {
    let width = (right - left).max(0) as usize;
    let height = (bottom - top).max(0) as usize;
    let stride = screen.width as usize * 4;
    let mut rgb = Vec::with_capacity(width * height * 3);

    for y in top..bottom {
        let row = &screen.bgra[y as usize * stride..(y as usize + 1) * stride];
        for x in left..right {
            let at = x as usize * 4;
            rgb.extend_from_slice(&[row[at + 2], row[at + 1], row[at]]);
        }
    }
    Shot { width: width as u32, height: height as u32, rgb }
}

/// Writes the shot as a PNG file.
pub fn write_png(path: &Path, shot: &Shot) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("Could not create {}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), shot.width, shot.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| format!("Could not write the screenshot: {e}"))?;
    writer.write_image_data(&shot.rgb).map_err(|e| format!("Could not write the screenshot: {e}"))?;
    writer.finish().map_err(|e| format!("Could not write the screenshot: {e}"))
}

// ---- Capturing the desktop --------------------------------------------------

fn bitmap_info(width: i32, height: i32) -> BITMAPINFO {
    let mut info: BITMAPINFO = unsafe { zeroed() };
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    // Negative height: rows run from the top down.
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    info
}

fn grab_screen() -> Result<Screen, String> {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 0 || height <= 0 {
            return Err("Windows reported an empty screen.".to_string());
        }

        let screen_dc = GetDC(null_mut());
        let memory_dc = CreateCompatibleDC(screen_dc);
        let bitmap = CreateCompatibleBitmap(screen_dc, width, height);
        if screen_dc.is_null() || memory_dc.is_null() || bitmap.is_null() {
            DeleteObject(bitmap as HGDIOBJ);
            DeleteDC(memory_dc);
            ReleaseDC(null_mut(), screen_dc);
            return Err("Could not prepare a screenshot (out of graphics memory?).".to_string());
        }

        let previous = SelectObject(memory_dc, bitmap as HGDIOBJ);
        // CAPTUREBLT also catches layered and transparent windows.
        let copied = BitBlt(memory_dc, 0, 0, width, height, screen_dc, x, y, SRCCOPY | CAPTUREBLT);
        // A bitmap must not be selected into a device context while its bits are read.
        SelectObject(memory_dc, previous);

        let mut bgra = vec![0u8; width as usize * height as usize * 4];
        let mut info = bitmap_info(width, height);
        let lines = GetDIBits(
            memory_dc,
            bitmap,
            0,
            height as u32,
            bgra.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        );

        DeleteObject(bitmap as HGDIOBJ);
        DeleteDC(memory_dc);
        ReleaseDC(null_mut(), screen_dc);

        if copied == 0 || lines == 0 {
            return Err("Windows would not let the app capture the screen.".to_string());
        }
        // BitBlt leaves the alpha byte at zero; make the picture opaque.
        for pixel in bgra.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        Ok(Screen { x, y, width, height, bgra })
    }
}

// ---- The selection overlay --------------------------------------------------

struct Overlay {
    screen: Screen,
    /// Device contexts holding the bright picture, the dimmed one, and the
    /// back buffer that is drawn into and then copied to the window.
    bright_dc: HDC,
    dim_dc: HDC,
    back_dc: HDC,
    /// What each device context had selected before, to restore on cleanup.
    bitmaps: [(HBITMAP, HGDIOBJ); 3],
    anchor: Option<(i32, i32)>,
    cursor: (i32, i32),
    dragging: bool,
    /// The chosen rectangle: left, top, right, bottom.
    picked: Option<(i32, i32, i32, i32)>,
}

thread_local! {
    static OVERLAY_STATE: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

impl Overlay {
    unsafe fn new(screen: Screen) -> Result<Overlay, String> {
        unsafe {
            let (width, height) = (screen.width, screen.height);
            let screen_dc = GetDC(null_mut());
            let dimmed = dim(&screen.bgra);
            let info = bitmap_info(width, height);

            let make = |pixels: Option<&[u8]>| -> (HDC, HBITMAP, HGDIOBJ) {
                let dc = CreateCompatibleDC(screen_dc);
                let bitmap = CreateCompatibleBitmap(screen_dc, width, height);
                if let Some(pixels) = pixels {
                    SetDIBits(screen_dc, bitmap, 0, height as u32, pixels.as_ptr().cast(), &info, DIB_RGB_COLORS);
                }
                let previous = SelectObject(dc, bitmap as HGDIOBJ);
                (dc, bitmap, previous)
            };

            let (bright_dc, bright_bitmap, bright_prev) = make(Some(&screen.bgra));
            let (dim_dc, dim_bitmap, dim_prev) = make(Some(&dimmed));
            let (back_dc, back_bitmap, back_prev) = make(None);
            ReleaseDC(null_mut(), screen_dc);

            if bright_bitmap.is_null() || dim_bitmap.is_null() || back_bitmap.is_null() {
                let overlay = Overlay {
                    screen,
                    bright_dc,
                    dim_dc,
                    back_dc,
                    bitmaps: [(bright_bitmap, bright_prev), (dim_bitmap, dim_prev), (back_bitmap, back_prev)],
                    anchor: None,
                    cursor: (0, 0),
                    dragging: false,
                    picked: None,
                };
                overlay.release();
                return Err("Could not prepare the selection screen (out of graphics memory?).".to_string());
            }

            Ok(Overlay {
                screen,
                bright_dc,
                dim_dc,
                back_dc,
                bitmaps: [(bright_bitmap, bright_prev), (dim_bitmap, dim_prev), (back_bitmap, back_prev)],
                anchor: None,
                cursor: (0, 0),
                dragging: false,
                picked: None,
            })
        }
    }

    unsafe fn release(&self) {
        unsafe {
            for (dc, (bitmap, previous)) in [self.bright_dc, self.dim_dc, self.back_dc].into_iter().zip(self.bitmaps) {
                if !dc.is_null() {
                    SelectObject(dc, previous);
                    DeleteDC(dc);
                }
                if !bitmap.is_null() {
                    DeleteObject(bitmap as HGDIOBJ);
                }
            }
        }
    }

    /// The rectangle being dragged, clipped to the screen.
    fn selection(&self) -> Option<(i32, i32, i32, i32)> {
        let (ax, ay) = self.anchor?;
        let (cx, cy) = self.cursor;
        let left = ax.min(cx).clamp(0, self.screen.width);
        let right = ax.max(cx).clamp(0, self.screen.width);
        let top = ay.min(cy).clamp(0, self.screen.height);
        let bottom = ay.max(cy).clamp(0, self.screen.height);
        Some((left, top, right, bottom))
    }

    unsafe fn paint(&self, target: HDC) {
        unsafe {
            let (width, height) = (self.screen.width, self.screen.height);
            BitBlt(self.back_dc, 0, 0, width, height, self.dim_dc, 0, 0, SRCCOPY);

            if self.dragging
                && let Some((left, top, right, bottom)) = self.selection()
                && right > left
                && bottom > top
            {
                BitBlt(self.back_dc, left, top, right - left, bottom - top, self.bright_dc, left, top, SRCCOPY);
                let brush = CreateSolidBrush(FRAME_COLOR);
                let frame = RECT { left: left - 1, top: top - 1, right: right + 1, bottom: bottom + 1 };
                FrameRect(self.back_dc, &frame, brush);
                DeleteObject(brush as HGDIOBJ);
            }

            // A hint in the corner of the main screen.
            let hint = wide("Drag to select an area   -   Esc or right-click to cancel");
            SetBkMode(self.back_dc, TRANSPARENT as i32);
            SetTextColor(self.back_dc, 0x00FF_FFFF);
            TextOutW(self.back_dc, 24 - self.screen.x, 24 - self.screen.y, hint.as_ptr(), hint.len() as i32 - 1);

            BitBlt(target, 0, 0, width, height, self.back_dc, 0, 0, SRCCOPY);
        }
    }
}

fn point_from(lparam: LPARAM) -> (i32, i32) {
    (i32::from(lparam as i16), i32::from((lparam >> 16) as i16))
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_ERASEBKGND => 1,
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
                1
            }
            WM_PAINT => {
                let mut paint: PAINTSTRUCT = zeroed();
                let hdc = BeginPaint(hwnd, &mut paint);
                OVERLAY_STATE.with(|state| {
                    if let Some(overlay) = state.borrow().as_ref() {
                        overlay.paint(hdc);
                    }
                });
                EndPaint(hwnd, &paint);
                0
            }
            WM_LBUTTONDOWN => {
                OVERLAY_STATE.with(|state| {
                    if let Some(overlay) = state.borrow_mut().as_mut() {
                        let point = point_from(lparam);
                        overlay.anchor = Some(point);
                        overlay.cursor = point;
                        overlay.dragging = true;
                    }
                });
                SetCapture(hwnd);
                0
            }
            WM_MOUSEMOVE => {
                let redraw = OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    match state.as_mut() {
                        Some(overlay) if overlay.dragging => {
                            overlay.cursor = point_from(lparam);
                            true
                        }
                        _ => false,
                    }
                });
                if redraw {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_LBUTTONUP => {
                let finished = OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    let Some(overlay) = state.as_mut() else { return false };
                    if !overlay.dragging {
                        return false;
                    }
                    overlay.cursor = point_from(lparam);
                    overlay.dragging = false;
                    match overlay.selection() {
                        Some((l, t, r, b)) if r - l >= MIN_SELECTION && b - t >= MIN_SELECTION => {
                            overlay.picked = Some((l, t, r, b));
                            true
                        }
                        _ => {
                            // Just a click: start over.
                            overlay.anchor = None;
                            false
                        }
                    }
                });
                ReleaseCapture();
                if finished {
                    DestroyWindow(hwnd);
                } else {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_RBUTTONDOWN | WM_CANCEL_SELECTION => {
                DestroyWindow(hwnd);
                0
            }
            WM_KEYDOWN if wparam as u32 == u32::from(VK_ESCAPE) => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let class_name = wide(CLASS_NAME);
        let mut class: WNDCLASSW = zeroed();
        class.lpfnWndProc = Some(overlay_proc);
        class.hInstance = GetModuleHandleW(null());
        class.lpszClassName = class_name.as_ptr();
        class.hCursor = LoadCursorW(null_mut(), IDC_CROSS);
        RegisterClassW(&class);
    });
}

/// Shows the overlay and lets the user pick an area. Returns `None` when the
/// selection was cancelled. Must be called on a thread of its own: it runs a
/// message loop until the overlay closes.
pub fn select_region() -> Result<Option<Shot>, String> {
    let screen = grab_screen()?;
    register_class();

    let (screen_x, screen_y, screen_width, screen_height) = (screen.x, screen.y, screen.width, screen.height);
    let overlay = unsafe { Overlay::new(screen)? };
    OVERLAY_STATE.with(|state| *state.borrow_mut() = Some(overlay));

    unsafe {
        let class_name = wide(CLASS_NAME);
        let title = wide("Select area");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            screen_x,
            screen_y,
            screen_width,
            screen_height,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            if let Some(overlay) = OVERLAY_STATE.with(|state| state.borrow_mut().take()) {
                overlay.release();
            }
            return Err("Could not open the selection screen.".to_string());
        }

        OVERLAY.store(hwnd as isize, Ordering::Relaxed);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);

        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        OVERLAY.store(0, Ordering::Relaxed);
    }

    let overlay = OVERLAY_STATE.with(|state| state.borrow_mut().take()).ok_or("The selection screen disappeared.")?;
    unsafe {
        overlay.release();
    }

    Ok(overlay.picked.map(|(left, top, right, bottom)| crop(&overlay.screen, left, top, right, bottom)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_screen() -> Screen {
        // 4 x 3 screen where each pixel's blue channel is its index.
        let mut bgra = Vec::new();
        for index in 0..12u8 {
            bgra.extend_from_slice(&[index, 100 + index, 200, 255]);
        }
        Screen { x: 0, y: 0, width: 4, height: 3, bgra }
    }

    #[test]
    fn crop_returns_rgb_in_row_order() {
        let shot = crop(&sample_screen(), 1, 1, 3, 3);
        assert_eq!((shot.width, shot.height), (2, 2));
        // Pixels 5, 6, 9, 10 of the screen, as R, G, B.
        assert_eq!(shot.rgb, [200, 105, 5, 200, 106, 6, 200, 109, 9, 200, 110, 10]);
    }

    #[test]
    fn crop_of_the_whole_screen_keeps_every_pixel() {
        let screen = sample_screen();
        let shot = crop(&screen, 0, 0, 4, 3);
        assert_eq!(shot.rgb.len(), 4 * 3 * 3);
        assert_eq!(&shot.rgb[..3], &[200, 100, 0]);
        assert_eq!(&shot.rgb[shot.rgb.len() - 3..], &[200, 111, 11]);
    }

    #[test]
    fn dim_halves_each_channel_without_bleeding() {
        let dimmed = dim(&[255, 128, 1, 255, 10, 20, 30, 40]);
        assert_eq!(dimmed, [127, 64, 0, 127, 5, 10, 15, 20]);
    }

    #[test]
    fn png_file_round_trips() {
        let shot = Shot { width: 3, height: 2, rgb: (0..18).collect() };
        let path = std::env::temp_dir().join(format!("chatgpt-hotkey-test-{}.png", std::process::id()));
        write_png(&path, &shot).unwrap();

        let decoder = png::Decoder::new(std::io::BufReader::new(File::open(&path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buffer).unwrap();
        assert_eq!((info.width, info.height), (3, 2));
        assert_eq!(&buffer[..info.buffer_size()], &shot.rgb[..]);
        let _ = std::fs::remove_file(&path);
    }
}
