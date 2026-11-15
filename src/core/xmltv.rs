//! Small, tolerant XMLTV parser.
//!
//! Only `<programme>` elements are needed. The parser is deliberately
//! non-validating and keeps whatever it parsed when a (common) truncated guide
//! ends mid-document.

use crate::core::{civil_to_epoch_ms, Programme};

pub const MAX_PROGRAMMES: usize = 40_000;

pub fn parse(text: &str) -> Result<Vec<Programme>, String> {
    let upper = text.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut search_from = 0usize;

    while out.len() < MAX_PROGRAMMES {
        let Some(rel) = upper[search_from..].find("<programme") else {
            break;
        };
        let start = search_from + rel;
        let Some(tag_end_rel) = find_tag_end(&text[start..]) else {
            break;
        };
        let tag_end = start + tag_end_rel;
        let attrs = &text[start + "<programme".len()..tag_end];
        let after_tag = tag_end + 1;

        let end = upper[after_tag..]
            .find("</programme>")
            .map(|r| after_tag + r)
            .unwrap_or(text.len());
        let block = &text[after_tag..end];

        let channel = attr(attrs, "channel");
        let start_ms = parse_time(&attr(attrs, "start"));
        let mut stop_ms = parse_time(&attr(attrs, "stop"));
        let mut title = extract_element(block, "title");
        if title.is_empty() {
            title = "(no title)".to_string();
        }
        let description = extract_element(block, "desc");

        if stop_ms <= start_ms {
            stop_ms = start_ms + 30 * 60 * 1_000;
        }
        out.push(Programme {
            channel_id: channel,
            title,
            description,
            start: start_ms,
            stop: stop_ms,
        });

        search_from = if end < text.len() {
            end + "</programme>".len()
        } else {
            text.len()
        };
        if search_from >= text.len() {
            break;
        }
    }

    if out.is_empty() {
        return Err("Not an XMLTV guide: no <programme> entries found".to_string());
    }
    Ok(out)
}

/// Parse "20231108120000 +0100" / "20231108120000" into epoch milliseconds.
pub fn parse_time(raw: &str) -> i64 {
    let s = raw.trim();
    if s.is_empty() {
        return 0;
    }
    let mut digits = s;
    let mut offset_minutes = 0i64;
    if let Some(space) = s.find(' ') {
        digits = s[..space].trim();
        let zone = s[space + 1..].trim();
        let bytes = zone.as_bytes();
        if bytes.len() >= 5 && (bytes[0] == b'+' || bytes[0] == b'-') {
            if let (Ok(hh), Ok(mm)) = (zone[1..3].parse::<i64>(), zone[3..5].parse::<i64>()) {
                offset_minutes = hh * 60 + mm;
                if bytes[0] == b'-' {
                    offset_minutes = -offset_minutes;
                }
            }
        }
    }
    if digits.len() < 14 || !digits.as_bytes()[..14].iter().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    let num = |a: usize, b: usize| digits[a..b].parse::<i32>().unwrap_or(0);
    let year = num(0, 4);
    let month = num(4, 6).clamp(1, 12) as u32;
    let day = num(6, 8).clamp(1, 31) as u32;
    let hour = num(8, 10).clamp(0, 23) as u32;
    let minute = num(10, 12).clamp(0, 59) as u32;
    let second = num(12, 14).clamp(0, 59) as u32;
    civil_to_epoch_ms(year, month, day, hour, minute, second, offset_minutes)
}

fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '>' => return Some(i),
                _ => {}
            },
        }
    }
    None
}

fn attr(tag: &str, key: &str) -> String {
    let needle = format!("{key}=");
    let Some(idx) = find_ascii_ci(tag, &needle) else {
        return String::new();
    };
    let rest = &tag[idx + needle.len()..];
    let rest = rest.trim_start();
    let mut chars = rest.chars();
    let quote = match chars.next() {
        Some('"') => '"',
        Some('\'') => '\'',
        _ => return String::new(),
    };
    let body = &rest[1..];
    match body.find(quote) {
        Some(end) => decode_entities(&body[..end]).trim().to_string(),
        None => String::new(),
    }
}

