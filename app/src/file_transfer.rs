//! Windows Shell file transfers. The receiving application performs the operation;
//! cancelling a drag or cutting to the clipboard never deletes source files.
use std::{ffi::{c_void, OsString}, os::windows::ffi::{OsStrExt, OsStringExt}, path::PathBuf, ptr};

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);
const DATA_OBJECT: Guid = Guid(0x0000010e, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const BHID_DATA_OBJECT: Guid = Guid(0xb8c0bd9f, 0xed24, 0x455c, [0x83, 0xe6, 0xd5, 0x39, 0x0c, 0x4f, 0xe8, 0xc4]);
type Obj = *mut *const Vtable;
#[repr(C)]
struct Vtable {
    query: usize, add_ref: usize,
    release: unsafe extern "system" fn(Obj) -> u32,
    get_data: unsafe extern "system" fn(Obj, *const Format, *mut Medium) -> i32,
    get_data_here: usize, query_data: usize, canonical: usize,
    set_data: unsafe extern "system" fn(Obj, *const Format, *const Medium, i32) -> i32,
}
#[repr(C)]
struct Format { id: u16, target: *mut c_void, aspect: u32, index: i32, medium: u32 }
#[repr(C)]
struct Medium { kind: u32, memory: *mut c_void, release: *mut c_void }
#[repr(C)]
struct ArrayVtable {
    query: usize, add_ref: usize,
    release: unsafe extern "system" fn(*mut *const ArrayVtable) -> u32,
    bind: unsafe extern "system" fn(*mut *const ArrayVtable, *mut c_void, *const Guid, *const Guid, *mut Obj) -> i32,
}
#[link(name = "shell32")]
unsafe extern "system" {
    fn SHParseDisplayName(name: *const u16, bind: *mut c_void, pidl: *mut *mut c_void, attributes: u32, out: *mut u32) -> i32;
    fn SHCreateShellItemArrayFromIDLists(count: u32, pidls: *const *mut c_void, out: *mut *mut *const ArrayVtable) -> i32;
    fn SHDoDragDrop(window: *mut c_void, data: Obj, source: *mut c_void, allowed: u32, effect: *mut u32) -> i32;
    fn DragQueryFileW(drop: *mut c_void, index: u32, name: *mut u16, len: u32) -> u32;
}
#[link(name = "ole32")]
unsafe extern "system" {
    fn OleInitialize(reserved: *mut c_void) -> i32;
    fn OleUninitialize();
    fn CoTaskMemFree(memory: *mut c_void);
    fn OleSetClipboard(data: Obj) -> i32;
    fn OleFlushClipboard() -> i32;
    #[cfg(test)]
    fn ReleaseStgMedium(medium: *mut Medium);
}
#[link(name = "user32")]
unsafe extern "system" {
    fn OpenClipboard(window: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(format: u32) -> *mut c_void;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetClipboardSequenceNumber() -> u32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, size: usize) -> *mut c_void;
    fn GlobalLock(memory: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(memory: *mut c_void) -> i32;
    fn GlobalFree(memory: *mut c_void) -> *mut c_void;
    fn GlobalSize(memory: *mut c_void) -> usize;
}
fn checked(hr: i32) -> Result<(), String> {
    if hr >= 0 { Ok(()) } else { Err(format!("Windows file transfer failed (0x{:08X})", hr as u32)) }
}
struct Ole;
impl Ole {
    fn new() -> Result<Self, String> {
        checked(unsafe { OleInitialize(ptr::null_mut()) })?;
        Ok(Self)
    }
}
impl Drop for Ole { fn drop(&mut self) { unsafe { OleUninitialize() } } }
struct Pidl(*mut c_void);
impl Drop for Pidl { fn drop(&mut self) { unsafe { CoTaskMemFree(self.0) } } }
struct Data(Obj);
impl Drop for Data { fn drop(&mut self) { if !self.0.is_null() { unsafe { ((**self.0).release)(self.0); } } } }

const SHELL_NAME: &str = "Windows cannot safely handle an item with this name. Nothing was selected; rename it first";

fn data(paths: &[PathBuf]) -> Result<Data, String> {
    if paths.is_empty() { return Err("No files selected".into()); }
    let mut pidls = Vec::new();
    for path in paths {
        if !crate::windows_fs::shell_can_address(path) { return Err(SHELL_NAME.into()); }
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut pidl = ptr::null_mut();
        let hr = unsafe { SHParseDisplayName(name.as_ptr(), ptr::null_mut(), &mut pidl, 0, ptr::null_mut()) };
        let pidl = Pidl(pidl);
        checked(hr)?;
        pidls.push(pidl);
    }
    let pointers: Vec<_> = pidls.iter().map(|p| p.0).collect();
    let mut array = ptr::null_mut();
    // The Shell array accepts absolute PIDLs from different parents (tree selection).
    unsafe {
        checked(SHCreateShellItemArrayFromIDLists(pointers.len() as u32, pointers.as_ptr(), &mut array))?;
        let mut object = ptr::null_mut();
        let hr = ((**array).bind)(array, ptr::null_mut(), &BHID_DATA_OBJECT, &DATA_OBJECT, &mut object);
        ((**array).release)(array);
        checked(hr)?;
        Ok(Data(object))
    }
}
fn effect_format() -> u32 {
    unsafe { RegisterClipboardFormatW(crate::win::wide("Preferred DropEffect").as_ptr()) }
}
impl Data {
    fn set(&self, id: u32, bytes: &[u8]) -> Result<(), String> {
        if id == 0 { return Err("Could not register clipboard format".into()); }
        // SetData takes ownership only on success. The movable memory remains
        // valid after this function returns and is released by the Shell object.
        unsafe {
            let memory = GlobalAlloc(2, bytes.len());
            if memory.is_null() { return Err("Could not allocate clipboard data".into()); }
            let buffer = GlobalLock(memory);
            if buffer.is_null() { GlobalFree(memory); return Err("Could not lock clipboard data".into()); }
            ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast(), bytes.len());
            GlobalUnlock(memory);
            let format = Format { id: id as u16, target: ptr::null_mut(), aspect: 1, index: -1, medium: 1 };
            let medium = Medium { kind: 1, memory, release: ptr::null_mut() };
            let hr = ((**self.0).set_data)(self.0, &format, &medium, 1);
            if hr < 0 { GlobalFree(memory); }
            checked(hr)
        }
    }
}
pub fn write(paths: &[PathBuf], cut: bool) -> Result<(), String> {
    let _ole = Ole::new()?;
    let object = data(paths)?;
    object.set(effect_format(), &(if cut { 2u32 } else { 1u32 }).to_le_bytes())?;
    checked(unsafe { OleSetClipboard(object.0) })?;
    // Render formats now so Explorer can still paste after this app closes.
    checked(unsafe { OleFlushClipboard() })
}
/// A cut is used up once pasted, as in Explorer. Left on the clipboard, a second paste would
/// move whatever has since appeared at the same paths.
pub fn forget_cut() {
    if let Ok(_ole) = Ole::new() { unsafe { OleSetClipboard(ptr::null_mut()); } }
}
pub fn drag(paths: &[PathBuf], look: &DragLook) -> Result<bool, String> {
    let _ole = Ole::new()?;
    let object = data(paths)?;
    // The Shell drags a bare cursor, and its own drag images fade out away from the
    // pointer. A card of our own beside the pointer keeps the dragged files in sight.
    let _card = drag_card::Follower::show(paths, look);
    let mut effect = 0;
    let hr = unsafe { SHDoDragDrop(ptr::null_mut(), object.0, ptr::null_mut(), 1 | 2 | 4, &mut effect) };
    checked(hr)?;
    Ok(hr == 0x40100 && effect != 0)
}
pub fn has_files() -> bool { unsafe { IsClipboardFormatAvailable(15) != 0 } }
pub fn sequence() -> u32 { unsafe { GetClipboardSequenceNumber() } }
struct Clipboard;
impl Clipboard {
    fn open() -> Result<Self, String> {
        if unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
            Err("Clipboard is busy; try again".into())
        } else { Ok(Self) }
    }
}
impl Drop for Clipboard { fn drop(&mut self) { unsafe { CloseClipboard(); } } }
pub fn read() -> Result<Option<(Vec<PathBuf>, bool)>, String> {
    if !has_files() { return Ok(None); }
    let _clipboard = Clipboard::open()?;
    unsafe {
        let drop = GetClipboardData(15);
        if drop.is_null() { return Err("Could not read clipboard files".into()); }
        let count = DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0);
        let mut paths = Vec::new();
        for i in 0..count {
            let len = DragQueryFileW(drop, i, ptr::null_mut(), 0);
            if len == 0 { continue; }
            let mut name = vec![0u16; len as usize + 1];
            if DragQueryFileW(drop, i, name.as_mut_ptr(), len + 1) != len {
                return Err("Could not read clipboard filename".into());
            }
            paths.push(PathBuf::from(OsString::from_wide(&name[..len as usize])));
        }
        let memory = GetClipboardData(effect_format());
        let mut cut = false;
        if !memory.is_null() && GlobalSize(memory) >= 4 {
            let p = GlobalLock(memory);
            if !p.is_null() { cut = ptr::read_unaligned(p.cast::<u32>()) & 2 != 0; GlobalUnlock(memory); }
        }
        Ok((!paths.is_empty()).then_some((paths, cut)))
    }
}
pub(crate) fn text() -> String {
    let Ok(_clipboard) = Clipboard::open() else { return String::new() };
    unsafe {
        let memory = GetClipboardData(13);
        if memory.is_null() { return String::new(); }
        let p = GlobalLock(memory).cast::<u16>();
        if p.is_null() { return String::new(); }
        let chars = std::slice::from_raw_parts(p, GlobalSize(memory) / 2);
        let end = chars.iter().position(|c| *c == 0).unwrap_or(chars.len());
        let text = String::from_utf16_lossy(&chars[..end]).replace("\r\n", "\n");
        GlobalUnlock(memory);
        text
    }
}
pub fn left_button_down() -> bool { unsafe { GetAsyncKeyState(1) < 0 } }

