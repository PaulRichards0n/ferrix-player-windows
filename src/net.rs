//! HTTP(S) fetching through WinHTTP plus small file/gzip helpers.
//!
//! Using WinHTTP keeps the build free of TLS/crypto crates and gives the app the
//! same system proxy and certificate store as a browser.

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{GetLastError, FALSE};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, INTERNET_DEFAULT_HTTPS_PORT, INTERNET_DEFAULT_HTTP_PORT,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

#[derive(Debug, Clone)]
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Host-only form of a URL for error messages and logs (never includes a query
/// string, which may hold an Xtream password or an EPG token).
pub fn redact_url(raw: &str) -> String {
    if let Some(pos) = raw.find("://") {
        let scheme = &raw[..pos + 3];
        let rest = &raw[pos + 3..];
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        // Never print `user:password@host` from a pasted URL.
        let host = authority.rsplit('@').next().unwrap_or(authority);
        format!("{}{}/...", scheme, host)
    } else {
        "<hidden>".to_string()
    }
}

/// Parse http(s) URLs. Kept deliberately narrow (IPTV providers use simple URLs).
pub fn parse_url(raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    if raw.chars().any(|c| c.is_control()) {
        return Err("URL contains control characters".to_string());
    }
    let bytes = raw.as_bytes();
    let (secure, scheme_len) = if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        (true, 8)
    } else if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        (false, 7)
    } else {
        return Err("Not an HTTP(S) URL".to_string());
    };
    let rest = &raw[scheme_len..];
    // A fragment is never sent to the server and must not become part of the
    // request path.
    let rest = rest.split('#').next().unwrap_or(rest);
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) if rest.as_bytes()[i] == b'?' => (&rest[..i], format!("/{}", &rest[i..])),
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err("URL has no host".to_string());
    }
    if authority.contains('@') {
        return Err("URLs with a username or password are not supported".to_string());
    }
    if authority
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("URL host contains whitespace".to_string());
    }
    let (host, port_text) = if let Some(stripped) = authority.strip_prefix('[') {
        match stripped.find(']') {
            Some(end) => {
                let host = &stripped[..end];
                let after = &stripped[end + 1..];
                let port = if after.is_empty() {
                    ""
                } else if let Some(port) = after.strip_prefix(':') {
                    port
                } else {
                    return Err("Bad IPv6 host".to_string());
                };
                (host.to_string(), port)
            }
            None => return Err("Bad IPv6 host".to_string()),
        }
    } else {
        match authority.rfind(':') {
            Some(i) => (authority[..i].to_string(), &authority[i + 1..]),
            None => (authority.to_string(), ""),
        }
    };
    if host.is_empty() {
        return Err("URL has no host".to_string());
    }
    let port = if port_text.is_empty() {
        if secure {
            INTERNET_DEFAULT_HTTPS_PORT
        } else {
            INTERNET_DEFAULT_HTTP_PORT
        }
    } else {
        let port = port_text
            .parse::<u16>()
            .map_err(|_| "Bad port in URL".to_string())?;
        if port == 0 {
            return Err("Bad port in URL".to_string());
        }
        port
    };
    Ok(Url {
        secure,
        host,
        port,
        path,
    })
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn last_error(what: &str) -> String {
    let code = unsafe { GetLastError() };
    format!("{what} failed (Windows error {code})")
}

/// Synchronous GET of an http(s) URL, with a bounded response size.
const MAX_FETCH_BYTES: usize = 256 * 1024 * 1024;
/// Ceiling for a gzip guide after decompression.
const MAX_GUNZIP_BYTES: usize = 256 * 1024 * 1024;
/// Ceiling for local guides/playlists read from disk.
const MAX_LOCAL_FILE_BYTES: u64 = 256 * 1024 * 1024;

pub fn fetch(url: &str, timeout_ms: u32) -> Result<Vec<u8>, String> {
    fetch_limited(url, timeout_ms, MAX_FETCH_BYTES)
}

