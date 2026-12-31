//! Xtream Codes helpers: URL construction and player_api.php parsing.

use crate::core::json::{self, Json};
use crate::core::Channel;

pub fn normalize_host(raw: &str) -> String {
    let mut h = raw.trim().to_string();
    if h.is_empty() {
        return h;
    }
    let bytes = h.as_bytes();
    let has_http = bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://");
    let has_https = bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://");
    if !has_http && !has_https {
        h = format!("http://{h}");
    } else {
        let scheme_len = if has_https { 8 } else { 7 };
        let scheme = h[..scheme_len].to_ascii_lowercase();
        h.replace_range(..scheme_len, &scheme);
    }
    // A pasted URL may include a query/fragment or the player_api.php path.
    if let Some(idx) = h.find(['?', '#']) {
        h.truncate(idx);
    }
    let lower = h.to_ascii_lowercase();
    if let Some(idx) = lower.find("player_api.php") {
        h.truncate(idx);
    }
    while h.ends_with('/') {
        h.pop();
    }
    h
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn api_url(host: &str, user: &str, pass: &str, action: &str) -> String {
    let mut url = format!(
        "{}/player_api.php?username={}&password={}",
        normalize_host(host),
        encode(user),
        encode(pass)
    );
    if !action.is_empty() {
        url.push_str("&action=");
        url.push_str(&encode(action));
    }
    url
}

pub fn live_url(host: &str, user: &str, pass: &str, stream_id: &str, ext: &str) -> String {
    let mut e = ext.trim();
    if e.is_empty() {
        e = "ts";
    }
    let e = e.strip_prefix('.').unwrap_or(e);
    format!(
        "{}/live/{}/{}/{}.{}",
        normalize_host(host),
        encode(user),
        encode(pass),
        encode(stream_id),
        // `container_extension` comes from the server; encode it so a value
        // containing `/`, `?` or `#` cannot change the request path.
        encode(e)
    )
}

pub fn is_active(player_api_json: &str) -> bool {
    let Ok(root) = json::parse(player_api_json) else {
        return false;
    };
    let Some(info @ Json::Obj(_)) = root.get("user_info") else {
        return false;
    };
    let status = json::field_str(info, "status");
    if !status.trim().is_empty() {
        return status.eq_ignore_ascii_case("Active") || status == "1";
    }
    match info.get("auth") {
        Some(Json::Num(n)) => *n == 1.0,
        Some(Json::Bool(b)) => *b,
        _ => true,
    }
}

/// category_id -> category name, preserving server order.
pub fn parse_categories(json_text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(root) = json::parse(json_text) else {
        return out;
    };
    let Some(items) = root.as_array() else {
        return out;
    };
    for item in items {
        let id = json::field_str(item, "category_id");
        if id.is_empty() {
            continue;
        }
        let mut name = json::field_str(item, "category_name");
        if name.is_empty() {
            name = format!("Category {id}");
        }
        out.push((id, name));
    }
    out
}

pub fn parse_streams(
    json_text: &str,
    categories: &[(String, String)],
    host: &str,
    user: &str,
    pass: &str,
) -> Vec<Channel> {
    let mut out = Vec::new();
    let Ok(root) = json::parse(json_text) else {
        return out;
    };
    let Some(items) = root.as_array() else {
        return out;
    };
    // Category lookups happened once per stream on the whole category list;
    // a large provider made that quadratic.
    let mut by_id: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for (id, name) in categories {
        by_id.entry(id.as_str()).or_insert(name.as_str());
    }
    for item in items {
        let stream_id = json::field_str(item, "stream_id");
        if stream_id.is_empty() {
            continue;
        }
        let mut name = json::field_str(item, "name");
        if name.is_empty() {
            name = format!("Channel {stream_id}");
        }
        let mut tvg_id = json::field_str(item, "epg_channel_id");
        if tvg_id.is_empty() {
            tvg_id = json::field_str(item, "tvg_id");
        }
        let cat_id = json::field_str(item, "category_id");
        let group = by_id
            .get(cat_id.as_str())
            .map(|name| (*name).to_string())
            .unwrap_or_default();
        let ext = json::field_str(item, "container_extension");
        out.push(Channel {
            tvg_id,
            name,
            logo: json::field_str(item, "stream_icon"),
            group,
            url: live_url(host, user, pass, &stream_id, &ext),
            number: json::field_i64(item, "num"),
        });
    }
    out
}

pub fn account_summary(player_api_json: &str) -> String {
    let Ok(root) = json::parse(player_api_json) else {
        return String::new();
    };
    let Some(info) = root.get("user_info") else {
        return String::new();
    };
    let mut status = json::field_str(info, "status");
    if status.is_empty() {
        status = "unknown".to_string();
    }
    let mut expiry = json::field_str(info, "exp_date");
    if expiry.is_empty() || expiry.eq_ignore_ascii_case("null") {
        expiry = "unlimited".to_string();
    }
    format!("status {status} / expires {expiry}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_hosts() {
        assert_eq!(normalize_host("example.com:8080"), "http://example.com:8080");
        assert_eq!(normalize_host("http://example.com/"), "http://example.com");
        assert_eq!(
            normalize_host("https://example.com/player_api.php?username=x"),
            "https://example.com"
        );
        assert_eq!(normalize_host("HTTP://Example.com:8080/"), "http://Example.com:8080");
        assert_eq!(
            normalize_host("http://example.com:8080/?username=x#frag"),
            "http://example.com:8080"
        );
    }

    #[test]
    fn builds_urls() {
        assert_eq!(
            api_url("host:8080", "user name", "p@ss", "get_live_streams"),
            "http://host:8080/player_api.php?username=user%20name&password=p%40ss&action=get_live_streams"
        );
        assert_eq!(
            live_url("host", "u", "p", "123", ".m3u8"),
            "http://host/live/u/p/123.m3u8"
        );
        assert_eq!(
            live_url("host", "u", "p", "123", ""),
            "http://host/live/u/p/123.ts"
        );
        assert_eq!(
            live_url("host", "u", "p", "123", "m3u8?x=/y"),
            "http://host/live/u/p/123.m3u8%3Fx%3D%2Fy"
        );
    }

    #[test]
    fn parses_categories_and_streams() {
        let cats = r#"[{"category_id":"1","category_name":"UK News"},{"category_id":"2","category_name":""}]"#;
        let categories = parse_categories(cats);
        assert_eq!(categories.len(), 2);
        assert_eq!(categories[0], ("1".into(), "UK News".into()));
        assert_eq!(categories[1].1, "Category 2");

        let streams = r#"[{"stream_id":10,"name":"BBC One","stream_icon":"http://logo","category_id":"1","epg_channel_id":"bbc1","container_extension":"m3u8"},
                          {"stream_id":"11","name":"","category_id":"2","num":5}]"#;
        let channels = parse_streams(streams, &categories, "host", "u", "p");
        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].name, "BBC One");
        assert_eq!(channels[0].group, "UK News");
        assert_eq!(channels[0].url, "http://host/live/u/p/10.m3u8");
        assert_eq!(channels[1].name, "Channel 11");
        assert_eq!(channels[1].group, "Category 2");
        assert_eq!(channels[1].number, 5);
    }

    #[test]
    fn detects_active_accounts() {
        assert!(is_active(r#"{"user_info":{"status":"Active"}}"#));
        assert!(is_active(r#"{"user_info":{"auth":1}}"#));
        assert!(!is_active(r#"{"user_info":{"status":"Expired"}}"#));
        assert!(!is_active("not json"));
    }
}
