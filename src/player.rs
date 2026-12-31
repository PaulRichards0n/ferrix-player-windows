//! In-process libVLC binding used for the preview card and the built-in player.
//!
//! VLC's C API is loaded dynamically from the user's VLC installation, so the
//! app itself has no VLC headers/libs at build time and gives a clear error when
//! VLC is missing. Only the small function subset needed by the UI is resolved.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{FreeLibrary, GetLastError, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH,
};

pub const STATE_NOTHING: c_int = 0;
pub const STATE_OPENING: c_int = 1;
pub const STATE_BUFFERING: c_int = 2;
pub const STATE_PLAYING: c_int = 3;
pub const STATE_PAUSED: c_int = 4;
pub const STATE_STOPPED: c_int = 5;
pub const STATE_ENDED: c_int = 6;
pub const STATE_ERROR: c_int = 7;

#[derive(Clone, Copy)]
struct Api {
    new: unsafe extern "C" fn(c_int, *const *const c_char) -> *mut c_void,
    release: unsafe extern "C" fn(*mut c_void),
    get_version: unsafe extern "C" fn() -> *const c_char,
    errmsg: unsafe extern "C" fn() -> *const c_char,
    media_new_location: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    media_release: unsafe extern "C" fn(*mut c_void),
    media_player_new_from_media: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    media_player_release: unsafe extern "C" fn(*mut c_void),
    media_player_set_hwnd: unsafe extern "C" fn(*mut c_void, *mut c_void),
    media_player_play: unsafe extern "C" fn(*mut c_void) -> c_int,
    media_player_stop: unsafe extern "C" fn(*mut c_void),
    media_player_pause: unsafe extern "C" fn(*mut c_void),
    media_player_get_state: unsafe extern "C" fn(*mut c_void) -> c_int,
    media_player_is_playing: unsafe extern "C" fn(*mut c_void) -> c_int,
    audio_set_volume: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    audio_set_mute: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
}

/// State shared by the libVLC instance and every player created from it.
///
/// Players hold an `Arc` of this, so dropping the `Vlc` handle (for example
/// while a player is still being stopped on the retire worker) can never
/// release the libVLC instance or unload the DLL underneath a live player.
struct Instance {
    module: HMODULE,
    api: Api,
    instance: *mut c_void,
}

// SAFETY: libVLC's instance and player API is thread-safe; the raw pointers
// are only passed back to libVLC, and each MediaPlayer is still touched by one
// thread at a time.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

impl Drop for Instance {
    fn drop(&mut self) {
        if !self.instance.is_null() {
            unsafe { (self.api.release)(self.instance) };
            self.instance = std::ptr::null_mut();
        }
        if !self.module.is_null() {
            unsafe { FreeLibrary(self.module) };
            self.module = std::ptr::null_mut();
        }
    }
}

pub struct Vlc {
    inner: Arc<Instance>,
    version: String,
    pub dll_path: PathBuf,
}

pub struct MediaPlayer {
    api: Api,
    mp: *mut c_void,
    stopped: bool,
    /// Set once the player has been released and libVLC gave the render
    /// window back.
    released: Arc<AtomicBool>,
    /// Keeps the libVLC instance (and its DLL) loaded until this player is
    /// released.
    _instance: Arc<Instance>,
}

// SAFETY: a media player is only ever touched by one thread at a time. When it
// is handed to the retire worker the UI thread never touches it again, and
// libVLC's player calls are safe to make from any thread.
unsafe impl Send for MediaPlayer {}

impl std::fmt::Debug for Vlc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Vlc({}, {:?})", self.version, self.dll_path)
    }
}