/// Synchronous GET with an explicit size cap (channel logos use a small one, so
/// a misbehaving server cannot pull megabytes into memory).
pub fn fetch_limited(url: &str, timeout_ms: u32, max_bytes: usize) -> Result<Vec<u8>, String> {
    let parsed = parse_url(url)?;
    let agent = wide(concat!("FerrixPlayer-Windows/", env!("CARGO_PKG_VERSION")));
    let host = wide(&parsed.host);
    let path = wide(&parsed.path);
    let verb = wide("GET");
    unsafe {
        let session = Handle(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(last_error("WinHttpOpen"));
        }
        let t = timeout_ms.min(i32::MAX as u32) as i32;
        WinHttpSetTimeouts(session.0, t, t, t, t);

        let connect = Handle(WinHttpConnect(session.0, host.as_ptr(), parsed.port, 0));
        if connect.0.is_null() {
            return Err(last_error("WinHttpConnect"));
        }
        let flags = if parsed.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = Handle(WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        ));
        if request.0.is_null() {
            return Err(last_error("WinHttpOpenRequest"));
        }
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if WinHttpSendRequest(
            request.0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
        ) == FALSE
        {
            return Err(last_error("WinHttpSendRequest"));
        }
        if WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == FALSE {
            return Err(last_error("WinHttpReceiveResponse"));
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_len,
            std::ptr::null_mut(),
        ) == FALSE
        {
            return Err(last_error("WinHttpQueryHeaders"));
        }
        if !(200..400).contains(&status) {
            return Err(format!("HTTP {status} for {}", redact_url(url)));
        }

        let mut out = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let mut available: u32 = 0;
            if WinHttpQueryDataAvailable(request.0, &mut available) == FALSE {
                return Err(last_error("WinHttpQueryDataAvailable"));
            }
            if available == 0 {
                break;
            }
            let mut read: u32 = 0;
            if WinHttpReadData(
                request.0,
                buffer.as_mut_ptr() as *mut c_void,
                buffer.len() as u32,
                &mut read,
            ) == FALSE
            {
                return Err(last_error("WinHttpReadData"));
            }
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buffer[..read as usize]);
            if out.len() > max_bytes {
                return Err("Response is too large".to_string());
            }
        }
        Ok(out)
    }
}

/// Fetch text and transparently unpack gzip when the provider ignores the
/// requested compression (common for XMLTV .xml.gz endpoints).
pub fn fetch_text(url: &str, data_dir: &Path) -> Result<String, String> {
    let bytes = fetch(url, 30_000)?;
    to_text(bytes, data_dir)
}

/// Read a local file, an http(s) URL or a file:// URL as text.
pub fn load_text(source: &str, data_dir: &Path) -> Result<String, String> {
    let source = source.trim();
    if source.starts_with("http://") || source.starts_with("https://") {
        return fetch_text(source, data_dir);
    }
    if let Some(path) = file_url_path(source) {
        let display = path.display().to_string();
        let bytes = read_local_limited(&path, &display)?;
        return to_text(bytes, data_dir);
    }
    let bytes = read_local_limited(Path::new(source), source)?;
    to_text(bytes, data_dir)
}

fn read_local_limited(path: &Path, display: &str) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Cannot read {display}: {e}"))?;
    if meta.len() > MAX_LOCAL_FILE_BYTES {
        return Err(format!(
            "Cannot read {display}: file is larger than {} MiB",
            MAX_LOCAL_FILE_BYTES / (1024 * 1024)
        ));
    }
    fs::read(path).map_err(|e| format!("Cannot read {display}: {e}"))
}

