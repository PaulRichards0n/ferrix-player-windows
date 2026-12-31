//! PNG loading for the in-app help screen.
//!
//! The app deliberately has no third-party crates, so the PNG decoder is
//! GDI+ (a standard Windows component) loaded at runtime. This keeps the
//! executable small and lets `help.png` be replaced without rebuilding.

use std::ffi::c_void;
use std::path::Path;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HMODULE, RECT};
use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HBITMAP, HDC, HGDIOBJ};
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
type CreateFromHdcFn = unsafe extern "system" fn(HDC, *mut *mut c_void) -> i32;
type DeleteGraphicsFn = unsafe extern "system" fn(*mut c_void) -> i32;
type SetInterpolationFn = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type DrawImageRectIFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, i32, i32, i32, i32) -> i32;

struct Api {
    _module: isize,
    _token: usize,
    create_bitmap: CreateBitmapFromFileFn,
    image_width: GetImageWidthFn,
    image_height: GetImageHeightFn,
    to_hbitmap: CreateHBitmapFn,
    dispose_image: DisposeImageFn,
    create_from_hdc: CreateFromHdcFn,
    delete_graphics: DeleteGraphicsFn,
    set_interpolation: SetInterpolationFn,
    draw_image_rect: DrawImageRectIFn,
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
    let create_from_hdc: CreateFromHdcFn = unsafe { symbol(module, b"GdipCreateFromHDC\0")? };
    let delete_graphics: DeleteGraphicsFn = unsafe { symbol(module, b"GdipDeleteGraphics\0")? };
    let set_interpolation: SetInterpolationFn =
        unsafe { symbol(module, b"GdipSetInterpolationMode\0")? };
    let draw_image_rect: DrawImageRectIFn = unsafe { symbol(module, b"GdipDrawImageRectI\0")? };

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
        create_from_hdc,
        delete_graphics,
        set_interpolation,
        draw_image_rect,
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

/// Reject absurd dimensions before GDI+ allocates a bitmap for a logo that
/// would fill memory (or overflow the i32 geometry used by the painter).
const MAX_IMAGE_DIMENSION: u32 = 16_384;

fn valid_dimensions(width: u32, height: u32) -> bool {
    width > 0 && height > 0 && width <= MAX_IMAGE_DIMENSION && height <= MAX_IMAGE_DIMENSION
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
    if !valid_dimensions(width, height) {
        unsafe {
            (api.dispose_image)(image);
        }
        return Err(format!(
            "{} has unusable dimensions ({width}x{height})",
            path.display()
        ));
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

/// A decoded image kept as a GDI+ object, so transparency survives when it is
/// drawn over a list row (an HBITMAP would paint a flat background instead).
/// The GDI+ image is released on drop.
pub struct Image {
    image: *mut c_void,
    pub width: i32,
    pub height: i32,
}

impl Drop for Image {
    fn drop(&mut self) {
        if !self.image.is_null() {
            if let Ok(api) = api() {
                unsafe {
                    (api.dispose_image)(self.image);
                }
            }
            self.image = std::ptr::null_mut();
        }
    }
}

/// Decode any GDI+ supported image (PNG, JPEG, GIF, BMP) from a file.
pub fn load_image(path: &Path) -> Result<Image, String> {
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
    if !valid_dimensions(width, height) {
        unsafe {
            (api.dispose_image)(image);
        }
        return Err(format!(
            "{} has unusable dimensions ({width}x{height})",
            path.display()
        ));
    }
    Ok(Image {
        image,
        width: width as i32,
        height: height as i32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, SelectObject,
    };

    #[test]
    fn decodes_and_draws_a_local_image() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join("app.ico");
        if !path.is_file() {
            return;
        }
        let image = load_image(&path).expect("the bundled icon should decode");
        assert!(image.width > 0 && image.height > 0);
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            assert!(!dc.is_null());
            let bitmap = CreateCompatibleBitmap(dc, 64, 64);
            assert!(!bitmap.is_null());
            let old = SelectObject(dc, bitmap);
            let rect = RECT {
                left: 0,
                top: 0,
                right: 64,
                bottom: 64,
            };
            assert!(image.draw(dc, rect), "GDI+ should draw the image");
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }
}

impl Image {
    /// Draw into `rect`, scaled to fit while keeping the aspect ratio and
    /// centred. Returns false when GDI+ refused, so the caller can fall back.
    pub fn draw(&self, dc: HDC, rect: RECT) -> bool {
        let Ok(api) = api() else {
            return false;
        };
        let box_w = (rect.right - rect.left).max(1);
        let box_h = (rect.bottom - rect.top).max(1);
        if self.width <= 0 || self.height <= 0 {
            return false;
        }
        // Fit, never upscale beyond the box, and centre.
        let scale = (box_w as f32 / self.width as f32)
            .min(box_h as f32 / self.height as f32)
            .min(4.0);
        let draw_w = ((self.width as f32 * scale).round() as i32).clamp(1, box_w);
        let draw_h = ((self.height as f32 * scale).round() as i32).clamp(1, box_h);
        let x = rect.left + (box_w - draw_w) / 2;
        let y = rect.top + (box_h - draw_h) / 2;
        unsafe {
            let mut graphics: *mut c_void = std::ptr::null_mut();
            if (api.create_from_hdc)(dc, &mut graphics) != 0 || graphics.is_null() {
                return false;
            }
            // 2 = HighQualityBicubic: logos are small and get scaled a lot.
            (api.set_interpolation)(graphics, 2);
            let status = (api.draw_image_rect)(graphics, self.image, x, y, draw_w, draw_h);
            (api.delete_graphics)(graphics);
            status == 0
        }
    }
}