/// Colours of the card that follows the pointer outside the window, as RGB.
#[derive(Clone)]
pub struct DragLook { pub background: [u8; 3], pub text: [u8; 3], pub weak: [u8; 3], pub accent: [u8; 3] }

/// What the image says: the first item's name, and how many more come with it.
fn drag_caption(paths: &[PathBuf]) -> (String, Option<String>) {
    let first = paths.first().map(|p| crate::fsx::display_name(p)).unwrap_or_default();
    let more = match paths.len() {
        0 | 1 => None,
        2 => Some("+ 1 more item".into()),
        n => Some(format!("+ {} more items", n - 1)),
    };
    (first, more)
}

/// A card beside the pointer while the Shell carries files out of the window: the first
/// item's icon and name, as the label inside the window shows them. It is a layered,
/// click-through window of its own, so drop targets beneath it still see the pointer.
mod drag_card {
    use super::{c_void, ptr, DragLook, OsStrExt, PathBuf};
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

    #[repr(C)]
    struct BitmapInfo {
        size: u32, width: i32, height: i32, planes: u16, bit_count: u16, compression: u32,
        size_image: u32, x_ppm: i32, y_ppm: i32, used: u32, important: u32, colors: [u32; 1],
    }
    #[repr(C)]
    struct Rect { left: i32, top: i32, right: i32, bottom: i32 }
    #[repr(C)]
    #[derive(Clone, Copy, PartialEq)]
    struct Point { x: i32, y: i32 }
    #[repr(C)]
    struct FileInfo { icon: *mut c_void, index: i32, attributes: u32, display: [u16; 260], kind: [u16; 80] }
    #[repr(C)]
    struct WindowClass {
        style: u32, proc: unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize, class_extra: i32, window_extra: i32,
        instance: *mut c_void, icon: *mut c_void, cursor: *mut c_void, background: *mut c_void, menu: *const u16, name: *const u16,
    }
    #[repr(C)]
    struct Msg { window: *mut c_void, message: u32, w: usize, l: isize, time: u32, point: Point, private: u32 }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetFileInfoW(path: *const u16, attributes: u32, info: *mut FileInfo, size: u32, flags: u32) -> usize;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDpiForSystem() -> u32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn DrawIconEx(dc: *mut c_void, x: i32, y: i32, icon: *mut c_void, w: i32, h: i32, step: u32, brush: *mut c_void, flags: u32) -> i32;
        fn DestroyIcon(icon: *mut c_void) -> i32;
        fn DrawTextW(dc: *mut c_void, text: *const u16, len: i32, rect: *mut Rect, format: u32) -> i32;
        fn RegisterClassW(class: *const WindowClass) -> u16;
        fn DefWindowProcW(window: *mut c_void, message: u32, w: usize, l: isize) -> isize;
        fn CreateWindowExW(ex_style: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
            parent: *mut c_void, menu: *mut c_void, instance: *mut c_void, param: *mut c_void) -> *mut c_void;
        fn DestroyWindow(window: *mut c_void) -> i32;
        fn UpdateLayeredWindow(window: *mut c_void, screen: *mut c_void, position: *const Point, size: *const Point,
            source: *mut c_void, source_point: *const Point, key: u32, blend: *const u32, flags: u32) -> i32;
        fn SetWindowPos(window: *mut c_void, after: *mut c_void, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
        fn GetCursorPos(point: *mut Point) -> i32;
        fn PeekMessageW(msg: *mut Msg, window: *mut c_void, min: u32, max: u32, remove: u32) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(dc: *mut c_void) -> *mut c_void;
        fn DeleteDC(dc: *mut c_void) -> i32;
        fn CreateDIBSection(dc: *mut c_void, info: *const BitmapInfo, usage: u32, bits: *mut *mut c_void, section: *mut c_void, offset: u32) -> *mut c_void;
        fn SelectObject(dc: *mut c_void, object: *mut c_void) -> *mut c_void;
        fn DeleteObject(object: *mut c_void) -> i32;
        fn CreateFontW(height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32,
            strike: u32, charset: u32, precision: u32, clip: u32, quality: u32, pitch: u32, face: *const u16) -> *mut c_void;
        fn SetTextColor(dc: *mut c_void, color: u32) -> u32;
        fn SetBkMode(dc: *mut c_void, mode: i32) -> i32;
        fn GdiFlush() -> i32;
        fn GetStockObject(index: i32) -> *mut c_void;
    }