impl std::fmt::Debug for MediaPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MediaPlayer({:p})", self.mp)
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn any_to_string(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

unsafe fn resolve<T: Copy>(module: HMODULE, name: &[u8]) -> Result<T, String> {
    let proc = GetProcAddress(module, name.as_ptr());
    let Some(proc) = proc else {
        return Err(format!(
            "This VLC build is missing {}",
            String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
        ));
    };
    Ok(std::mem::transmute_copy::<_, T>(&proc))
}

impl Vlc {
    /// Load libvlc from an explicit path, the usual VLC install locations or PATH.
    pub fn load(configured: &str, data_dir: &Path) -> Result<Vlc, String> {
        let dll = find_libvlc(configured)
            .ok_or_else(|| "VLC was not found. Install VLC or point the app at vlc.exe in Sources.".to_string())?;

        // Prefer the real VLC profile (fast plugin cache). Fall back to our own
        // data directory when the profile is not writable.
        configure_vlc_data_dir(data_dir);

        let dll_w = wide(&dll.to_string_lossy());
        let module = unsafe {
            LoadLibraryExW(
                dll_w.as_ptr(),
                std::ptr::null_mut(),
                LOAD_WITH_ALTERED_SEARCH_PATH,
            )
        };
        if module.is_null() {
            let code = unsafe { GetLastError() };
            return Err(format!(
                "Could not load {} (Windows error {}){}",
                dll.display(),
                code,
                if code == 193 {
                    " - a 64-bit VLC installation is required"
                } else {
                    ""
                }
            ));
        }

        let api = unsafe {
            (|| -> Result<Api, String> {
                Ok(Api {
                new: resolve(module, b"libvlc_new\0")?,
                release: resolve(module, b"libvlc_release\0")?,
                get_version: resolve(module, b"libvlc_get_version\0")?,
                errmsg: resolve(module, b"libvlc_errmsg\0")?,
                media_new_location: resolve(module, b"libvlc_media_new_location\0")?,
                media_release: resolve(module, b"libvlc_media_release\0")?,
                media_player_new_from_media: resolve(module, b"libvlc_media_player_new_from_media\0")?,
                media_player_release: resolve(module, b"libvlc_media_player_release\0")?,
                media_player_set_hwnd: resolve(module, b"libvlc_media_player_set_hwnd\0")?,
                media_player_play: resolve(module, b"libvlc_media_player_play\0")?,
                media_player_stop: resolve(module, b"libvlc_media_player_stop\0")?,
                media_player_pause: resolve(module, b"libvlc_media_player_pause\0")?,
                media_player_get_state: resolve(module, b"libvlc_media_player_get_state\0")?,
                media_player_is_playing: resolve(module, b"libvlc_media_player_is_playing\0")?,
                audio_set_volume: resolve(module, b"libvlc_audio_set_volume\0")?,
                audio_set_mute: resolve(module, b"libvlc_audio_set_mute\0")?,
                })
            })()
        };

        let api = match api {
            Ok(api) => api,
            Err(e) => {
                unsafe { FreeLibrary(module) };
                return Err(e);
            }
        };

        let version = any_to_string(unsafe { (api.get_version)() });

        let arg_text = [
            // No interface at all: the Qt interface would open its own window
            // (and its privacy dialog) next to the app.
            "--intf=dummy",
            "--no-video-title-show",
            "--no-one-instance",
            "--quiet",
            "--no-snapshot-preview",
            "--no-osd",
            "--network-caching=1200",
        ];
        let args: Vec<CString> = arg_text
            .iter()
            .filter_map(|a| CString::new(*a).ok())
            .collect();
        let mut ptrs: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
        ptrs.shrink_to_fit();

        let instance = unsafe { (api.new)(ptrs.len() as c_int, ptrs.as_ptr()) };
        if instance.is_null() {
            let message = any_to_string(unsafe { (api.errmsg)() });
            unsafe { FreeLibrary(module) };
            return Err(if message.is_empty() {
                "VLC could not be initialised".to_string()
            } else {
                format!("VLC could not be initialised: {message}")
            });
        }

        Ok(Vlc {
            inner: Arc::new(Instance {
                module,
                api,
                instance,
            }),
            version,
            dll_path: dll,
        })
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// Create a player for `url` rendering into `hwnd`. `muted` is used for the
    /// browse preview; the full player starts unmuted at a sane volume.
    pub fn play(
        &self,
        url: &str,
        hwnd: *mut c_void,
        muted: bool,
        volume: c_int,
    ) -> Result<MediaPlayer, String> {
        let url_c = CString::new(url).map_err(|_| "The stream URL contains a NUL byte".to_string())?;
        unsafe {
            let api = self.inner.api;
            let media = (api.media_new_location)(self.inner.instance, url_c.as_ptr());
            if media.is_null() {
                return Err("VLC could not open this media".to_string());
            }
            let mp = (api.media_player_new_from_media)(media);
            (api.media_release)(media);
            if mp.is_null() {
                return Err("VLC could not create a player".to_string());
            }
            (api.media_player_set_hwnd)(mp, hwnd);
            (api.audio_set_mute)(mp, if muted { 1 } else { 0 });
            (api.audio_set_volume)(mp, if muted { 0 } else { volume });
            let result = (api.media_player_play)(mp);
            if result != 0 {
                let message = any_to_string((api.errmsg)());
                let message = message.replace(url, &crate::net::redact_url(url));
                (api.media_player_release)(mp);
                return Err(if message.is_empty() {
                    "VLC could not start this stream".to_string()
                } else {
                    format!("VLC could not start this stream: {message}")
                });
            }
            Ok(MediaPlayer {
                api,
                mp,
                stopped: false,
                released: Arc::new(AtomicBool::new(false)),
                _instance: self.inner.clone(),
            })
        }
    }

    pub fn error_message(&self) -> String {
        any_to_string(unsafe { (self.inner.api.errmsg)() })
    }
}

impl MediaPlayer {
    pub fn state(&self) -> c_int {
        unsafe { (self.api.media_player_get_state)(self.mp) }
    }

    pub fn is_playing(&self) -> bool {
        unsafe { (self.api.media_player_is_playing)(self.mp) != 0 }
    }

    pub fn set_pause_toggle(&self) {
        unsafe { (self.api.media_player_pause)(self.mp) };
    }

    pub fn set_volume(&self, volume: c_int) {
        unsafe {
            (self.api.audio_set_volume)(self.mp, volume.clamp(0, 150));
        }
    }

    pub fn set_mute(&self, muted: bool) {
        unsafe {
            (self.api.audio_set_mute)(self.mp, if muted { 1 } else { 0 });
        }
    }

    pub fn stop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            unsafe { (self.api.media_player_stop)(self.mp) };
        }
    }

    /// A flag that turns true once this player has been released.
    ///
    /// libVLC keeps a process-wide list of the render windows that are in
    /// use. A new video output that asks for a window which is still on that
    /// list is refused, and VLC then opens a window of its own instead. The
    /// caller needs to know when the window became free again.
    pub fn released_flag(&self) -> Arc<AtomicBool> {
        self.released.clone()
    }
}