fn extract_element(block: &str, name: &str) -> String {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let Some(open_idx) = find_ascii_ci(block, &open) else {
        return String::new();
    };
    let Some(tag_end_rel) = find_tag_end(&block[open_idx..]) else {
        return String::new();
    };
    let content_start = open_idx + tag_end_rel + 1;
    if content_start > block.len() {
        return String::new();
    }
    let inner = match find_ascii_ci(&block[content_start..], &close) {
        Some(close_rel) => &block[content_start..content_start + close_rel],
        // Tolerate a guide truncated in the middle of a title.
        None => &block[content_start..],
    };
    text_content(inner).trim().to_string()
}

/// Text of a small XML fragment: CDATA sections are kept verbatim, markup and
/// comments are dropped, and entities are decoded.
fn text_content(fragment: &str) -> String {
    let mut out = String::new();
    let mut rest = fragment;
    loop {
        if let Some(idx) = rest.find("<![CDATA[") {
            out.push_str(&decode_entities(&strip_tags(&rest[..idx])));
            let after = &rest[idx + "<![CDATA[".len()..];
            match after.find("]]>") {
                Some(end) => {
                    out.push_str(&after[..end]);
                    rest = &after[end + 3..];
                }
                None => {
                    out.push_str(after);
                    break;
                }
            }
        } else {
            out.push_str(&decode_entities(&strip_tags(rest)));
            break;
        }
    }
    out
}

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

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

pub fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(idx) = rest.find('&') {
        out.push_str(&rest[..idx]);
        let tail = &rest[idx..];
        let Some(semi) = tail.find(';').filter(|semi| *semi <= 12) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let entity = &tail[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &tail[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUIDE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
        <!DOCTYPE tv SYSTEM "xmltv.dtd">
        <tv>
          <channel id="bbc1"><display-name>BBC One</display-name></channel>
          <programme start="20231108120000 +0100" stop="20231108130000 +0100" channel="bbc1">
            <title>Evening News &amp; Weather</title>
            <desc>Headlines &lt;live&gt;</desc>
          </programme>
          <programme start="20231108130000 +0100" stop="20231108140000 +0100" channel="bbc1">
            <title><![CDATA[Question Time]]></title>
          </programme>
          <programme start="20231108130000 +0100" channel="bbc2">
            <title>No stop time</title>
          </programme>
        </tv>"#;

    #[test]
    fn parses_programmes_and_entities() {
        let progs = parse(GUIDE).unwrap();
        assert_eq!(progs.len(), 3);
        assert_eq!(progs[0].channel_id, "bbc1");
        assert_eq!(progs[0].title, "Evening News & Weather");
        assert_eq!(progs[0].description, "Headlines <live>");
        assert_eq!(progs[0].start, civil_to_epoch_ms(2023, 11, 8, 11, 0, 0, 0));
        assert_eq!(progs[0].stop, civil_to_epoch_ms(2023, 11, 8, 12, 0, 0, 0));
        assert_eq!(progs[1].title, "Question Time");
        assert_eq!(progs[2].stop, progs[2].start + 30 * 60 * 1000);
    }

    #[test]
    fn parses_time_zones() {
        assert_eq!(parse_time("19700101000000"), 0);
        assert_eq!(parse_time("19700101010000 +0100"), 0);
        assert_eq!(parse_time("19700101000000 -0230"), 2 * 3_600_000 + 30 * 60_000);
        assert_eq!(parse_time(""), 0);
        assert_eq!(parse_time("garbage"), 0);
    }

    #[test]
    fn keeps_truncated_documents() {
        let truncated = r#"<tv><programme start="20231108120000" stop="20231108130000" channel="x"><title>Broken"#;
        let progs = parse(truncated).unwrap();
        assert_eq!(progs.len(), 1);
        assert_eq!(progs[0].title, "Broken");
    }

    #[test]
    fn rejects_non_xmltv() {
        assert!(parse("<html><body>hi</body></html>").is_err());
    }

    #[test]
    fn decodes_numeric_entities() {
        assert_eq!(decode_entities("A &#65; &#x42; &amp;"), "A A B &");
    }
}