    const DT_SINGLELINE: u32 = 0x20;
    const DT_NOPREFIX: u32 = 0x800;
    const DT_CALCRECT: u32 = 0x400;
    const DT_END_ELLIPSIS: u32 = 0x8000;
    const DT_VCENTER: u32 = 0x4;

    struct Gdi(*mut c_void);
    impl Drop for Gdi { fn drop(&mut self) { if !self.0.is_null() { unsafe { DeleteObject(self.0); } } } }
    struct Dc(*mut c_void);
    impl Drop for Dc { fn drop(&mut self) { if !self.0.is_null() { unsafe { DeleteDC(self.0); } } } }

    /// A rendered card: premultiplied BGRA pixels, selected into `dc` for UpdateLayeredWindow.
    pub(super) struct Card { pub width: i32, pub height: i32, dc: Dc, _bitmap: Gdi, #[cfg_attr(not(test), allow(dead_code))] bits: *mut u32 }
    #[cfg(test)]
    impl Card {
        pub(super) fn pixels(&self) -> &[u32] {
            // SAFETY: the DIB section lives as long as `_bitmap` and holds width × height pixels.
            unsafe { std::slice::from_raw_parts(self.bits, (self.width * self.height) as usize) }
        }
    }

    /// Shows the card until dropped; its own thread keeps it beside the pointer, because
    /// the Shell's drag loop holds this one.
    pub(super) struct Follower { stop: Arc<AtomicBool>, thread: Option<std::thread::JoinHandle<()>> }
    impl Follower {
        pub(super) fn show(paths: &[PathBuf], look: &DragLook) -> Self {
            let stop = Arc::new(AtomicBool::new(false));
            let (paths, look, flag) = (paths.to_vec(), look.clone(), stop.clone());
            let thread = std::thread::Builder::new().name("drag-card".into())
                .spawn(move || follow(&paths, &look, &flag)).ok();
            Self { stop, thread }
        }
    }
    impl Drop for Follower {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() { let _ = thread.join(); }
        }
    }