impl Drop for MediaPlayer {
    fn drop(&mut self) {
        self.stop();
        if !self.mp.is_null() {
            unsafe { (self.api.media_player_release)(self.mp) };
            self.mp = std::ptr::null_mut();
        }
        self.released.store(true, Ordering::SeqCst);
    }
}

/// Players waiting to be released.
static RETIRE_QUEUE: Mutex<Vec<MediaPlayer>> = Mutex::new(Vec::new());
static RETIRE_SIGNAL: Condvar = Condvar::new();
static RETIRE_BUSY: AtomicUsize = AtomicUsize::new(0);
static RETIRE_WORKER: OnceLock<()> = OnceLock::new();

/// Release a player without blocking the caller.
///
/// `libvlc_media_player_stop` waits for the input and decoder threads to
/// finish, and that can take seconds for a stream that is stalling — long
/// enough for Windows to declare the app hung. So the player is handed to a
/// worker thread that stops and releases it, and the caller carries on.
///
/// The returned flag turns true when the player has actually been released,
/// which is when libVLC gives the render window back.
pub fn retire(player: MediaPlayer) -> Arc<AtomicBool> {
    let released = player.released_flag();
    RETIRE_WORKER.get_or_init(|| {
        std::thread::spawn(|| loop {
            let player = {
                let mut queue = RETIRE_QUEUE.lock().unwrap_or_else(|p| p.into_inner());
                while queue.is_empty() {
                    queue = RETIRE_SIGNAL
                        .wait(queue)
                        .unwrap_or_else(|p| p.into_inner());
                }
                // Count the player as busy *before* releasing the queue lock:
                // otherwise retire_drain could see an empty queue and no busy
                // worker in the gap between pop and increment, and tear down
                // the libVLC instance under the player.
                RETIRE_BUSY.fetch_add(1, Ordering::SeqCst);
                queue.pop().unwrap()
            };
            // The blocking part: stop and release, here and not on the UI thread.
            let started = Instant::now();
            drop(player);
            let elapsed = started.elapsed();
            if elapsed > Duration::from_millis(500) {
                crate::ui::log(&format!(
                    "Player released after {} ms (off the UI thread)",
                    elapsed.as_millis()
                ));
            }
            RETIRE_BUSY.fetch_sub(1, Ordering::SeqCst);
        });
    });
    RETIRE_QUEUE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(player);
    RETIRE_SIGNAL.notify_one();
    released
}

