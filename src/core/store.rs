//! Persistent application state (sources, cached channels, favourites, settings)
//! and the XMLTV cache, stored as small JSON files in the app data directory.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as FmtWrite;
use std::fs;
use std::io::{BufWriter, Write as IoWrite};
use std::path::{Path, PathBuf};

use crate::core::json::{self, Json};
use crate::core::{Channel, Programme, Source};

pub const PLAYER_EMBEDDED: &str = "embedded";
pub const PLAYER_EXTERNAL: &str = "external";
const EPG_TTL_MS: i64 = 12 * 60 * 60 * 1000;

#[derive(Debug)]
pub struct Store {
    pub data_dir: PathBuf,
    pub sources: Vec<Source>,
    pub channels: HashMap<String, Vec<Channel>>,
    pub favourites: HashSet<String>,
    pub epg_url: String,
    pub player_mode: String,
    pub vlc_path: String,
    pub epg_stamp: i64,
    pub last_source: String,
    pub preview_muted: bool,
    /// Browse panel widths in logical pixels; 0 means "use the default".
    pub groups_width: i32,
    pub preview_width: i32,
    /// Folder whose media files are shown in the Local files group.
    pub local_dir: String,
    last_error: Option<String>,
}

impl Store {
    pub fn new(data_dir: impl Into<PathBuf>) -> Store {
        let data_dir = data_dir.into();
        let mut store = Store {
            data_dir,
            sources: Vec::new(),
            channels: HashMap::new(),
            favourites: HashSet::new(),
            epg_url: String::new(),
            player_mode: PLAYER_EMBEDDED.to_string(),
            vlc_path: String::new(),
            epg_stamp: 0,
            last_source: String::new(),
            preview_muted: true,
            groups_width: 0,
            preview_width: 0,
            local_dir: String::new(),
            last_error: None,
        };
        store.load();
        store
    }

    pub fn path(&self) -> PathBuf {
        self.data_dir.join("store.json")
    }

