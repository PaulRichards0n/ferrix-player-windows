//! Win32/GDI UI helpers: dark theme drawing, text/fonts, native file and text
//! dialogs, local-time formatting and a tiny log file.

use std::ffi::c_void;
use std::fs::{OpenOptions, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
    BROWSEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub const BG: COLORREF = rgb(14, 17, 23);
pub const PANEL: COLORREF = rgb(22, 27, 36);
pub const PANEL_ALT: COLORREF = rgb(34, 42, 54);
pub const TEXT: COLORREF = rgb(236, 239, 244);
pub const TEXT_DIM: COLORREF = rgb(147, 161, 177);
pub const TEXT_GUIDE: COLORREF = rgb(127, 178, 217);
pub const ACCENT: COLORREF = rgb(255, 179, 0);
pub const ACCENT_DARK: COLORREF = rgb(90, 63, 0);
pub const FOCUS_FILL: COLORREF = rgb(42, 52, 66);
pub const ERROR: COLORREF = rgb(255, 122, 122);
pub const NOW_BG: COLORREF = rgb(27, 42, 58);
pub const BLACK: COLORREF = rgb(0, 0, 0);

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ask DWM for the dark window frame on Windows 10 1809+ (silently ignored elsewhere).
pub fn set_dark_title_bar(hwnd: HWND) {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    let value: i32 = 1;
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &value as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// Load the bundled app.ico next to the exe (or from the source tree in dev builds).
pub fn set_window_icon(hwnd: HWND) {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("app.ico"));
        }
    }
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join("app.ico"),
    );
    for path in candidates {
        if !path.is_file() {
            continue;
        }
        let name = wide(&path.to_string_lossy());
        let icon = unsafe {
            LoadImageW(
                std::ptr::null_mut(),
                name.as_ptr(),
                IMAGE_ICON,
                0,
                0,
                LR_LOADFROMFILE | LR_DEFAULTSIZE,
            )
        };
        if !icon.is_null() {
            unsafe {
                SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, icon as isize as LPARAM);
                SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, icon as isize as LPARAM);
            }
            break;
        }
    }
}

pub fn scale_for(hwnd: HWND) -> f32 {
    if hwnd.is_null() {
        return 1.0;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

pub fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

pub fn contains(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub struct Fonts {
    pub body: HFONT,
    pub small: HFONT,
    pub tiny: HFONT,
    pub bold: HFONT,
    pub list: HFONT,
    pub title: HFONT,
    pub preview: HFONT,
}

fn make_font(px: i32, weight: i32) -> HFONT {
    let face = wide("Segoe UI");
    unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face.as_ptr(),
        )
    }
}

impl Fonts {
    pub fn create(dpi_scale: f32) -> Fonts {
        let s = |v: f32| (v * dpi_scale).round() as i32;
        Fonts {
            body: make_font(s(15.0), 400),
            small: make_font(s(12.0), 400),
            tiny: make_font(s(11.0), 400),
            bold: make_font(s(16.0), 700),
            list: make_font(s(17.0), 400),
            title: make_font(s(24.0), 700),
            preview: make_font(s(19.0), 700),
        }
    }

    pub fn destroy(&self) {
        unsafe {
            for font in [
                self.body,
                self.small,
                self.tiny,
                self.bold,
                self.list,
                self.title,
                self.preview,
            ] {
                if !font.is_null() {
                    DeleteObject(font);
                }
            }
        }
    }
}

pub fn fill_rect(dc: HDC, r: RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(dc, &r, brush);
        DeleteObject(brush);
    }
}

pub fn fill_round(dc: HDC, r: RECT, color: COLORREF, radius: i32) {
    fill_round_border(dc, r, color, color, radius, 1);
}

pub fn fill_round_border(
    dc: HDC,
    r: RECT,
    fill: COLORREF,
    border: COLORREF,
    radius: i32,
    border_width: i32,
) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, border_width, border);
        let old_brush = SelectObject(dc, brush);
        let old_pen = SelectObject(dc, pen);
        RoundRect(dc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        DeleteObject(brush);
        DeleteObject(pen);
    }
}

pub fn frame_rect(dc: HDC, r: RECT, color: COLORREF, width: i32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, width, color);
        let old_pen = SelectObject(dc, pen);
        let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        Rectangle(dc, r.left, r.top, r.right, r.bottom);
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        DeleteObject(pen);
    }
}

