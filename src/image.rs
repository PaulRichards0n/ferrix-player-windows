//! PNG loading for the in-app help screen.
//!
//! The app deliberately has no third-party crates, so the PNG decoder is
//! GDI+ (a standard Windows component) loaded at runtime. This keeps the
//! executable small and lets `help.png` be replaced without rebuilding.

use std::ffi::c_void;
use std::path::Path;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HBITMAP, HGDIOBJ};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: *mut c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

type StartupFn =
    unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut c_void) -> i32;
type CreateBitmapFromFileFn = unsafe extern "system" fn(*const u16, *mut *mut c_void) -> i32;
type GetImageWidthFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type GetImageHeightFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type CreateHBitmapFn = unsafe extern "system" fn(*mut c_void, *mut HBITMAP, u32) -> i32;
type DisposeImageFn = unsafe extern "system" fn(*mut c_void) -> i32;

struct Api {
    _module: isize,
    _token: usize,
    create_bitmap: CreateBitmapFromFileFn,
    image_width: GetImageWidthFn,
    image_height: GetImageHeightFn,
    to_hbitmap: CreateHBitmapFn,
    dispose_image: DisposeImageFn,
}

// Loaded once for the process lifetime. GDI+ is shut down by the OS at exit.
static API: OnceLock<Result<Api, String>> = OnceLock::new();

fn api() -> Result<&'static Api, String> {
    match API.get_or_init(init_api) {
        Ok(api) => Ok(api),
        Err(error) => Err(error.clone()),
    }
}

fn init_api() -> Result<Api, String> {
    let name = wide("gdiplus.dll");
    let module = unsafe { LoadLibraryW(name.as_ptr()) };
    if module.is_null() {
        return Err("GDI+ (gdiplus.dll) is not available".to_string());
    }
    let startup: StartupFn = unsafe { symbol(module, b"GdiplusStartup\0")? };
    let create_bitmap: CreateBitmapFromFileFn =
        unsafe { symbol(module, b"GdipCreateBitmapFromFile\0")? };
    let image_width: GetImageWidthFn = unsafe { symbol(module, b"GdipGetImageWidth\0")? };
    let image_height: GetImageHeightFn = unsafe { symbol(module, b"GdipGetImageHeight\0")? };
    let to_hbitmap: CreateHBitmapFn =
        unsafe { symbol(module, b"GdipCreateHBITMAPFromBitmap\0")? };
    let dispose_image: DisposeImageFn = unsafe { symbol(module, b"GdipDisposeImage\0")? };

    let mut input: GdiplusStartupInput = unsafe { std::mem::zeroed() };
    input.gdiplus_version = 1;
    let mut token = 0usize;
    let status = unsafe { startup(&mut token, &input, std::ptr::null_mut()) };
    if status != 0 {
        return Err(format!("GDI+ startup failed (status {status})"));
    }
    Ok(Api {
        _module: module as isize,
        _token: token,
        create_bitmap,
        image_width,
        image_height,
        to_hbitmap,
        dispose_image,
    })
}

unsafe fn symbol<T>(module: HMODULE, name: &[u8]) -> Result<T, String> {
    let proc = GetProcAddress(module, name.as_ptr());
    match proc {
        Some(proc) => Ok(std::mem::transmute_copy(&proc)),
        None => Err(format!(
            "GDI+ entry point {} is missing",
            String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
        )),
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A decoded image ready for GDI drawing. The bitmap is freed on drop.
pub struct HelpImage {
    pub bitmap: HBITMAP,
    pub width: i32,
    pub height: i32,
}

impl Drop for HelpImage {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.bitmap as HGDIOBJ);
        }
    }
}

/// Decode a PNG (or any GDI+ supported image) into an HBITMAP.
pub fn load_png(path: &Path) -> Result<HelpImage, String> {
    let api = api()?;
    let wide_path = wide(&path.to_string_lossy());
    let mut image: *mut c_void = std::ptr::null_mut();
    let status = unsafe { (api.create_bitmap)(wide_path.as_ptr(), &mut image) };
    if status != 0 || image.is_null() {
        return Err(format!(
            "GDI+ could not open {} (error {status})",
            path.display()
        ));
    }
    let mut width = 0u32;
    let mut height = 0u32;
    unsafe {
        (api.image_width)(image, &mut width);
        (api.image_height)(image, &mut height);
    }
    if width == 0 || height == 0 {
        unsafe {
            (api.dispose_image)(image);
        }
        return Err(format!("{} has no pixels", path.display()));
    }
    let mut bitmap: HBITMAP = std::ptr::null_mut();
    // Composite any transparency onto the app's dark background.
    let status = unsafe { (api.to_hbitmap)(image, &mut bitmap, 0xFF0E1117) };
    unsafe {
        (api.dispose_image)(image);
    }
    if status != 0 || bitmap.is_null() {
        return Err(format!(
            "GDI+ could not create a bitmap for {} (error {status})",
            path.display()
        ));
    }
    Ok(HelpImage {
        bitmap,
        width: width as i32,
        height: height as i32,
    })
}
