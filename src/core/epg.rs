//! XMLTV programme index with the same matching rules as the Android app:
//! XMLTV id first, then channel display name, then a normalised name.

use std::collections::HashMap;

use crate::core::{Channel, Programme};

#[derive(Clone, Debug, Default)]
pub struct Epg {
    by_channel: HashMap<String, Vec<Programme>>,
    size: usize,
}

impl Epg {
    pub fn new() -> Epg {
        Epg::default()
    }

    pub fn add(&mut self, p: Programme) {
        let key = norm(&p.channel_id);
        if key.is_empty() {
            return;
        }
        self.by_channel.entry(key).or_default().push(p);
        self.size += 1;
    }

    pub fn add_all(&mut self, programmes: Vec<Programme>) {
        for p in programmes {
            self.add(p);
        }
        self.sort();
    }

    pub fn from(programmes: Vec<Programme>) -> Epg {
        let mut epg = Epg::new();
        epg.add_all(programmes);
        epg
    }

    pub fn sort(&mut self) {
        for list in self.by_channel.values_mut() {
            list.sort_by_key(|p| p.start);
        }
    }

    pub fn len(&self) -> usize {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// Programmes for a channel: the XMLTV id first, then the channel name.
    /// Returns an empty slice when neither matches.
    pub fn for_channel(&self, channel: &Channel) -> &[Programme] {
        let mut key = norm(&channel.tvg_id);
        if let Some(list) = self.by_channel.get(&key) {
            if !list.is_empty() {
                return list;
            }
        }
        key = norm(&channel.name);
        if let Some(list) = self.by_channel.get(&key) {
            if !list.is_empty() {
                return list;
            }
        }
        &[]
    }

    pub fn current(&self, channel: &Channel, now_ms: i64) -> Option<&Programme> {
        self.for_channel(channel)
            .iter()
            .find(|p| p.covers(now_ms))
    }

    pub fn next(&self, channel: &Channel, now_ms: i64) -> Option<&Programme> {
        self.for_channel(channel)
            .iter()
            .find(|p| p.start > now_ms)
    }

    pub fn now_next(&self, channel: &Channel, now_ms: i64) -> String {
        let now = self.current(channel, now_ms);
        let next = self.next(channel, now_ms);
        if now.is_none() && next.is_none() {
            return String::new();
        }
        let mut out = String::new();
        if let Some(p) = now {
            out.push_str("Now: ");
            out.push_str(&p.title);
        }
        if let Some(p) = next {
            if !out.is_empty() {
                out.push_str("  \u{00b7}  ");
            }
            out.push_str("Next: ");
            out.push_str(&p.title);
        }
        out
    }

    /// Programmes for a channel, sorted by start (empty when unknown).
    pub fn programmes(&self, channel: &Channel) -> Vec<Programme> {
        self.for_channel(channel).to_vec()
    }
}

pub fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(id: &str, name: &str) -> Channel {
        Channel {
            tvg_id: id.to_string(),
            name: name.to_string(),
            ..Channel::default()
        }
    }

    fn prog(id: &str, title: &str, start: i64, stop: i64) -> Programme {
        Programme {
            channel_id: id.to_string(),
            title: title.to_string(),
            start,
            stop,
            ..Programme::default()
        }
    }

    #[test]
    fn matches_by_id_then_name() {
        let mut epg = Epg::new();
        epg.add_all(vec![
            prog("bbc1", "News", 1000, 2000),
            prog("bbctwo", "Film", 1500, 2500),
        ]);
        let by_id = ch("BBC1", "Whatever");
        assert_eq!(epg.current(&by_id, 1200).unwrap().title, "News");
        let by_name = ch("", "BBC Two");
        assert_eq!(epg.current(&by_name, 1600).unwrap().title, "Film");
        assert!(epg.current(&ch("", "Unknown"), 1600).is_none());
    }

    #[test]
    fn now_next_text() {
        let mut epg = Epg::new();
        epg.add_all(vec![
            prog("x", "Now Show", 1000, 2000),
            prog("x", "Next Show", 2000, 3000),
        ]);
        let c = ch("x", "X");
        assert_eq!(epg.now_next(&c, 1500), "Now: Now Show  \u{00b7}  Next: Next Show");
        assert_eq!(epg.now_next(&c, 500), "Next: Now Show");
        assert_eq!(epg.now_next(&c, 5000), "");
    }

    #[test]
    fn ignores_programmes_without_channel() {
        let mut epg = Epg::new();
        epg.add(prog("", "Nothing", 0, 10));
        assert!(epg.is_empty());
    }

    #[test]
    fn sorts_by_start() {
        let mut epg = Epg::new();
        epg.add_all(vec![prog("x", "B", 2000, 3000), prog("x", "A", 1000, 2000)]);
        let c = ch("x", "X");
        let list = epg.programmes(&c);
        assert_eq!(list[0].title, "A");
        assert_eq!(list[1].title, "B");
    }

    #[test]
    fn normalises_non_ascii_names() {
        let mut epg = Epg::new();
        epg.add_all(vec![prog("Café TV", "Show", 0, 100)]);
        let c = ch("", "CAFÉ-Tv");
        assert_eq!(epg.current(&c, 50).unwrap().title, "Show");
    }
}