/// Scale an HBITMAP into `dest` with smooth (HALFTONE) filtering.
pub fn draw_bitmap(dc: HDC, bitmap: HBITMAP, src_w: i32, src_h: i32, dest: RECT) {
    if src_w <= 0 || src_h <= 0 {
        return;
    }
    unsafe {
        let src = CreateCompatibleDC(dc);
        let old = SelectObject(src, bitmap as HGDIOBJ);
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, std::ptr::null_mut());
        StretchBlt(
            dc,
            dest.left,
            dest.top,
            (dest.right - dest.left).max(1),
            (dest.bottom - dest.top).max(1),
            src,
            0,
            0,
            src_w,
            src_h,
            SRCCOPY,
        );
        SelectObject(src, old);
        DeleteDC(src);
    }
}

pub fn line(dc: HDC, x1: i32, y1: i32, x2: i32, y2: i32, color: COLORREF) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, color);
        let old = SelectObject(dc, pen);
        MoveToEx(dc, x1, y1, std::ptr::null_mut());
        LineTo(dc, x2, y2);
        SelectObject(dc, old);
        DeleteObject(pen);
    }
}

pub fn draw_text(
    dc: HDC,
    text: &str,
    r: RECT,
    font: HFONT,
    color: COLORREF,
    flags: u32,
) -> i32 {
    let w = wide(text);
    unsafe {
        let old = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        let mut r = r;
        let value = DrawTextW(dc, w.as_ptr(), -1, &mut r, flags);
        SelectObject(dc, old);
        value
    }
}

pub fn text_width(dc: HDC, text: &str, font: HFONT) -> i32 {
    let w = wide(text);
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe {
        let old = SelectObject(dc, font);
        GetTextExtentPoint32W(dc, w.as_ptr(), (w.len() - 1) as i32, &mut size);
        SelectObject(dc, old);
    }
    size.cx
}

// ---------------------------------------------------------------- logging

static LOG: Mutex<Option<File>> = Mutex::new(None);
const LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

pub fn log_init(path: &Path) {
    // Keep the log bounded: rename the old file once it grows past 2 MiB.
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > LOG_MAX_BYTES {
            let old = path.with_extension("log.old");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(path, &old);
        }
    }
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(path) {
        if let Ok(mut guard) = LOG.lock() {
            *guard = Some(file);
        }
    }
}

pub fn log(message: &str) {
    if let Ok(mut guard) = LOG.lock() {
        if let Some(file) = guard.as_mut() {
            let _ = writeln!(file, "[{}] {}", local_hms(crate::core::now_ms()), message);
            let _ = file.flush();
        }
    }
}

// ------------------------------------------------------------------- time

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

fn utc_system_time(ms: i64) -> SYSTEMTIME {
    let days = ms.div_euclid(86_400_000);
    let day_ms = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let total_secs = day_ms / 1000;
    SYSTEMTIME {
        wYear: year as u16,
        wMonth: month as u16,
        // 1970-01-01 was a Thursday, and wDayOfWeek counts Sunday as 0.
        wDayOfWeek: (days + 4).rem_euclid(7) as u16,
        wDay: day as u16,
        wHour: (total_secs / 3600) as u16,
        wMinute: ((total_secs % 3600) / 60) as u16,
        wSecond: (total_secs % 60) as u16,
        wMilliseconds: (day_ms % 1000) as u16,
    }
}

pub fn local_system_time(ms: i64) -> SYSTEMTIME {
    let utc = utc_system_time(ms);
    let mut local = utc;
    unsafe {
        let ok = SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local);
        if ok == 0 {
            return utc;
        }
    }
    local
}

pub fn local_clock(ms: i64) -> String {
    let t = local_system_time(ms);
    format!("{:02}:{:02}", t.wHour, t.wMinute)
}

pub fn local_hms(ms: i64) -> String {
    let t = local_system_time(ms);
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

pub fn local_day_clock(ms: i64) -> String {
    let t = local_system_time(ms);
    let days = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let day = days.get(t.wDayOfWeek as usize).copied().unwrap_or("");
    format!("{day} {:02}:{:02}", t.wHour, t.wMinute)
}

pub fn local_range(start: i64, stop: i64) -> String {
    format!("{} - {}", local_clock(start), local_clock(stop))
}

// ---------------------------------------------------------------- dialogs

fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(std::ptr::null()) }
}

