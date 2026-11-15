//! HTTP(S) fetching through WinHTTP plus small file/gzip helpers.
//!
//! Using WinHTTP keeps the build free of TLS/crypto crates and gives the app the
//! same system proxy and certificate store as a browser.

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
        let end = rest.find(|c| c == '/' || c == '?').unwrap_or(rest.len());
        format!("{}{}/...", scheme, &rest[..end])
    } else {
        "<hidden>".to_string()
    }
}

/// Parse http(s) URLs. Kept deliberately narrow (IPTV providers use simple URLs).
pub fn parse_url(raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    let (secure, rest) = if let Some(rest) = raw.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = raw.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err("Not an HTTP(S) URL".to_string());
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("URL has no host".to_string());
    }
    let (host, port_text) = if let Some(stripped) = authority.strip_prefix('[') {
        match stripped.find(']') {
            Some(end) => {
                let host = &stripped[..end];
                let after = &stripped[end + 1..];
                (host.to_string(), after.strip_prefix(':').unwrap_or(""))
            }
            None => return Err("Bad IPv6 host".to_string()),
        }
    } else {
        match authority.rfind(':') {
            Some(i) => (authority[..i].to_string(), &authority[i + 1..]),
            None => (authority.to_string(), ""),
        }
    };
    let port = if port_text.is_empty() {
        if secure {
            INTERNET_DEFAULT_HTTPS_PORT
        } else {
            INTERNET_DEFAULT_HTTP_PORT
        }
    } else {
        port_text
            .parse::<u16>()
            .map_err(|_| "Bad port in URL".to_string())?
    };
    Ok(Url {
        secure,
        host,
        port,
        path: path.to_string(),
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

/// Synchronous GET of an http(s) URL.
pub fn fetch(url: &str, timeout_ms: u32) -> Result<Vec<u8>, String> {
    let parsed = parse_url(url)?;
    let agent = wide("FerrixPlayer-Windows/1.0");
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
            if out.len() > 64 * 1024 * 1024 {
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
        let bytes = fs::read(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        return to_text(bytes, data_dir);
    }
    let bytes = fs::read(source).map_err(|e| format!("Cannot read {source}: {e}"))?;
    to_text(bytes, data_dir)
}

fn file_url_path(source: &str) -> Option<PathBuf> {
    let rest = source.strip_prefix("file://")?;
    // file:///C:/path or file:///C:/path with %20 escapes.
    let mut path = rest.to_string();
    if path.starts_with('/') && path.as_bytes().get(2) == Some(&b':') {
        path.remove(0);
    }
    let mut decoded = String::new();
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            let hex: String = chars.by_ref().take(2).collect();
            if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                decoded.push(byte as char);
                continue;
            }
            decoded.push('%');
            decoded.push_str(&hex);
        } else {
            decoded.push(c);
        }
    }
    Some(PathBuf::from(decoded))
}

fn to_text(bytes: Vec<u8>, data_dir: &Path) -> Result<String, String> {
    let bytes = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        gunzip(&bytes, data_dir)?
    } else {
        bytes
    };
    let text = String::from_utf8_lossy(&bytes).to_string();
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// Unpack gzip via the .NET GZipStream hosted in Windows PowerShell. Windows
/// ships PowerShell on every supported version, which keeps the Rust build free
/// of a DEFLATE implementation or third-party crate.
fn gunzip(bytes: &[u8], data_dir: &Path) -> Result<Vec<u8>, String> {
    let dir = data_dir.join("cache");
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let unique = crate::core::now_ms();
    let gz_path = dir.join(format!("download-{unique}.gz"));
    let out_path = dir.join(format!("download-{unique}.xml"));
    fs::write(&gz_path, bytes).map_err(|e| format!("Cannot write downloaded guide: {e}"))?;

    let quote = |path: &Path| path.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop';\
         $i=[IO.File]::OpenRead('{gz}');\
         $o=[IO.File]::Create('{out}');\
         try {{ $g=New-Object -TypeName IO.Compression.GZipStream -ArgumentList $i,([IO.Compression.CompressionMode]::Decompress); $g.CopyTo($o) }} \
         finally {{ if ($g) {{ $g.Dispose() }}; $o.Dispose(); $i.Dispose() }}",
        gz = quote(&gz_path),
        out = quote(&out_path)
    );

    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("Cannot decompress the guide (PowerShell unavailable): {e}"))?;
    let result = if status.success() {
        fs::read(&out_path).map_err(|e| format!("Cannot read unpacked guide: {e}"))
    } else {
        Err("The downloaded guide is not a valid gzip file".to_string())
    };
    let _ = fs::remove_file(&gz_path);
    let _ = fs::remove_file(&out_path);
    let result = result?;
    if result.is_empty() {
        return Err("The downloaded guide is empty".to_string());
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
}

