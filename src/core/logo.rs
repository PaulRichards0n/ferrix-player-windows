//! Helpers for the on-disk channel-logo cache.
//!
//! Logos are downloaded lazily (only for channels that reach the screen) and
//! kept in the app's cache folder, so a restart does not re-fetch them.

/// Only plain HTTP(S) logos are fetched; anything else (data: URIs, local
/// paths, provider-specific schemes) is left to the monogram fallback.
pub fn is_supported(url: &str) -> bool {
    let url = url.trim();
    let bytes = url.as_bytes();
    (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
        || (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
}

/// File name for a logo URL: a stable 64-bit FNV-1a hash, so the name is
/// fixed-length, filesystem-safe and identical on every run.
pub fn cache_name(url: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.trim().as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}.img")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_http_urls() {
        assert!(is_supported("http://cdn.example.com/a.png"));
        assert!(is_supported("  https://cdn.example.com/a.png  "));
        assert!(is_supported("HTTPS://cdn.example.com/a.png"));
        assert!(!is_supported("ftp://cdn.example.com/a.png"));
        assert!(!is_supported("data:image/png;base64,AAAA"));
        assert!(!is_supported("C:\\logos\\a.png"));
        assert!(!is_supported(""));
    }

    #[test]
    fn cache_names_are_stable_and_safe() {
        let name = cache_name("http://cdn.example.com/logo.png?v=2");
        assert_eq!(name, cache_name("http://cdn.example.com/logo.png?v=2"));
        assert!(name.ends_with(".img"));
        assert_eq!(name.len(), 20);
        let stem = name.strip_suffix(".img").expect("extension");
        assert!(stem.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn different_urls_get_different_names() {
        assert_ne!(
            cache_name("http://cdn.example.com/a.png"),
            cache_name("http://cdn.example.com/b.png")
        );
    }

    #[test]
    fn surrounding_whitespace_does_not_change_the_name() {
        assert_eq!(
            cache_name("  http://cdn.example.com/a.png "),
            cache_name("http://cdn.example.com/a.png")
        );
    }
}
