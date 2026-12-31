#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::ffi::c_void;
use std::path::PathBuf;

use ferrix_player_windows::app::{App, Startup, WM_TASK};
use ferrix_player_windows::ui;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{GetStockObject, UpdateWindow, BLACK_BRUSH, HBRUSH, HDC};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(std::ptr::null()) }
}

fn app_ptr(hwnd: HWND) -> *mut App {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App }
}

fn with_app<F: FnOnce(&mut App)>(hwnd: HWND, f: F) -> bool {
    let ptr = app_ptr(hwnd);
    if ptr.is_null() {
        return false;
    }
    unsafe {
        f(&mut *ptr);
    }
    true
}

fn loword(value: isize) -> u32 {
    (value & 0xffff) as u32
}

fn mouse_x(l: LPARAM) -> i32 {
    (l & 0xffff) as i16 as i32
}

fn mouse_y(l: LPARAM) -> i32 {
    ((l >> 16) & 0xffff) as i16 as i32
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
    
            let create = &*(l as *const CREATESTRUCTW);
            let startup = &*(create.lpCreateParams as *const Startup);
            let app = Box::new(App::new(hwnd, startup));

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(app) as isize);
            SetTimer(hwnd, 1, 200, None);
            0
        }
        WM_PAINT => {
            with_app(hwnd, |app| app.paint());
            0
        }
        WM_SIZE => {
            with_app(hwnd, |app| app.on_size());
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = (mouse_x(l), mouse_y(l));
            with_app(hwnd, |app| app.on_mouse_move(x, y));
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = (mouse_x(l), mouse_y(l));
            with_app(hwnd, |app| app.on_click(x, y));
            0
        }
        WM_LBUTTONUP => {
            with_app(hwnd, |app| app.on_mouse_up());
            0
        }
        WM_CAPTURECHANGED => {
            with_app(hwnd, |app| app.on_capture_changed());
            0
        }
        WM_MOUSEWHEEL => {
            let delta = (((w >> 16) & 0xffff) as i16) as i32;
            with_app(hwnd, |app| app.on_wheel(delta));
            0
        }
        WM_KEYDOWN => {
            with_app(hwnd, |app| app.on_key(w as u32));
            0
        }
        WM_CHAR => {
            with_app(hwnd, |app| app.on_char(w as u32));
            0
        }
        WM_TIMER => {
            with_app(hwnd, |app| app.on_tick());
            0
        }
        WM_TASK => {
            with_app(hwnd, |app| app.on_tasks());
            0
        }
        WM_SETCURSOR => {
            if loword(l) == HTCLIENT as u32 {
                let mut hand = false;
                with_app(hwnd, |app| hand = app.on_set_cursor());
                if hand {
                    return 1;
                }
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_PRINTCLIENT => {
            let dc = w as HDC;
            with_app(hwnd, |app| app.paint_into(dc));
            0
        }
        WM_ERASEBKGND => 1,
        WM_GETMINMAXINFO => {
            let info = &mut *(l as *mut MINMAXINFO);
            let scale = {
                let ptr = app_ptr(hwnd);
                if ptr.is_null() {
                    1.0
                } else {
                    (*ptr).window_scale()
                }
            };
            info.ptMinTrackSize.x = (980.0 * scale) as i32;
            info.ptMinTrackSize.y = (640.0 * scale) as i32;
            0
        }
        WM_DPICHANGED => {
            with_app(hwnd, |app| app.on_dpi_changed());
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            let ptr = app_ptr(hwnd);
            if !ptr.is_null() {
                unsafe {
                    let mut app = Box::from_raw(ptr);
                    app.shutdown();
                    drop(app);
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

unsafe extern "system" fn video_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, w, l)
}

fn register_class(
    name: &str,
    proc_: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    background: HBRUSH,
) {
    let class = ui::wide(name);
    let wc = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(proc_),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance(),
        hIcon: std::ptr::null_mut(),
        hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) },
        hbrBackground: background,
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
    };
    unsafe {
        RegisterClassW(&wc);
    }
}

struct Args {
    data_dir: Option<PathBuf>,
    playlist: Option<PathBuf>,
    epg: Option<String>,
    vlc: Option<String>,
}

fn parse_args() -> Args {
    let mut args = Args {
        data_dir: None,
        playlist: None,
        epg: None,
        vlc: None,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--data-dir" => args.data_dir = iter.next().map(PathBuf::from),
            "--playlist" => args.playlist = iter.next().map(PathBuf::from),
            "--epg" => args.epg = iter.next(),
            "--vlc" => args.vlc = iter.next(),
            _ => {}
        }
    }
    args
}

fn default_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("FERRIX_DATA") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    // Legacy override kept so an existing installation keeps working.
    if let Ok(dir) = std::env::var("MOONDOGGIE_DATA") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let new_dir = PathBuf::from(&appdata).join("FerrixPlayer");
        let legacy_dir = PathBuf::from(&appdata).join("MoondoggieTV");
        // Reuse an existing old profile instead of starting with empty settings.
        if !new_dir.exists() && legacy_dir.exists() {
            return legacy_dir;
        }
        return new_dir;
    }
    fallback_data_dir()
}

fn writable_dir(dir: &std::path::Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".ferrix-write-test");
    match std::fs::write(&probe, b"ok") {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn fallback_data_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("data")))
        .unwrap_or_else(|| PathBuf::from("data"))
}

fn main() {
    let args = parse_args();
    let explicit_data_dir = args.data_dir.is_some();
    let mut data_dir = args.data_dir.clone().unwrap_or_else(default_data_dir);
    let mut used_fallback = false;
    // A read-only/locked APPDATA (portable exe, restricted profile, policy) must
    // not silently lose the settings and the Xtream logins export.
    if !writable_dir(&data_dir) && !explicit_data_dir {
        let fallback = fallback_data_dir();
        if writable_dir(&fallback) {
            data_dir = fallback;
            used_fallback = true;
        }
    }
    let _ = std::fs::create_dir_all(&data_dir);
    let _ = std::fs::create_dir_all(data_dir.join("cache"));
    ui::log_init(&data_dir.join("ferrix.log"));
    ui::log("==== Ferrix Player for Windows starting ====");
    ui::log(&format!("Data directory: {}", data_dir.display()));
    if used_fallback {
        ui::log("APPDATA/FERRIX_DATA is not writable; using the folder next to the exe.");
    }
    std::panic::set_hook(Box::new(|info| {
        ui::log(&format!("PANIC: {info}"));
        eprintln!("PANIC: {info}");
    }));

    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }


    let background = unsafe { GetStockObject(BLACK_BRUSH) as HBRUSH };
    register_class("FerrixMain", main_proc, background);
    register_class("FerrixVideo", video_proc, background);


    let startup = Startup {
        data_dir: data_dir.clone(),
        playlist: args.playlist.clone(),
        epg: args.epg.clone(),
        vlc: args.vlc.clone(),
    };

    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let width = ((screen_w as f32) * 0.88).min(1500.0).max(1024.0) as i32;
    let height = ((screen_h as f32) * 0.86).min(940.0).max(680.0) as i32;
    let x = (screen_w - width) / 2;
    let y = (screen_h - height) / 2;

    let class = ui::wide("FerrixMain");
    let title = ui::wide("Ferrix Player");

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x.max(0),
            y.max(0),
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance(),
            &startup as *const Startup as *const c_void,
        )
    };

    if hwnd.is_null() {
        ui::log("CreateWindowExW failed");
        return;
    }
    ui::set_dark_title_bar(hwnd);
    ui::set_window_icon(hwnd);
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
    }


    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    ui::log("==== Ferrix Player exiting ====");
}