    unsafe extern "system" fn window_proc(window: *mut c_void, message: u32, w: usize, l: isize) -> isize {
        const WM_NCHITTEST: u32 = 0x84;
        const HTTRANSPARENT: isize = -1;
        if message == WM_NCHITTEST { return HTTRANSPARENT; }
        unsafe { DefWindowProcW(window, message, w, l) }
    }

    /// Where the card goes: below and right of the pointer like the label inside the
    /// window, flipped to the other side near the edges of the screen.
    fn place(pointer: Point, width: i32, height: i32, scale: f32) -> Point {
        let (dx, dy) = ((16.0 * scale) as i32, (12.0 * scale) as i32);
        let [left, top, right, bottom] = crate::win::work_area_at(pointer.x as f32, pointer.y as f32)
            .map_or([i32::MIN, i32::MIN, i32::MAX, i32::MAX], |a| a.map(|v| v as i32));
        let x = if pointer.x.saturating_add(dx + width) > right { pointer.x - dx - width } else { pointer.x + dx };
        let y = if pointer.y.saturating_add(dy + height) > bottom { pointer.y - dy - height } else { pointer.y + dy };
        Point { x: x.max(left), y: y.max(top) }
    }

    fn follow(paths: &[PathBuf], look: &DragLook, stop: &AtomicBool) {
        let Some(card) = render(paths, look) else { return };
        let scale = unsafe { GetDpiForSystem() }.max(96) as f32 / 96.0;
        unsafe {
            let name = crate::win::wide("FerrousCommanderDragCard");
            let instance = GetModuleHandleW(ptr::null());
            let class = WindowClass {
                style: 0, proc: window_proc, class_extra: 0, window_extra: 0, instance, icon: ptr::null_mut(),
                cursor: ptr::null_mut(), background: ptr::null_mut(), menu: ptr::null(), name: name.as_ptr(),
            };
            RegisterClassW(&class); // Fails harmlessly once already registered.
            // Layered, transparent to the mouse, topmost, never activated, off the taskbar.
            const EX: u32 = 0x0008_0000 | 0x0000_0020 | 0x0000_0008 | 0x0800_0000 | 0x0000_0080;
            const WS_POPUP: u32 = 0x8000_0000;
            let window = CreateWindowExW(EX, name.as_ptr(), ptr::null(), WS_POPUP, 0, 0, card.width, card.height,
                ptr::null_mut(), ptr::null_mut(), instance, ptr::null_mut());
            if window.is_null() { return; }
            let mut pointer = Point { x: 0, y: 0 };
            GetCursorPos(&mut pointer);
            let size = Point { x: card.width, y: card.height };
            let origin = Point { x: 0, y: 0 };
            // BLENDFUNCTION: AC_SRC_OVER, opaque, per-pixel alpha.
            let blend = u32::from_le_bytes([0, 0, 255, 1]);
            let at = place(pointer, card.width, card.height, scale);
            const ULW_ALPHA: u32 = 2;
            UpdateLayeredWindow(window, ptr::null_mut(), &at, &size, card.dc.0, &origin, 0, &blend, ULW_ALPHA);
            const SWP_SHOW: u32 = 0x0001 | 0x0010 | 0x0040; // no size, no activate, show
            const HWND_TOPMOST: *mut c_void = -1isize as *mut c_void;
            SetWindowPos(window, HWND_TOPMOST, at.x, at.y, 0, 0, SWP_SHOW);
            let mut last = pointer;
            let mut msg = std::mem::zeroed::<Msg>();
            while !stop.load(Ordering::Relaxed) {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, 1) != 0 { DispatchMessageW(&msg); }
                if GetCursorPos(&mut pointer) != 0 && pointer != last {
                    last = pointer;
                    let at = place(pointer, card.width, card.height, scale);
                    SetWindowPos(window, HWND_TOPMOST, at.x, at.y, 0, 0, 0x0001 | 0x0010);
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            DestroyWindow(window);
        }
    }

    fn mix(a: u32, b: u32, t: f32) -> u32 {
        let channel = |shift: u32| {
            let (x, y) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
            ((x + (y - x) * t).round() as u32) << shift
        };
        channel(0) | channel(8) | channel(16) | 0xff00_0000
    }
    fn premultiply(p: u32, alpha: f32) -> u32 {
        let channel = |shift: u32| ((((p >> shift) & 0xff) as f32 * alpha).round() as u32) << shift;
        channel(0) | channel(8) | channel(16) | (((255.0 * alpha).round() as u32) << 24)
    }

    /// The card, matching the label inside the window: raised ground, accent edge, rounded corners.
    pub(super) fn render(paths: &[PathBuf], look: &DragLook) -> Option<Card> {
        let (name, more) = super::drag_caption(paths);
        let scale = unsafe { GetDpiForSystem() }.max(96) as f32 / 96.0;
        let px = |v: f32| (v * scale).round() as i32;
        let icon_size = unsafe { GetSystemMetrics(11) }.max(16); // SM_CXICON, already scaled
        let (pad_x, pad_y, gap, max_text) = (px(12.0), px(8.0), px(10.0), px(300.0));
        unsafe {
            let dc = Dc(CreateCompatibleDC(ptr::null_mut()));
            if dc.0.is_null() { return None; }
            let face = crate::win::wide("Segoe UI");
            let bold = Gdi(CreateFontW(-px(13.0), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()));
            let plain = Gdi(CreateFontW(-px(12.0), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()));
            let measure = |font: &Gdi, text: &[u16]| {
                SelectObject(dc.0, font.0);
                let mut r = Rect { left: 0, top: 0, right: max_text, bottom: 0 };
                DrawTextW(dc.0, text.as_ptr(), text.len() as i32, &mut r, DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT);
                (r.right.min(max_text), r.bottom)
            };
            let more: Option<Vec<u16>> = more.map(|m| m.encode_utf16().collect());
            // A long name loses its middle, keeping its end and extension in view.
            let mut name: Vec<u16> = name.encode_utf16().collect();
            if measure(&bold, &name).0 >= max_text {
                let chars: Vec<char> = String::from_utf16_lossy(&name).chars().collect();
                let tail = chars.len().min(12);
                let shortened = |head: usize| -> Vec<u16> {
                    let text: String = chars[..head].iter().chain(['…'].iter()).chain(chars[chars.len() - tail..].iter()).collect();
                    text.encode_utf16().collect()
                };
                let (mut low, mut high) = (0, chars.len() - tail);
                while low < high {
                    let mid = (low + high).div_ceil(2);
                    if measure(&bold, &shortened(mid)).0 < max_text { low = mid } else { high = mid - 1 }
                }
                name = shortened(low);
            }
            let (name_w, name_h) = measure(&bold, &name);
            let (more_w, more_h) = more.as_ref().map_or((0, 0), |m| measure(&plain, m));
            let text_w = name_w.max(more_w).max(1);
            let text_h = name_h + more_h;
            let height = icon_size.max(text_h) + 2 * pad_y;
            let width = pad_x + icon_size + gap + text_w + pad_x;

            let info = BitmapInfo {
                size: std::mem::size_of::<BitmapInfo>() as u32 - 4, width, height: -height, planes: 1, bit_count: 32,
                compression: 0, size_image: 0, x_ppm: 0, y_ppm: 0, used: 0, important: 0, colors: [0],
            };
            let mut bits = ptr::null_mut();
            let bitmap = Gdi(CreateDIBSection(dc.0, &info, 0, &mut bits, ptr::null_mut(), 0));
            if bitmap.0.is_null() || bits.is_null() { return None; }
            SelectObject(dc.0, bitmap.0);
            let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (width * height) as usize);
            let bgra = |[r, g, b]: [u8; 3]| 0xff00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32;
            let ground = bgra(look.background);
            pixels.fill(ground);

            // The first item's own icon, as Explorer shows it.
            let first: Vec<u16> = paths.first().map(|p| p.as_os_str().encode_wide().chain(Some(0)).collect()).unwrap_or_else(|| vec![0]);
            let mut file = FileInfo { icon: ptr::null_mut(), index: 0, attributes: 0, display: [0; 260], kind: [0; 80] };
            if SHGetFileInfoW(first.as_ptr(), 0, &mut file, std::mem::size_of::<FileInfo>() as u32, 0x100) != 0 && !file.icon.is_null() {
                DrawIconEx(dc.0, pad_x, (height - icon_size) / 2, file.icon, icon_size, icon_size, 0, ptr::null_mut(), 3);
                DestroyIcon(file.icon);
            }
            SetBkMode(dc.0, 1);
            let rgb = |[r, g, b]: [u8; 3]| r as u32 | (g as u32) << 8 | (b as u32) << 16;
            let left = pad_x + icon_size + gap;
            let top = (height - text_h) / 2;
            let flags = DT_SINGLELINE | DT_NOPREFIX | DT_VCENTER;
            SelectObject(dc.0, bold.0);
            SetTextColor(dc.0, rgb(look.text));
            let mut r = Rect { left, top, right: left + text_w, bottom: top + name_h };
            DrawTextW(dc.0, name.as_ptr(), name.len() as i32, &mut r, flags | DT_END_ELLIPSIS);
            if let Some(more) = &more {
                SelectObject(dc.0, plain.0);
                SetTextColor(dc.0, rgb(look.weak));
                let mut r = Rect { left, top: top + name_h, right: left + text_w, bottom: top + text_h };
                DrawTextW(dc.0, more.as_ptr(), more.len() as i32, &mut r, flags | DT_END_ELLIPSIS);
            }
            GdiFlush();
            // A font still selected into the DC could not be deleted.
            SelectObject(dc.0, GetStockObject(17)); // DEFAULT_GUI_FONT

            // GDI leaves alpha at zero where it drew. Shape the card from a rounded
            // rectangle's signed distance: a 1 px accent edge, smooth corners.
            let radius = 6.0 * scale;
            let accent = bgra(look.accent);
            let (half_w, half_h) = (width as f32 / 2.0, height as f32 / 2.0);
            for y in 0..height {
                for x in 0..width {
                    let qx = (x as f32 + 0.5 - half_w).abs() - (half_w - radius);
                    let qy = (y as f32 + 0.5 - half_h).abs() - (half_h - radius);
                    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
                    let p = &mut pixels[(y * width + x) as usize];
                    let edge = (outside + 1.5).clamp(0.0, 1.0);
                    let coverage = (0.5 - outside).clamp(0.0, 1.0);
                    *p = premultiply(mix(*p | 0xff00_0000, accent, edge), coverage);
                }
            }
            Some(Card { width, height, dc, _bitmap: bitmap, bits: bits.cast() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_selection_exposes_real_files_and_move_effect() {
        let _ole = Ole::new().unwrap();
        // The Shell reports long names; %TEMP% may hold an 8.3 alias of the profile folder.
        let root = crate::windows_fs::shown(&std::fs::canonicalize(std::env::temp_dir()).unwrap()).join(format!("fc_data_{}", std::process::id()));
        let folder = root.join("Folder Łódź");
        let nested = root.join("other");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        let file = nested.join("Zażółć 日本語.txt");
        std::fs::write(&file, b"untouched").unwrap();
        let paths = vec![folder.clone(), file.clone()];
        {
            let object = data(&paths).unwrap();
            for effect in [1u32, 2] {
                object.set(effect_format(), &effect.to_le_bytes()).unwrap();
                for id in [15, effect_format()] {
                    let format = Format { id: id as u16, target: ptr::null_mut(), aspect: 1, index: -1, medium: 1 };
                    let mut medium = Medium { kind: 0, memory: ptr::null_mut(), release: ptr::null_mut() };
                    unsafe {
                        checked(((**object.0).get_data)(object.0, &format, &mut medium)).unwrap();
                        assert_eq!(medium.kind, 1);
                        if id == 15 {
                            assert_eq!(DragQueryFileW(medium.memory, u32::MAX, ptr::null_mut(), 0), 2);
                            for (i, path) in paths.iter().enumerate() {
                                let len = DragQueryFileW(medium.memory, i as u32, ptr::null_mut(), 0);
                                let mut name = vec![0; len as usize + 1];
                                DragQueryFileW(medium.memory, i as u32, name.as_mut_ptr(), len + 1);
                                assert_eq!(PathBuf::from(OsString::from_wide(&name[..len as usize])), *path);
                            }
                        } else {
                            let p = GlobalLock(medium.memory);
                            assert!(!p.is_null());
                            assert_eq!(ptr::read_unaligned(p.cast::<u32>()), effect);
                            GlobalUnlock(medium.memory);
                        }
                        ReleaseStgMedium(&mut medium);
                    }
                }
            }
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"untouched");
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(folder).unwrap();
        std::fs::remove_dir(nested).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn a_drag_outside_the_window_shows_a_card_naming_the_files() {
        let root = crate::windows_fs::shown(&std::fs::canonicalize(std::env::temp_dir()).unwrap()).join(format!("fc_dragimage_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("Raport kwartalny.pdf");
        let other = root.join("notes.txt");
        std::fs::write(&file, b"x").unwrap();
        std::fs::write(&other, b"y").unwrap();
        assert_eq!(drag_caption(std::slice::from_ref(&file)), ("Raport kwartalny.pdf".into(), None));
        assert_eq!(drag_caption(&[file.clone(), other.clone()]).1.as_deref(), Some("+ 1 more item"));
        assert_eq!(drag_caption(&[file.clone(), other.clone(), root.clone()]).1.as_deref(), Some("+ 2 more items"));
        let look = DragLook { background: [40, 40, 40], text: [240, 240, 240], weak: [160, 160, 160], accent: [80, 140, 255] };
        let card = drag_card::render(&[file.clone(), other.clone()], &look).unwrap();
        let (w, h) = (card.width, card.height);
        assert!(w > h && h >= 32, "unexpected card size {w}x{h}");
        let pixels = card.pixels();
        // Rounded corners are see-through; the middle of the card is solid, with no
        // pixel left half transparent by GDI's text.
        assert_eq!(pixels[0], 0);
        assert_eq!(pixels[(w * h - 1) as usize], 0);
        for y in h / 4..h * 3 / 4 {
            for x in w / 8..w * 7 / 8 {
                assert_eq!(pixels[(y * w + x) as usize] >> 24, 0xff, "pixel {x},{y}");
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `report.` means the neighbouring `report` to the Shell: cutting one must not move the other.
    #[test]
    fn a_name_the_shell_cannot_address_is_refused_not_swapped() {
        let root = std::env::temp_dir().join(format!("fc_dot_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _ole = Ole::new().unwrap();
        std::fs::write(root.join("report"), b"neighbour").unwrap();
        let dotted = crate::windows_fs::exact(&root.join("report.")).unwrap();
        std::fs::write(&dotted, b"listed").unwrap();
        assert!(data(&[crate::windows_fs::shown(&dotted)]).is_err(), "the selection would have been the neighbour");
        std::fs::remove_file(dotted).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The clipboard's files as a separate program reads them. Through a file, because a test
    /// run may have no console and then Windows PowerShell cannot set its output encoding.
    fn listed_by_another_program() -> Vec<PathBuf> {
        let report = std::env::temp_dir().join(format!("fc_clipboard_seen_{}.txt", std::process::id()));
        let script = format!("Add-Type -AssemblyName System.Windows.Forms; [string[]]$names = [System.Windows.Forms.Clipboard]::GetFileDropList() | ForEach-Object {{ $_ }}; [IO.File]::WriteAllLines('{}', $names, [Text.Encoding]::UTF8)", report.display());
        let output = std::process::Command::new("powershell.exe").args(["-NoProfile", "-STA", "-Command", &script]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let text = std::fs::read_to_string(&report).unwrap();
        std::fs::remove_file(report).unwrap();
        text.trim_start_matches('\u{feff}').lines().map(PathBuf::from).collect()
    }

    /// Each round starts from a clipboard another program owns, as in real use. Leaves it empty.
    #[test]
    #[ignore = "Replaces the Windows clipboard; run explicitly with --ignored --test-threads=1"]
    fn a_finished_cut_leaves_nothing_to_paste_again() {
        let root = crate::windows_fs::shown(&std::fs::canonicalize(std::env::temp_dir()).unwrap()).join(format!("fc_cut_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("cut.txt");
        std::fs::write(&file, b"x").unwrap();
        for round in 0..25 {
            let foreign = std::process::Command::new("powershell.exe").args(["-NoProfile", "-STA", "-Command", &format!("Set-Clipboard -Value 'round {round}'")]).status().unwrap();
            assert!(foreign.success());
            write(std::slice::from_ref(&file), true).unwrap();
            assert_eq!(read().unwrap(), Some((vec![file.clone()], true)), "round {round}");
            assert_eq!(listed_by_another_program(), vec![file.clone()], "round {round}: another program must see the cut files");
            forget_cut();
            assert_eq!(read().unwrap(), None, "round {round}: a second paste would move whatever is at this path now");
        }
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    #[ignore = "Uses the Windows clipboard; run explicitly with --ignored --test-threads=1"]
    fn shell_clipboard_interoperates_with_windows() {
        let root = crate::windows_fs::shown(&std::fs::canonicalize(std::env::temp_dir()).unwrap()).join(format!("fc_shell_{}", std::process::id()));
        let folder = root.join("Folder Łódź");
        let nested = root.join("other");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        let file = nested.join("Zażółć 日本語.txt");
        std::fs::write(&file, b"unchanged").unwrap();
        let paths = vec![folder.clone(), file.clone()];
        for cut in [false, true] {
            write(&paths, cut).unwrap();
            assert_eq!(read().unwrap(), Some((paths.clone(), cut)));
            assert_eq!(listed_by_another_program(), paths);
            assert!(folder.is_dir());
            assert_eq!(std::fs::read(&file).unwrap(), b"unchanged");
        }
        // Read files published by another application, including a folder.
        let list = paths.iter().map(|p| format!("[void]$p.Add('{}');", p.display().to_string().replace('\'', "''"))).collect::<String>();
        let script = format!("Add-Type -AssemblyName System.Windows.Forms; $p = New-Object System.Collections.Specialized.StringCollection; {list} [System.Windows.Forms.Clipboard]::SetFileDropList($p)");
        assert!(std::process::Command::new("powershell.exe").args(["-NoProfile", "-STA", "-Command", &script]).status().unwrap().success());
        assert_eq!(read().unwrap(), Some((paths.clone(), false)));
        // Plain text must replace the file clipboard, never reuse a stale cut.
        assert!(std::process::Command::new("powershell.exe").args(["-NoProfile", "-STA", "-Command", "Set-Clipboard -Value 'text only'"]).status().unwrap().success());
        assert_eq!(read().unwrap(), None);
        assert_eq!(text(), "text only");
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_dir(&folder).unwrap();
        std::fs::remove_dir(&nested).unwrap();
        std::fs::remove_dir(&root).unwrap();
    }
}
