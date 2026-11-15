//! M3U / M3U8 parser for the #EXTINF dialect used by IPTV providers.
//!
//! Ported from the Android app's M3uParser: tolerates BOM, CRLF/LF/CR, missing
//! attributes, #EXTGRP, unknown directives, blank lines, and bare URL entries.

use crate::core::Channel;

pub fn parse(text: &str) -> Result<Vec<Channel>, String> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    let mut pending: Option<Pending> = None;
    let mut pending_group = String::new();

    for raw in body.split(['\r', '\n']) {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXTINF") {
            let mut p = Pending::from_line(line);
            if p.group.is_empty() {
                p.group = pending_group.clone();
            }
            pending = Some(p);
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTGRP:") {
            pending_group = rest.trim().to_string();
            if let Some(p) = pending.as_mut() {
                if p.group.is_empty() {
                    p.group = pending_group.clone();
                }
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(p) = pending.take() {
            out.push(Channel {
                tvg_id: p.tvg_id,
                name: p.name,
                logo: p.logo,
                group: p.group,
                url: line.to_string(),
                number: 0,
            });
        } else {
            out.push(Channel {
                tvg_id: String::new(),
                name: name_from_url(line),
                logo: String::new(),
                group: pending_group.clone(),
                url: line.to_string(),
                number: 0,
            });
        }
    }

    if out.is_empty() {
        return Err("No channels found in this playlist".to_string());
    }
    Ok(out)
}

fn name_from_url(url: &str) -> String {
    let mut s = url;
    if let Some(cut) = s.find('?') {
        if cut > 0 {
            s = &s[..cut];
        }
    }
    if let Some(slash) = s.rfind('/') {
        if slash + 1 < s.len() {
            s = &s[slash + 1..];
        }
    }
    if s.is_empty() {
        url.to_string()
    } else {
        s.to_string()
    }
}

struct Pending {
    name: String,
    group: String,
    tvg_id: String,
    logo: String,
}

impl Pending {
    fn from_line(line: &str) -> Pending {
        let comma = last_comma_outside_quotes(line);
        let (attrs, display) = match comma {
            Some(i) => (&line[..i], line[i + 1..].trim()),
            None => (line, ""),
        };
        let group = attr(attrs, "group-title");
        let logo = {
            let first = attr(attrs, "tvg-logo");
            if first.is_empty() {
                attr(attrs, "logo")
            } else {
                first
            }
        };
        Pending {
            name: display.to_string(),
            group,
            tvg_id: attr(attrs, "tvg-id"),
            logo,
        }
    }
}

fn last_comma_outside_quotes(s: &str) -> Option<usize> {
    let mut quoted = false;
    let mut last = None;
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => last = Some(i),
            _ => {}
        }
    }
    last
}

/// ASCII case-insensitive match that preserves byte offsets.
fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| {
        h[i..i + n.len()]
            .iter()
            .zip(n.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    })
}

pub fn attr(header: &str, key: &str) -> String {
    let double = format!("{key}=\"");
    if let Some(idx) = find_ascii_ci(header, &double) {
        let start = idx + double.len();
        if let Some(end) = header[start..].find('"') {
            return header[start..start + end].trim().to_string();
        }
        return String::new();
    }
    let single = format!("{key}='");
    if let Some(idx) = find_ascii_ci(header, &single) {
        let start = idx + single.len();
        if let Some(end) = header[start..].find('\'') {
            return header[start..start + end].trim().to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_extinf_attributes_and_groups() {
        let text = "\u{feff}#EXTM3U\r\n\
            #EXTINF:-1 tvg-id=\"bbc1\" tvg-logo=\"http://x/logo.png\" group-title=\"News, UK\",BBC One HD\r\n\
            http://example.com/one.ts\r\n\
            #EXTGRP:Sport\r\n\
            #EXTINF:-1,BBC Two\r\n\
            http://example.com/two.ts\r\n";
        let channels = parse(text).unwrap();
        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].name, "BBC One HD");
        assert_eq!(channels[0].tvg_id, "bbc1");
        assert_eq!(channels[0].group, "News, UK");
        assert_eq!(channels[0].logo, "http://x/logo.png");
        assert_eq!(channels[0].url, "http://example.com/one.ts");
        assert_eq!(channels[1].group, "Sport");
        assert_eq!(channels[1].name, "BBC Two");
    }

    #[test]
    fn tolerates_bare_urls_and_missing_attributes() {
        let text = "http://example.com/stream/one.ts?token=1\nhttp://example.com/two.mp4";
        let channels = parse(text).unwrap();
        assert_eq!(channels[0].name, "one.ts");
        assert_eq!(channels[1].name, "two.mp4");
    }

    #[test]
    fn attributes_can_use_single_quotes() {
        let text = "#EXTINF:-1 tvg-id='id1' group-title='A',Name\nhttp://x";
        let channels = parse(text).unwrap();
        assert_eq!(channels[0].tvg_id, "id1");
        assert_eq!(channels[0].group, "A");
    }

    #[test]
    fn empty_playlist_is_an_error() {
        assert!(parse("#EXTM3U\n#EXTINF:-1,Only metadata\n").is_err());
    }

    #[test]
    fn comma_inside_group_does_not_eat_the_name() {
        let text = "#EXTINF:-1 group-title=\"News, UK\",The Name\nhttp://x";
        let channels = parse(text).unwrap();
        assert_eq!(channels[0].group, "News, UK");
        assert_eq!(channels[0].name, "The Name");
    }
}