    pub fn epg_cache_path(&self) -> PathBuf {
        self.data_dir.join("epg_cache.json")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.data_dir.join("cache")
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    pub fn load(&mut self) {
        self.sources.clear();
        self.channels.clear();
        self.favourites.clear();
        self.epg_url.clear();
        self.player_mode = PLAYER_EMBEDDED.to_string();
        self.vlc_path.clear();
        self.epg_stamp = 0;
        self.last_source.clear();
        self.preview_muted = true;
        self.groups_width = 0;
        self.preview_width = 0;
        self.local_dir.clear();
        self.last_error = None;
        let path = self.path();
        let Ok(bytes) = fs::read(&path) else {
            return;
        };
        let text = String::from_utf8_lossy(&bytes);
        let root = match json::parse(&text) {
            Ok(v) => v,
            Err(e) => {
                // Keep the unreadable file: the next save would otherwise
                // replace it with an empty store and lose every source.
                let backup = path.with_extension("json.corrupt");
                let saved = fs::copy(&path, &backup).is_ok();
                self.last_error = Some(if saved {
                    format!(
                        "Could not read state: {e} (kept a copy as {})",
                        backup.display()
                    )
                } else {
                    format!("Could not read state: {e}")
                });
                return;
            }
        };
        if let Some(items) = root.get("sources").and_then(Json::as_array) {
            for item in items {
                let source = Source {
                    id: json::field_str(item, "id"),
                    name: json::field_str(item, "name"),
                    kind: {
                        let kind = json::field_str(item, "type");
                        if kind.is_empty() {
                            Source::KIND_M3U.to_string()
                        } else {
                            kind
                        }
                    },
                    host: json::field_str(item, "host"),
                    username: json::field_str(item, "user"),
                    password: json::field_str(item, "pass"),
                };
                if !source.id.is_empty() {
                    self.sources.push(source);
                }
            }
        }
        if let Some(Json::Obj(entries)) = root.get("channels") {
            for (source_id, value) in entries {
                let mut list = Vec::new();
                if let Some(items) = value.as_array() {
                    for item in items {
                        list.push(Channel {
                            tvg_id: json::field_str(item, "id"),
                            name: json::field_str(item, "name"),
                            logo: json::field_str(item, "logo"),
                            group: json::field_str(item, "group"),
                            url: json::field_str(item, "url"),
                            number: json::field_i64(item, "num"),
                        });
                    }
                }
                self.channels.insert(source_id.clone(), list);
            }
        }
        if let Some(items) = root.get("favourites").and_then(Json::as_array) {
            for item in items {
                if let Some(s) = item.as_str() {
                    self.favourites.insert(s.to_string());
                }
            }
        }
        self.epg_url = json::field_str(&root, "epg_url");
        self.player_mode = {
            let mode = json::field_str(&root, "player");
            if mode == PLAYER_EXTERNAL {
                PLAYER_EXTERNAL.to_string()
            } else {
                PLAYER_EMBEDDED.to_string()
            }
        };
        self.vlc_path = json::field_str(&root, "vlc");
        self.epg_stamp = json::field_i64(&root, "epg_stamp");
        self.last_source = json::field_str(&root, "last_source");
        self.preview_muted = root
            .get("preview_mute")
            .and_then(Json::as_bool)
            .unwrap_or(true);
        self.groups_width = json::field_i64(&root, "groups_w") as i32;
        self.preview_width = json::field_i64(&root, "preview_w") as i32;
        self.local_dir = json::field_str(&root, "local_dir");
    }

    pub fn save(&mut self) -> Result<(), String> {
        fs::create_dir_all(&self.data_dir)
            .map_err(|e| format!("Cannot create {}: {e}", self.data_dir.display()))?;
        let sources = Json::Arr(
            self.sources
                .iter()
                .map(|s| {
                    let mut entries = vec![
                        ("id", Json::str(&s.id)),
                        ("name", Json::str(&s.name)),
                        ("type", Json::str(&s.kind)),
                    ];
                    if s.is_xtream() {
                        entries.push(("host", Json::str(&s.host)));
                        entries.push(("user", Json::str(&s.username)));
                        entries.push(("pass", Json::str(&s.password)));
                    }
                    Json::Obj(
                        entries
                            .into_iter()
                            .map(|(k, v)| (k.to_string(), v))
                            .collect(),
                    )
                })
                .collect(),
        );
        let mut channel_entries = Vec::new();
        for (source_id, list) in &self.channels {
            let items = list
                .iter()
                .map(|c| {
                    let mut entries = vec![
                        ("id", Json::str(&c.tvg_id)),
                        ("name", Json::str(&c.name)),
                        ("logo", Json::str(&c.logo)),
                        ("group", Json::str(&c.group)),
                        ("url", Json::str(&c.url)),
                    ];
                    if c.number != 0 {
                        entries.push(("num", Json::Num(c.number as f64)));
                    }
                    Json::Obj(
                        entries
                            .into_iter()
                            .map(|(k, v)| (k.to_string(), v))
                            .collect(),
                    )
                })
                .collect();
            channel_entries.push((source_id.clone(), Json::Arr(items)));
        }
        let root = Json::obj(vec![
            ("sources", sources),
            ("channels", Json::Obj(channel_entries)),
            (
                "favourites",
                Json::Arr(self.favourites.iter().cloned().map(Json::Str).collect()),
            ),
            ("epg_url", Json::str(&self.epg_url)),
            ("player", Json::str(&self.player_mode)),
            ("vlc", Json::str(&self.vlc_path)),
            ("epg_stamp", Json::Num(self.epg_stamp as f64)),
            ("last_source", Json::str(&self.last_source)),
            ("preview_mute", Json::Bool(self.preview_muted)),
            ("groups_w", Json::Num(self.groups_width as f64)),
            ("preview_w", Json::Num(self.preview_width as f64)),
            ("local_dir", Json::str(&self.local_dir)),
        ]);
        write_atomic(&self.path(), &json::stringify(&root))
    }

    /// Human-readable copy of every Xtream account, for the user's records.
    /// The password is intentionally included: this is the requested plain-text
    /// export, and the file lives beside the app's own settings.
    pub fn xtream_logins_text(&self) -> String {
        self.xtream_logins_text_with(None)
    }

    /// Include the most recent login attempt even if the server has not answered
    /// yet (or rejected it). That way the details are on disk from the moment the
    /// user presses OK, not only after a successful handshake.
    pub fn xtream_logins_text_with(&self, attempt: Option<&(String, String, String)>) -> String {
        fn one_line(value: &str) -> String {
            value.replace('\r', " ").replace('\n', " ")
        }
        let mut out = String::from(
            "# Ferrix Player - Xtream Codes login details\n\
             # Stored as plain text. Keep this file private.\n\
             # The app also keeps these settings in store.json.\n\n",
        );
        let mut count = 0;
        for source in self.sources.iter().filter(|source| source.is_xtream()) {
            count += 1;
            out.push_str(&format!(
                "[xtream {count}]\nname={}\nserver={}\nusername={}\npassword={}\nid={}\n\n",
                one_line(&source.name),
                one_line(&source.host),
                one_line(&source.username),
                one_line(&source.password),
                one_line(&source.id),
            ));
        }
        if let Some((host, user, pass)) = attempt {
            let already_saved = self.sources.iter().any(|source| {
                source.is_xtream()
                    && source.host.trim() == host.trim()
                    && source.username.trim() == user.trim()
                    && source.password == *pass
            });
            if !already_saved {
                out.push_str(&format!(
                    "[xtream unconfirmed]\nserver={}\nusername={}\npassword={}\n\
                     # Login had not completed when this file was written.\n\n",
                    one_line(host),
                    one_line(user),
                    one_line(pass),
                ));
                count += 1;
            }
        }
        if count == 0 {
            out.push_str("# No Xtream logins saved yet.\n");
        }
        out
    }

    pub fn xtream_logins_path(&self) -> PathBuf {
        self.data_dir.join("xtream-logins.txt")
    }

    pub fn save_xtream_logins(&self) -> Result<PathBuf, String> {
        self.save_xtream_logins_with(None)
    }

    pub fn save_xtream_logins_with(
        &self,
        attempt: Option<&(String, String, String)>,
    ) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.data_dir)
            .map_err(|e| format!("Cannot create {}: {e}", self.data_dir.display()))?;
        let path = self.xtream_logins_path();
        // Atomic replace: a crash mid-write must not truncate the only copy of
        // the saved login details.
        write_atomic(&path, &self.xtream_logins_text_with(attempt))?;
        Ok(path)
    }

    pub fn source(&self, id: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.id == id)
    }

    pub fn channels(&self, source_id: &str) -> &[Channel] {
        self.channels
            .get(source_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn channel_count(&self, source_id: &str) -> usize {
        self.channels.get(source_id).map(|v| v.len()).unwrap_or(0)
    }

    pub fn add_source(&mut self, source: Source, channels: Vec<Channel>) {
        self.sources.retain(|s| s.id != source.id);
        self.channels.insert(source.id.clone(), channels);
        self.sources.push(source);
    }

    pub fn remove_source(&mut self, id: &str) {
        self.sources.retain(|s| s.id != id);
        self.channels.remove(id);
        self.favourites.retain(|k| !k.starts_with(&format!("{id}|")));
        if self.last_source == id {
            self.last_source.clear();
        }
    }

    pub fn favourite_key(source_id: &str, channel: &Channel) -> String {
        format!(
            "{source_id}|{}",
            if channel.url.is_empty() {
                &channel.name
            } else {
                &channel.url
            }
        )
    }

    pub fn is_favourite(&self, source_id: &str, channel: &Channel) -> bool {
        self.favourites
            .contains(&Store::favourite_key(source_id, channel))
    }

    pub fn toggle_favourite(&mut self, source_id: &str, channel: &Channel) -> bool {
        let key = Store::favourite_key(source_id, channel);
        if self.favourites.remove(&key) {
            false
        } else {
            self.favourites.insert(key);
            true
        }
    }

    pub fn save_epg_cache(&self, programmes: &[Programme]) -> Result<(), String> {
        save_epg_cache_at(&self.data_dir, programmes)
    }

    pub fn load_epg_cache(&self) -> Vec<Programme> {
        load_epg_cache_at(&self.data_dir)
    }

    pub fn epg_is_fresh(&self) -> bool {
        // A timestamp in the future (clock moved backwards, or a damaged
        // store) must not make the guide look fresh forever.
        let elapsed = crate::core::now_ms() - self.epg_stamp;
        self.epg_stamp > 0 && (0..EPG_TTL_MS).contains(&elapsed)
    }
}

fn programme_from_json(item: &Json) -> Programme {
    Programme {
        channel_id: json::field_str(item, "c"),
        title: json::field_str(item, "t"),
        description: json::field_str(item, "d"),
        start: json::field_i64(item, "s"),
        stop: json::field_i64(item, "e"),
    }
}

/// Stream the guide cache to disk instead of first building a giant JSON tree
/// and one giant String (large guides are tens of megabytes).
pub fn save_epg_cache_at(data_dir: &Path, programmes: &[Programme]) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("Cannot create data directory: {e}"))?;
    let path = data_dir.join("epg_cache.json");
    let tmp = path.with_extension("json.tmp");
    let result = (|| -> Result<(), String> {
        let file = fs::File::create(&tmp)
            .map_err(|e| format!("Cannot write {}: {e}", tmp.display()))?;
        let mut writer = BufWriter::new(file);
        let write_err = |e: std::io::Error| format!("Cannot write {}: {e}", tmp.display());
        writer.write_all(b"[").map_err(write_err)?;
        let mut item = String::new();
        for (index, p) in programmes.iter().enumerate() {
            if index > 0 {
                writer.write_all(b",").map_err(write_err)?;
            }
            item.clear();
            item.push_str("{\"c\":");
            json::push_escaped(&mut item, &p.channel_id);
            item.push_str(",\"t\":");
            json::push_escaped(&mut item, &p.title);
            item.push_str(",\"d\":");
            json::push_escaped(&mut item, &p.description);
            let _ = write!(item, ",\"s\":{},\"e\":{}}}", p.start, p.stop);
            writer.write_all(item.as_bytes()).map_err(write_err)?;
        }
        writer.write_all(b"]").map_err(write_err)?;
        writer.flush().map_err(write_err)?;
        Ok(())
    })();
    match result {
        Ok(()) => replace_file(&tmp, &path),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Read the guide cache one programme object at a time, so a huge cache does
/// not need a full JSON tree in memory. A truncated tail keeps the entries
/// before the damage.
pub fn load_epg_cache_at(data_dir: &Path) -> Vec<Programme> {
    let path = data_dir.join("epg_cache.json");
    let Ok(bytes) = fs::read(&path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'[' {
        return out;
    }
    i += 1;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b']' => break,
            b',' => {
                i += 1;
                continue;
            }
            b'{' => {
                let start = i;
                let mut depth = 0i32;
                let mut in_string = false;
                let mut escaped = false;
                let mut closed = false;
                while i < bytes.len() {
                    let c = bytes[i];
                    if in_string {
                        if escaped {
                            escaped = false;
                        } else if c == b'\\' {
                            escaped = true;
                        } else if c == b'"' {
                            in_string = false;
                        }
                    } else {
                        match c {
                            b'"' => in_string = true,
                            b'{' => depth += 1,
                            b'}' => {
                                depth -= 1;
                                if depth == 0 {
                                    i += 1;
                                    closed = true;
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    i += 1;
                }
                if !closed {
                    break;
                }
                if let Ok(item) = json::parse(&text[start..i]) {
                    out.push(programme_from_json(&item));
                }
            }
            _ => break,
        }
    }
    out
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text.as_bytes()).map_err(|e| format!("Cannot write {}: {e}", tmp.display()))?;
    replace_file(&tmp, path).inspect_err(|_| {
        // The old file is still intact; only the scratch copy is discarded.
        let _ = fs::remove_file(&tmp);
    })
}

/// Replace `dest` with `tmp` in a single step.
///
/// Deleting the destination first and then renaming left a window where the
/// settings or the guide cache did not exist at all, and a failed rename lost
/// them for good. `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING` swaps the
/// files atomically, so an interrupted write keeps the previous version.
#[cfg(windows)]
fn replace_file(tmp: &Path, dest: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let wide = |path: &Path| -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let (from, to) = (wide(tmp), wide(dest));
    let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
        let code = unsafe { GetLastError() };
        return Err(format!(
            "Cannot replace {} (Windows error {code})",
            dest.display()
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(tmp: &Path, dest: &Path) -> Result<(), String> {
    fs::rename(tmp, dest).map_err(|e| format!("Cannot replace {}: {e}", dest.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ferrix-test-{tag}-{unique}"));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn store_roundtrip() {
        let dir = temp_dir("store");
        let mut store = Store::new(&dir);
        assert!(store.sources.is_empty());
        let source = Source {
            id: "src1".into(),
            name: "test".into(),
            kind: Source::KIND_M3U.into(),
            ..Source::default()
        };
        let channels = vec![
            Channel {
                name: "BBC One".into(),
                url: "http://x/1".into(),
                group: "News".into(),
                ..Channel::default()
            },
            Channel {
                name: "BBC Two".into(),
                url: "http://x/2".into(),
                ..Channel::default()
            },
        ];
        store.add_source(source, channels);
        store.epg_url = "http://x/epg.xml".into();
        store.player_mode = PLAYER_EXTERNAL.into();
        store.epg_stamp = 12345;
        store.last_source = "src1".into();
        store.groups_width = 210;
        store.preview_width = 430;
        store.local_dir = "C:\\Movies".into();
        store.preview_muted = false;
        let first = store.channels("src1")[0].clone();
        assert!(store.toggle_favourite("src1", &first));
        store.save().unwrap();

        let mut loaded = Store::new(&dir);
        assert_eq!(loaded.sources.len(), 1);
        assert_eq!(loaded.sources[0].name, "test");
        assert_eq!(loaded.channels("src1").len(), 2);
        assert!(loaded.is_favourite("src1", &loaded.channels("src1")[0]));
        assert_eq!(loaded.epg_url, "http://x/epg.xml");
        assert_eq!(loaded.player_mode, PLAYER_EXTERNAL);
        assert_eq!(loaded.epg_stamp, 12345);
        assert_eq!(loaded.last_source, "src1");
        assert_eq!(loaded.groups_width, 210);
        assert_eq!(loaded.preview_width, 430);
        assert_eq!(loaded.local_dir, "C:\\Movies");
        assert!(!loaded.preview_muted);

        loaded.remove_source("src1");
        assert!(loaded.channels("src1").is_empty());
        assert!(loaded.favourites.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn xtream_logins_text_and_file() {
        let dir = temp_dir("xtream-logins");
        let mut store = Store::new(&dir);
        store.add_source(
            Source {
                id: "x1".into(),
                name: "Alpha TV".into(),
                kind: Source::KIND_XTREAM.into(),
                host: "http://example.test:8080".into(),
                username: "alice".into(),
                password: "s3cret\nline2".into(),
            },
            Vec::new(),
        );
        store.add_source(
            Source {
                id: "m1".into(),
                name: "Plain M3U".into(),
                kind: Source::KIND_M3U.into(),
                ..Source::default()
            },
            Vec::new(),
        );
        let text = store.xtream_logins_text();
        assert!(text.contains("server=http://example.test:8080"));
        assert!(text.contains("username=alice"));
        assert!(text.contains("password=s3cret line2"));
        assert!(text.contains("id=x1"));
        assert!(!text.contains("id=m1"));
        assert!(text.lines().count() > 5);
        let path = store.save_xtream_logins().unwrap();
        assert_eq!(path.file_name().unwrap(), "xtream-logins.txt");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xtream_attempt_is_recorded_until_confirmed() {
        let dir = temp_dir("xtream-attempt");
        let store = Store::new(&dir);
        let attempt = (
            "http://attempt.test:8080".to_string(),
            "bob".to_string(),
            "hunter2".to_string(),
        );
        let text = store.xtream_logins_text_with(Some(&attempt));
        assert!(text.contains("[xtream unconfirmed]"));
        assert!(text.contains("server=http://attempt.test:8080"));
        assert!(text.contains("username=bob"));
        assert!(text.contains("password=hunter2"));

        let mut confirmed = Store::new(&dir);
        confirmed.add_source(
            Source {
                id: "x2".into(),
                name: "Attempt TV".into(),
                kind: Source::KIND_XTREAM.into(),
                host: "http://attempt.test:8080".into(),
                username: "bob".into(),
                password: "hunter2".into(),
            },
            Vec::new(),
        );
        let text = confirmed.xtream_logins_text_with(Some(&attempt));
        assert!(!text.contains("[xtream unconfirmed]"));
        assert!(text.contains("[xtream 1]"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn epg_cache_roundtrip() {
        let dir = temp_dir("epg");
        let store = Store::new(&dir);
        let programmes = vec![Programme {
            channel_id: "bbc1".into(),
            title: "News".into(),
            description: "Desc".into(),
            start: 1000,
            stop: 2000,
        }];
        store.save_epg_cache(&programmes).unwrap();
        let loaded = store.load_epg_cache();
        assert_eq!(loaded, programmes);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_over_an_existing_file_replaces_it() {
        let dir = temp_dir("replace");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("store.json");
        write_atomic(&path, "{\"v\":1}").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"v\":1}");
        // The second write has to overwrite the first one in place.
        write_atomic(&path, "{\"v\":2}").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"v\":2}");
        // No scratch file is left behind, and a stale one does not block a save.
        assert!(!dir.join("store.json.tmp").exists());
        fs::write(dir.join("store.json.tmp"), "stale").unwrap();
        write_atomic(&path, "{\"v\":3}").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"v\":3}");
        assert!(!dir.join("store.json.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_replace_keeps_the_previous_file() {
        let dir = temp_dir("replace-fail");
        fs::create_dir_all(&dir).unwrap();
        let good = dir.join("store.json");
        fs::write(&good, "{\"v\":1}").unwrap();
        // Replacing a directory with a file cannot succeed.
        let blocked = dir.join("blocked.json");
        fs::create_dir_all(&blocked).unwrap();
        assert!(write_atomic(&blocked, "{\"v\":2}").is_err());
        // The real settings file is untouched and no scratch file survives.
        assert_eq!(fs::read_to_string(&good).unwrap(), "{\"v\":1}");
        assert!(!blocked.with_extension("json.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_state_is_backed_up_before_it_can_be_overwritten() {
        let dir = temp_dir("corrupt");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("store.json");
        fs::write(&path, "{ this is not json").unwrap();
        let mut store = Store::new(&dir);
        let error = store.take_error().expect("load error should be reported");
        assert!(error.contains("Could not read state"));
        let backup = dir.join("store.json.corrupt");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "{ this is not json");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_guide_cache_keeps_the_entries_before_the_damage() {
        let dir = temp_dir("epg-truncated");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("epg_cache.json"),
            r#"[{"c":"a","t":"Title \"quoted\"","d":"Desc","s":1,"e":2},{"c":"b","t":"Broken"#,
        )
        .unwrap();
        let loaded = Store::new(&dir).load_epg_cache();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].channel_id, "a");
        assert_eq!(loaded[0].title, "Title \"quoted\"");
        assert_eq!(loaded[0].start, 1);
        assert_eq!(loaded[0].stop, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_future_guide_timestamp_is_not_fresh() {
        let dir = temp_dir("epg-future");
        let mut store = Store::new(&dir);
        store.epg_stamp = crate::core::now_ms() + 60_000;
        assert!(!store.epg_is_fresh());
        store.epg_stamp = crate::core::now_ms();
        assert!(store.epg_is_fresh());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn guide_cache_writes_special_characters_escaped() {
        let dir = temp_dir("epg-escape");
        let programmes = vec![Programme {
            channel_id: "c\"1".into(),
            title: "Line1\nLine2 \\ \u{00e9}".into(),
            description: "\u{0001}control".into(),
            start: 1,
            stop: 2,
        }];
        save_epg_cache_at(&dir, &programmes).unwrap();
        assert_eq!(load_epg_cache_at(&dir), programmes);
        let _ = fs::remove_dir_all(&dir);
    }
}