pub fn message_box(owner: HWND, title: &str, text: &str, flags: u32) -> i32 {
    let t = wide(title);
    let m = wide(text);
    unsafe { MessageBoxW(owner, m.as_ptr(), t.as_ptr(), flags) }
}

pub fn confirm(owner: HWND, title: &str, text: &str) -> bool {
    // Default to No so a stray Enter cannot confirm a destructive action.
    message_box(owner, title, text, MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) == IDYES
}

pub fn open_file(
    owner: HWND,
    title: &str,
    filter: &str,
    default_ext: &str,
) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32_768];
    let filter_w: Vec<u16> = filter
        .encode_utf16()
        .chain(std::iter::once(0))
        .chain(std::iter::once(0))
        .collect();
    let title_w = wide(title);
    let ext_w = wide(default_ext);
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.hInstance = hinstance();
    ofn.lpstrFilter = filter_w.as_ptr();
    ofn.lpstrFile = buffer.as_mut_ptr();
    ofn.nMaxFile = buffer.len() as u32;
    ofn.lpstrTitle = title_w.as_ptr();
    ofn.lpstrDefExt = if default_ext.is_empty() {
        std::ptr::null()
    } else {
        ext_w.as_ptr()
    };
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..len])))
}

/// Native "browse for folder" picker. Returns `None` when the user cancels.
pub fn pick_folder(owner: HWND, title: &str) -> Option<PathBuf> {
    let com = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    let com_ok = com >= 0;
    let title_w = wide(title);
    let mut display_name = vec![0u16; 512];
    let mut path = vec![0u16; 32_768];
    let browse = BROWSEINFOW {
        hwndOwner: owner,
        pidlRoot: std::ptr::null_mut(),
        pszDisplayName: display_name.as_mut_ptr(),
        lpszTitle: title_w.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    let pidl = unsafe { SHBrowseForFolderW(&browse) };
    let result = if pidl.is_null() {
        None
    } else {
        let ok = unsafe { SHGetPathFromIDListW(pidl, path.as_mut_ptr()) };
        unsafe { CoTaskMemFree(pidl as *const c_void) };
        if ok == 0 {
            None
        } else {
            let len = path.iter().position(|c| *c == 0).unwrap_or(path.len());
            let chosen = PathBuf::from(String::from_utf16_lossy(&path[..len]));
            if chosen.as_os_str().is_empty() {
                None
            } else {
                Some(chosen)
            }
        }
    };
    if com_ok {
        unsafe { CoUninitialize() };
    }
    result
}

struct TextDialog {
    fields: Vec<Field>,
    edits: Vec<HWND>,
    values: Vec<String>,
    ok: bool,
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let create = &*(l as *const CREATESTRUCTW);
            let state = &mut *(create.lpCreateParams as *mut TextDialog);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as *mut TextDialog as isize);
            let mut client: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut client);
            let scale = scale_for(hwnd).max(0.8);
            let pad = (16.0 * scale) as i32;
            let width = client.right - client.left;
            let edit_w = width - pad * 2;
            let mut y = pad;
            for field in state.fields.iter() {
                let label = wide(&field.label);
                CreateWindowExW(
                    0,
                    wide("STATIC").as_ptr(),
                    label.as_ptr(),
                    WS_CHILD | WS_VISIBLE,
                    pad,
                    y,
                    edit_w,
                    (18.0 * scale) as i32,
                    hwnd,
                    std::ptr::null_mut(),
                    hinstance(),
                    std::ptr::null_mut(),
                );
                let value = wide(&field.value);
                let mut style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32;
                if field.password {
                    style |= ES_PASSWORD as u32;
                }
                let edit = CreateWindowExW(
                    WS_EX_CLIENTEDGE,
                    wide("EDIT").as_ptr(),
                    value.as_ptr(),
                    style,
                    pad,
                    y + (20.0 * scale) as i32,
                    edit_w,
                    (26.0 * scale) as i32,
                    hwnd,
                    (100 + state.edits.len()) as HMENU,
                    hinstance(),
                    std::ptr::null_mut(),
                );
                if state.edits.is_empty() {
                    SetFocus(edit);
                }
                state.edits.push(edit);
                y += (58.0 * scale) as i32;
            }
            let button_w = (92.0 * scale) as i32;
            let button_h = (30.0 * scale) as i32;
            let button_y = y + (6.0 * scale) as i32;
            CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide("OK").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                width - pad - button_w * 2 - (10.0 * scale) as i32,
                button_y,
                button_w,
                button_h,
                hwnd,
                1 as HMENU,
                hinstance(),
                std::ptr::null_mut(),
            );
            CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide("Cancel").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                width - pad - button_w,
                button_y,
                button_w,
                button_h,
                hwnd,
                2 as HMENU,
                hinstance(),
                std::ptr::null_mut(),
            );
            0
        }
        WM_COMMAND => {
            let id = (w & 0xffff) as i32;
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TextDialog;
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if id == 1 {
                    let mut values = Vec::new();
                    for edit in &state.edits {
                        let len = GetWindowTextLengthW(*edit).max(0) as usize;
                        let mut buf = vec![0u16; len + 1];
                        GetWindowTextW(*edit, buf.as_mut_ptr(), buf.len() as i32);
                        values.push(String::from_utf16_lossy(&buf[..len]));
                    }
                    state.values = values;
                    state.ok = true;
                    DestroyWindow(hwnd);
                } else if id == 2 {
                    DestroyWindow(hwnd);
                }
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

#[derive(Clone)]
pub struct Field {
    pub label: String,
    pub value: String,
    pub password: bool,
}

impl Field {
    pub fn new(label: &str, value: &str) -> Field {
        Field {
            label: label.to_string(),
            value: value.to_string(),
            password: false,
        }
    }

    pub fn password(label: &str, value: &str) -> Field {
        Field {
            label: label.to_string(),
            value: value.to_string(),
            password: true,
        }
    }
}

pub fn text_inputs(owner: HWND, title: &str, fields: &[Field]) -> Option<Vec<String>> {
    static CLASS_ONCE: Mutex<bool> = Mutex::new(false);
    let class_name = wide("FerrixTextDialog");
    let should_register = CLASS_ONCE.lock().map(|g| !*g).unwrap_or(false);
    if should_register {
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(dialog_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance(),
            hIcon: std::ptr::null_mut(),
            hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) },
            hbrBackground: 16_isize as HBRUSH,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        unsafe {
            RegisterClassW(&wc);
        }
        if let Ok(mut guard) = CLASS_ONCE.lock() {
            *guard = true;
        }
    }

    let scale = scale_for(owner).max(0.8);
    let width = (560.0 * scale) as i32;
    let client_height = (16.0 * scale) as i32
        + fields.len() as i32 * (58.0 * scale) as i32
        + (52.0 * scale) as i32;
    let height = client_height + (32.0 * scale) as i32;
    let mut parent_rect: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        GetWindowRect(owner, &mut parent_rect);
    }
    let x = (parent_rect.left + (parent_rect.right - parent_rect.left - width) / 2).max(0);
    let y = (parent_rect.top + (parent_rect.bottom - parent_rect.top - height) / 3).max(0);

    let mut state = Box::new(TextDialog {
        fields: fields.to_vec(),
        edits: Vec::new(),
        values: Vec::new(),
        ok: false,
    });

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class_name.as_ptr(),
            wide(title).as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            x,
            y,
            width,
            height,
            owner,
            std::ptr::null_mut(),
            hinstance(),
            &mut *state as *mut TextDialog as *const c_void,
        )
    };
    if hwnd.is_null() {
        return None;
    }

    unsafe {
        EnableWindow(owner, FALSE);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        if let Some(edit) = state.edits.first() {
            SetFocus(*edit);
        }
    }

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    let mut quit_code: Option<usize> = None;
    loop {
        let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if r == 0 {
            // Do not swallow WM_QUIT: the main loop would never see it.
            quit_code = Some(msg.wParam);
            break;
        }
        if r < 0 {
            break;
        }
        if unsafe { IsDialogMessageW(hwnd, &msg) } == 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if unsafe { IsWindow(hwnd) } == 0 {
            break;
        }
    }

    unsafe {
        EnableWindow(owner, TRUE);
        SetForegroundWindow(owner);
        if let Some(code) = quit_code {
            PostQuitMessage(code as i32);
        }
    }
    if state.ok {
        Some(state.values.clone())
    } else {
        None
    }
}
