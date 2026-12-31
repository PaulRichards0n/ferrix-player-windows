//! Channel search: a case-insensitive substring match on the channel name or
//! its group.
//!
//! Kept in `core` so the browse list, the group counts and the unit tests all
//! use exactly the same rule.

use crate::core::Channel;

/// Longest query the UI accepts, so a stray paste cannot make every repaint
/// scan megabytes of text.
pub const MAX_QUERY_CHARS: usize = 64;

/// Trim and lower-case a query once per keystroke; the result is what
/// [`matches`] expects.
pub fn normalize(query: &str) -> String {
    query.trim().to_lowercase()
}

/// True when `channel` matches an already-normalised query. An empty query
/// matches everything, so callers can use the same code path with search off.
pub fn matches(channel: &Channel, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    channel.name.to_lowercase().contains(query)
        || channel.display_group().to_lowercase().contains(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(name: &str, group: &str) -> Channel {
        Channel {
            name: name.to_string(),
            group: group.to_string(),
            url: format!("http://example.com/{}", name),
            ..Channel::default()
        }
    }

    #[test]
    fn an_empty_query_matches_everything() {
        assert!(matches(&ch("BBC One", "News"), ""));
        assert!(matches(&ch("BBC One", "News"), &normalize("   ")));
    }

    #[test]
    fn matches_the_name_case_insensitively() {
        let channel = ch("BBC One HD", "News");
        assert!(matches(&channel, &normalize("bbc")));
        assert!(matches(&channel, &normalize("ONE")));
        assert!(matches(&channel, &normalize("  one hd ")));
        assert!(!matches(&channel, &normalize("two")));
    }

    #[test]
    fn matches_the_group_name() {
        let channel = ch("BBC One", "UK News");
        assert!(matches(&channel, &normalize("news")));
        // A channel with no group falls back to "Ungrouped".
        assert!(matches(&ch("BBC One", ""), &normalize("ungrouped")));
    }

    #[test]
    fn does_not_match_the_stream_url() {
        let channel = ch("BBC One", "News");
        assert!(!matches(&channel, &normalize("example.com")));
    }

    #[test]
    fn folds_non_ascii_case() {
        let channel = ch("Café Sport", "Événements");
        assert!(matches(&channel, &normalize("CAFÉ")));
        assert!(matches(&channel, &normalize("événements")));
    }
}