fn file_url_path(source: &str) -> Option<PathBuf> {
    let rest = source.strip_prefix("file://")?;
    // file:///C:/path or file:///C:/path with %20 escapes.
    let mut path = rest.to_string();
    if path.starts_with('/') && path.as_bytes().get(2) == Some(&b':') {
        path.remove(0);
    }
    // A percent-escape stands for a *byte*, not a character, so decode into a
    // byte buffer first: pushing each byte as a `char` turned every multi-byte
    // UTF-8 sequence into mojibake ("%C3%A9" became "Ã©").
    let mut bytes = Vec::with_capacity(path.len());
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let hex: String = chars.by_ref().take(2).collect();
            match u8::from_str_radix(&hex, 16) {
                Ok(byte) => bytes.push(byte),
                Err(_) => {
                    bytes.push(b'%');
                    bytes.extend_from_slice(hex.as_bytes());
                }
            }
        } else {
            let mut utf8 = [0u8; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
        }
    }
    Some(PathBuf::from(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Build a percent-encoded `file://` URL for a local path, suitable for
/// libVLC's `libvlc_media_new_location`.
pub fn file_url_from_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let (prefix, rest) = if let Some(rest) = raw.strip_prefix("//") {
        // UNC path \\server\share\file -> file://server/share/file
        ("file://", rest)
    } else {
        ("file:///", raw.trim_start_matches('/'))
    };
    let mut out = String::from(prefix);
    for b in rest.as_bytes() {
        match *b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b'/'
            | b':' => out.push(*b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn to_text(bytes: Vec<u8>, data_dir: &Path) -> Result<String, String> {
    let bytes = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        gunzip(&bytes, data_dir)?
    } else {
        bytes
    };
    let text = decode_text(&bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// Decode UTF-8 or BOM-marked UTF-16 text (XMLTV files from Windows tools are
/// sometimes UTF-16, which `from_utf8_lossy` turned into mojibake).
fn decode_text(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] == 0xfe {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.len() >= 2 && bytes[0] == 0xfe && bytes[1] == 0xff {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Removes the scratch files however `gunzip` exits, including the early error
/// returns and an unwinding panic.
struct Scratch {
    gz: PathBuf,
    out: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.gz);
        let _ = fs::remove_file(&self.out);
    }
}

static SCRATCH_COUNTER: AtomicU32 = AtomicU32::new(0);

/// Unpack gzip via the .NET GZipStream hosted in Windows PowerShell. Windows
/// ships PowerShell on every supported version, which keeps the Rust build free
/// of a DEFLATE implementation or third-party crate.
fn gunzip(bytes: &[u8], data_dir: &Path) -> Result<Vec<u8>, String> {
    let dir = data_dir.join("cache");
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    // The timestamp alone can repeat when two guides arrive in the same
    // millisecond, so add a counter to keep concurrent unpacks apart.
    let unique = format!(
        "{}-{}",
        crate::core::now_ms(),
        SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let scratch = Scratch {
        gz: dir.join(format!("download-{unique}.gz")),
        out: dir.join(format!("download-{unique}.xml")),
    };
    fs::write(&scratch.gz, bytes).map_err(|e| format!("Cannot write downloaded guide: {e}"))?;

    let quote = |path: &Path| path.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop';\
         $i=[IO.File]::OpenRead('{gz}');\
         $o=[IO.File]::Create('{out}');\
         $g=$null;\
         try {{\
           $g=New-Object -TypeName IO.Compression.GZipStream -ArgumentList $i,([IO.Compression.CompressionMode]::Decompress);\
           $buf=[byte[]]::new(65536);\
           $total=0;\
           while (($n=$g.Read($buf,0,$buf.Length)) -gt 0) {{\
             $total += $n;\
             if ($total -gt {max}) {{ throw 'decompressed guide is too large' }};\
             $o.Write($buf,0,$n)\
           }}\
         }} finally {{ if ($g) {{ $g.Dispose() }}; $o.Dispose(); $i.Dispose() }}",
        gz = quote(&scratch.gz),
        out = quote(&scratch.out),
        max = MAX_GUNZIP_BYTES
    );

    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let powershell = std::env::var("SystemRoot")
        .ok()
        .map(|root| {
            Path::new(&root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        })
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("powershell.exe"));
    let status = Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("Cannot decompress the guide (PowerShell unavailable): {e}"))?;
    if !status.success() {
        return Err("The downloaded guide is not a valid gzip file".to_string());
    }
    let result = fs::read(&scratch.out).map_err(|e| format!("Cannot read unpacked guide: {e}"))?;
    if result.is_empty() {
        return Err("The downloaded guide is empty".to_string());
    }
    if result.len() > MAX_GUNZIP_BYTES {
        return Err("The downloaded guide is too large".to_string());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls() {
        let u = parse_url("http://example.com/a/b?x=1").unwrap();
        assert!(!u.secure);
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, 80);
        assert_eq!(u.path, "/a/b?x=1");

        let u = parse_url("https://example.com:8443").unwrap();
        assert!(u.secure);
        assert_eq!(u.port, 8443);
        assert_eq!(u.path, "/");

        let u = parse_url("http://[::1]:9000/x").unwrap();
        assert_eq!(u.host, "::1");
        assert_eq!(u.port, 9000);

        assert!(parse_url("ftp://example.com").is_err());
        assert!(parse_url("http:///nohost").is_err());
        assert_eq!(parse_url("HTTP://Example.com/x").unwrap().host, "Example.com");
        assert_eq!(parse_url("http://example.com/a#frag").unwrap().path, "/a");
        assert_eq!(parse_url("http://example.com?x=1").unwrap().path, "/?x=1");
        assert!(parse_url("http://user:pass@example.com/").is_err());
        assert!(parse_url("http://example.com:0/").is_err());
        assert!(parse_url("http://exa mple.com/").is_err());
        assert_eq!(redact_url("http://user:pass@example.com/a?token=1"), "http://example.com/...");
    }

    #[test]
    fn decodes_utf16_text() {
        let mut le = vec![0xff, 0xfe];
        for unit in "Hi \u{00e9}".encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_text(&le), "Hi \u{00e9}");
        let mut be = vec![0xfe, 0xff];
        for unit in "Hi \u{00e9}".encode_utf16() {
            be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(decode_text(&be), "Hi \u{00e9}");
    }

    #[test]
    fn reads_local_text_files() {
        let dir = std::env::temp_dir().join(format!("ferrix-net-{}", crate::core::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.m3u");
        fs::write(&path, "\u{feff}#EXTM3U\n").unwrap();
        assert_eq!(load_text(path.to_str().unwrap(), &dir).unwrap(), "#EXTM3U\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_urls_decode_escapes() {
        let p = file_url_path("file:///C:/Temp/My%20File.m3u").unwrap();
        assert!(p.to_string_lossy().ends_with("C:/Temp/My File.m3u") || p.to_string_lossy().ends_with("C:\\Temp\\My File.m3u"));
    }

    #[test]
    fn file_urls_keep_multibyte_utf8() {
        // %C3%A9 is "é" in UTF-8; decoding byte-by-byte as chars produced "Ã©".
        let p = file_url_path("file:///C:/Temp/Caf%C3%A9%20%E2%98%95.m3u").unwrap();
        assert_eq!(p.to_string_lossy(), "C:/Temp/Café ☕.m3u");
    }

    #[test]
    fn file_urls_keep_invalid_escapes_verbatim() {
        let p = file_url_path("file:///C:/Temp/100%25%zz.m3u").unwrap();
        assert_eq!(p.to_string_lossy(), "C:/Temp/100%%zz.m3u");
    }

    #[test]
    fn builds_file_urls_for_local_media() {
        assert_eq!(
            file_url_from_path(Path::new(r"C:\Temp\My File.mkv")),
            "file:///C:/Temp/My%20File.mkv"
        );
        assert_eq!(
            file_url_from_path(Path::new("C:\\Temp\\Caf\u{e9} #1.mp4")),
            "file:///C:/Temp/Caf%C3%A9%20%231.mp4"
        );
        assert_eq!(
            file_url_from_path(Path::new(r"\\server\share\movie.mp4")),
            "file://server/share/movie.mp4"
        );
    }

    #[test]
    fn gzip_scratch_files_are_cleaned_up() {
        let dir = std::env::temp_dir().join(format!("ferrix-gz-{}", crate::core::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        // Not valid gzip: the helper must fail and still leave no scratch files.
        assert!(gunzip(b"not gzip at all", &dir).is_err());
        let leftovers: Vec<_> = fs::read_dir(dir.join("cache"))
            .map(|entries| entries.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "left behind {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunzips_a_valid_archive() {
        let dir = std::env::temp_dir().join(format!("ferrix-gz-ok-{}", crate::core::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        // gzip of "hello gzip" (stored timestamp 0).
        let gz = [
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0a, 0xcb, 0x48, 0xcd, 0xc9,
            0xc9, 0x57, 0x48, 0xaf, 0xca, 0x2c, 0x00, 0x00, 0x19, 0x6a, 0xd2, 0xdf, 0x0a, 0x00,
            0x00, 0x00,
        ];
        assert_eq!(gunzip(&gz, &dir).unwrap(), b"hello gzip");
        let leftovers: Vec<_> = fs::read_dir(dir.join("cache"))
            .map(|entries| entries.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "left behind {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Needs internet, so it is not part of the normal run:
    /// `cargo test -- --ignored downloads_a_logo`.
    #[test]
    #[ignore = "needs internet"]
    fn downloads_a_logo() {
        let bytes = fetch_limited("https://www.google.com/favicon.ico", 15_000, 4 * 1024 * 1024)
            .expect("the logo should download");
        assert!(!bytes.is_empty());
    }
}
