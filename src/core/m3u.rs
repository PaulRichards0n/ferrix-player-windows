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
                // An #EXTINF line without a trailing comma (or with an empty
                // display name) left the row blank; fall back to the URL.
                name: if p.name.trim().is_empty() {
                    name_from_url(line)
                } else {
                    p.name
                },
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
    let mut quote: Option<char> = None;
    let mut last = None;
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '\'' => quote = Some(c),
                ',' => last = Some(i),
                _ => {}
            },
        }
    }
    last
}

pub fn attr(header: &str, key: &str) -> String {
    // Walk real `name=value` tokens instead of searching for `key="`. A plain
    // substring search matched `logo="` inside `tvg-logo="` and `tvg-id="`
    // inside `x-tvg-id="`, and could find `start=` inside another attribute's
    // value.
    let bytes = header.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let is_name_char =
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':');
        if !is_name_char {
            // Advance by a whole character so non-ASCII text stays valid UTF-8.
            let c = header[i..].chars().next().unwrap_or(' ');
            i += c.len_utf8();
            continue;
        }
        let name_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric()
                || matches!(bytes[i], b'-' | b'_' | b'.' | b':'))
        {
            i += 1;
        }
        let name = &header[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
            let quote = bytes[i];
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let value = &header[start..i];
            if i < bytes.len() {
                i += 1;
            }
            Some(value)
        } else {
            let start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b',' {
                i += 1;
            }
            if i > start {
                Some(&header[start..i])
            } else {
                None
            }
        };
        if name.eq_ignore_ascii_case(key) {
            return value.unwrap_or("").trim().to_string();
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

    #[test]
    fn extinf_without_a_display_name_falls_back_to_the_url() {
        let text = "#EXTINF:-1 tvg-id=\"id1\"\nhttp://example.com/stream/one.ts\n\
                    #EXTINF:-1,\nhttp://example.com/two.ts\n";
        let channels = parse(text).unwrap();
        assert_eq!(channels[0].name, "one.ts");
        assert_eq!(channels[0].tvg_id, "id1");
        assert_eq!(channels[1].name, "two.ts");
    }

    #[test]
    fn attributes_do_not_match_as_substrings() {
        let text = "#EXTINF:-1 data-tvg-id=\"wrong\" x-group-title=\"Bad\" logo=\"http://x/plain.png\",Name\nhttp://x";
        let channels = parse(text).unwrap();
        assert_eq!(channels[0].tvg_id, "");
        assert_eq!(channels[0].group, "");
        assert_eq!(channels[0].logo, "http://x/plain.png");
    }

    #[test]
    fn single_quoted_group_with_comma_keeps_the_display_name() {
        let text = "#EXTINF:-1 group-title='News, UK',The Name\nhttp://x";
        let channels = parse(text).unwrap();
        assert_eq!(channels[0].group, "News, UK");
        assert_eq!(channels[0].name, "The Name");
    }

    #[test]
    fn unquoted_attribute_values_are_accepted() {
        let text = "#EXTINF:-1 tvg-id=id1 group-title=Sport,Name\nhttp://x";
        let channels = parse(text).unwrap();
        assert_eq!(channels[0].tvg_id, "id1");
        assert_eq!(channels[0].group, "Sport");
        assert_eq!(channels[0].name, "Name");
    }
}
