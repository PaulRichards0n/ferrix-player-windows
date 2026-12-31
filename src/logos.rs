//! Channel-logo cache: lazy downloads, decoded images and the monogram fallback.
//!
//! Only logos for channels that actually reach the screen are fetched, at most
//! a few at a time, and every download lands in the app's cache folder so a
//! restart reuses it. Anything that fails (no URL, dead host, not an image)
//! is remembered for the session and the row keeps its monogram tile.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::HWND;

use crate::core::logo;
use crate::image::{self, Image};
use crate::tasks;

/// How many downloads may run at once. Enough to fill a screen quickly without
/// opening a connection per visible row.
const MAX_IN_FLIGHT: usize = 4;

/// Decoded bitmaps held in memory. The files stay on disk, so dropping the
/// decoded set only costs a re-decode.
const MAX_IMAGES: usize = 256;

pub struct Logos {
    hwnd: HWND,
    cache_dir: PathBuf,
    images: HashMap<String, Image>,
    /// URLs that failed in this session; not retried on every repaint.
    failed: HashSet<String>,
    /// URLs queued or downloading right now.
    pending: HashSet<String>,
    queue: VecDeque<String>,
    in_flight: usize,
}

impl Logos {
    pub fn new(hwnd: HWND, data_dir: &Path) -> Logos {
        Logos {
            hwnd,
            cache_dir: data_dir.join("cache").join("logos"),
            images: HashMap::new(),
            failed: HashSet::new(),
            pending: HashSet::new(),
            queue: VecDeque::new(),
            in_flight: 0,
        }
    }

    fn cache_path(&self, url: &str) -> PathBuf {
        self.cache_dir.join(logo::cache_name(url))
    }

    /// An already-decoded logo, if there is one. No side effects, so it is safe
    /// to call while painting.
    pub fn peek(&self, url: &str) -> Option<&Image> {
        if url.is_empty() {
            return None;
        }
        self.images.get(url)
    }

    /// Ask for a logo the row needs: decode it from the cache when the file is
    /// already there, otherwise queue a download. Cheap and idempotent, so
    /// calling it for every painted row is fine.
    pub fn request(&mut self, url: &str) {
        if url.is_empty()
            || !logo::is_supported(url)
            || self.images.contains_key(url)
            || self.failed.contains(url)
            || self.pending.contains(url)
        {
            return;
        }
        let path = self.cache_path(url);
        if path.is_file() {
            match image::load_image(&path) {
                Ok(image) => self.remember(url, image),
                // A truncated or non-image file: drop it rather than keep
                // decoding garbage on every paint.
                Err(_) => {
                    let _ = std::fs::remove_file(&path);
                    self.failed.insert(url.to_string());
                }
            }
            return;
        }
        // Not remembered as "seen" beyond `pending`: once the image is evicted
        // from memory it can be decoded from the cache file again.
        self.pending.insert(url.to_string());
        self.queue.push_back(url.to_string());
        self.pump();
    }

    fn remember(&mut self, url: &str, image: Image) {
        if self.images.len() >= MAX_IMAGES {
            self.images.clear();
        }
        self.images.insert(url.to_string(), image);
    }

    fn pump(&mut self) {
        while self.in_flight < MAX_IN_FLIGHT {
            let Some(url) = self.queue.pop_front() else {
                break;
            };
            let path = self.cache_path(&url);
            self.in_flight += 1;
            tasks::spawn_logo(self.hwnd, url, path);
        }
    }

    /// A download finished: decode it on the UI thread, or drop the file when
    /// the server sent something that is not an image, then start the next
    /// queued download.
    pub fn finish(&mut self, url: String, ok: bool) {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.pending.remove(&url);
        if ok {
            let path = self.cache_path(&url);
            if let Ok(image) = image::load_image(&path) {
                self.remember(&url, image);
            } else {
                let _ = std::fs::remove_file(&path);
                self.failed.insert(url);
            }
        } else {
            self.failed.insert(url);
        }
        self.pump();
    }
}