/// Wait for the queued players to be released. Used before the libVLC instance
/// itself goes away (and to destroy render windows). Returns true when no
/// player remains; false if the timeout expired first.
pub fn retire_drain(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        {
            let queue = RETIRE_QUEUE.lock().unwrap_or_else(|p| p.into_inner());
            if queue.is_empty() && RETIRE_BUSY.load(Ordering::SeqCst) == 0 {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn configure_vlc_data_dir(data_dir: &Path) {
    // Prefer the user profile so VLC reuses its existing plugin cache/config.
    // If that directory is not writable (locked-down or portable setups), keep
    // everything inside our own data directory instead.
    let mut redirect = true;
    if let Ok(appdata) = std::env::var("APPDATA") {
        let vlc_dir = Path::new(&appdata).join("vlc");
        if std::fs::create_dir_all(&vlc_dir).is_ok() {
            let probe = vlc_dir.join(".ferrix-write-test");
            if std::fs::write(&probe, b"x").is_ok() {
                let _ = std::fs::remove_file(&probe);
                redirect = false;
            }
        }
    }
    if redirect {
        let dir = data_dir.join("vlc-data");
        let _ = std::fs::create_dir_all(&dir);
        // libVLC takes its home from the environment when the instance is
        // created and offers no option to pass it, so the variables have to
        // change process-wide. Log it: anything started later in this process
        // (an external VLC window, the PowerShell unpacker) inherits them.
        crate::ui::log(&format!(
            "VLC profile is not writable; redirecting VLC data to {}",
            dir.display()
        ));
        std::env::set_var("APPDATA", &dir);
        std::env::set_var("LOCALAPPDATA", &dir);
    }
}

fn find_libvlc(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let path = PathBuf::from(configured);
        let candidate = if path.is_file() {
            if path.extension().map(|e| e.eq_ignore_ascii_case("dll")).unwrap_or(false) {
                path.clone()
            } else {
                path.parent().map(|p| p.join("libvlc.dll")).unwrap_or(path)
            }
        } else {
            path.join("libvlc.dll")
        };
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let mut candidates = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(base) = std::env::var(var) {
            candidates.push(PathBuf::from(base).join("VideoLAN").join("VLC").join("libvlc.dll"));
        }
    }
    candidates.push(PathBuf::from(r"C:\Program Files\VideoLAN\VLC\libvlc.dll"));
    candidates.push(PathBuf::from(r"C:\Program Files (x86)\VideoLAN\VLC\libvlc.dll"));
    for candidate in candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(';') {
            if dir.trim().is_empty() {
                continue;
            }
            let dll = Path::new(dir).join("libvlc.dll");
            if dll.is_file() {
                return Some(dll);
            }
            let exe = Path::new(dir).join("vlc.exe");
            if exe.is_file() {
                let dll = Path::new(dir).join("libvlc.dll");
                if dll.is_file() {
                    return Some(dll);
                }
            }
        }
    }
    None
}

/// Locate vlc.exe (used for the external-player mode and the Locate VLC button).
pub fn find_vlc_exe(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let path = PathBuf::from(configured);
        if path.is_dir() {
            let exe = path.join("vlc.exe");
            if exe.is_file() {
                return Some(exe);
            }
        } else if path.is_file() {
            if path.extension().map(|e| e.eq_ignore_ascii_case("exe")).unwrap_or(false) {
                return Some(path);
            }
            // Pointed at libvlc.dll (for example from a previous locate):
            // vlc.exe usually sits next to it.
            if let Some(dir) = path.parent() {
                let exe = dir.join("vlc.exe");
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
    }
    if let Some(dll) = find_libvlc("") {
        if let Some(dir) = dll.parent() {
            let exe = dir.join("vlc.exe");
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

/// Launch a normal VLC window (external-player mode).
pub fn play_external(vlc_exe: &Path, url: &str) -> Result<std::process::Child, String> {
    std::process::Command::new(vlc_exe)
        .arg("--no-one-instance")
        .arg("--no-video-title-show")
        .arg(url)
        .spawn()
        .map_err(|e| format!("Cannot start VLC: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_installed_vlc() {
        let vlc = find_libvlc("");
        if let Some(path) = vlc {
            assert!(path.is_file());
            let exe = find_vlc_exe("");
            assert!(exe.map(|p| p.is_file()).unwrap_or(false));
        }
    }

    #[test]
    fn configured_paths_work() {
        if let Some(exe) = find_vlc_exe("") {
            assert!(find_libvlc(exe.to_str().unwrap()).is_some());
        }

    }

    #[test]
    fn a_configured_dll_resolves_the_exe_next_to_it() {
        let dir = std::env::temp_dir().join(format!("ferrix-vlc-{}", crate::core::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("vlc.exe");
        let dll = dir.join("libvlc.dll");
        std::fs::write(&exe, b"").unwrap();
        std::fs::write(&dll, b"").unwrap();
        assert_eq!(find_vlc_exe(dll.to_str().unwrap()).unwrap(), exe);
        assert_eq!(
            find_libvlc(exe.to_str().unwrap()).unwrap(),
            dll
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
