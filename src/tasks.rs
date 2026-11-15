//! Background work: playlist import, Xtream login, XMLTV download.
//!
//! Worker threads only build owned data and post it back to the UI thread, so
//! the window never blocks on the network.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::app::WM_TASK;
use crate::core::{self, Channel, Source};
use crate::net;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

pub enum Task {
    Imported {
        source: Source,
        channels: Vec<Channel>,
    },
    Xtream {
        source: Source,
        channels: Vec<Channel>,
        summary: String,
    },
    Epg {
        programmes: Vec<core::Programme>,
        url: String,
    },
    Failed {
        context: String,
        message: String,
    },
}

static QUEUE: Mutex<Vec<Task>> = Mutex::new(Vec::new());

pub fn drain() -> Vec<Task> {
    QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
}

fn post(hwnd: isize, task: Task) {
    if let Ok(mut queue) = QUEUE.lock() {
        queue.push(task);
    }
    unsafe {
        PostMessageW(hwnd as HWND, WM_TASK, 0, 0);
    }
}

pub fn spawn_import(hwnd: HWND, path: PathBuf) {
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) => {
                post(
                    target,
                    Task::Failed {
                        context: "Import".to_string(),
                        message: format!("Cannot read {}: {e}", path.display()),
                    },
                );
                return;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        match core::m3u::parse(&text) {
            Ok(channels) => {
                let name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Playlist".to_string());
                let source = Source {
                    id: format!("src-{}", core::now_ms()),
                    name,
                    kind: Source::KIND_M3U.to_string(),
                    ..Source::default()
                };
                post(target, Task::Imported { source, channels });
            }
            Err(e) => post(
                target,
                Task::Failed {
                    context: "Import".to_string(),
                    message: e,
                },
            ),
        }
    });
}

pub fn spawn_xtream(hwnd: HWND, host: String, user: String, pass: String, data_dir: PathBuf) {
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let data_dir = data_dir;
        let api = core::xtream::api_url(&host, &user, &pass, "");
        let account = match net::fetch_text(&api, &data_dir) {
            Ok(text) => text,
            Err(e) => {
                post(
                    target,
                    Task::Failed {
                        context: "Xtream".to_string(),
                        message: e,
                    },
                );
                return;
            }
        };
        if !core::xtream::is_active(&account) {
            post(
                target,
                Task::Failed {
                    context: "Xtream".to_string(),
                    message: "The server rejected the account (not active)".to_string(),
                },
            );
            return;
        }
        let categories_url = core::xtream::api_url(&host, &user, &pass, "get_live_categories");
        let streams_url = core::xtream::api_url(&host, &user, &pass, "get_live_streams");
        let categories_text = match net::fetch_text(&categories_url, &data_dir) {
            Ok(text) => text,
            Err(e) => {
                post(
                    target,
                    Task::Failed {
                        context: "Xtream".to_string(),
                        message: format!("Categories: {e}"),
                    },
                );
                return;
            }
        };
        let streams_text = match net::fetch_text(&streams_url, &data_dir) {
            Ok(text) => text,
            Err(e) => {
                post(
                    target,
                    Task::Failed {
                        context: "Xtream".to_string(),
                        message: format!("Streams: {e}"),
                    },
                );
                return;
            }
        };
        let categories = core::xtream::parse_categories(&categories_text);
        let channels = core::xtream::parse_streams(&streams_text, &categories, &host, &user, &pass);
        if channels.is_empty() {
            post(
                target,
                Task::Failed {
                    context: "Xtream".to_string(),
                    message: "The server returned no live streams".to_string(),
                },
            );
            return;
        }
        let name = format!("Xtream \u{00b7} {}", core::xtream::normalize_host(&host));
        let source = Source {
            id: format!("xtream-{}", core::now_ms()),
            name,
            kind: Source::KIND_XTREAM.to_string(),
            host,
            username: user,
            password: pass,
        };
        let summary = core::xtream::account_summary(&account);
        post(
            target,
            Task::Xtream {
                source,
                channels,
                summary,
            },
        );
    });
}

pub fn spawn_epg(hwnd: HWND, url: String, data_dir: PathBuf) {
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let text = match net::load_text(&url, &data_dir) {
            Ok(text) => text,
            Err(e) => {
                post(
                    target,
                    Task::Failed {
                        context: "guide".to_string(),
                        message: e,
                    },
                );
                return;
            }
        };
        match core::xmltv::parse(&text) {
            Ok(programmes) => post(target, Task::Epg { programmes, url }),
            Err(e) => post(
                target,
                Task::Failed {
                    context: "guide".to_string(),
                    message: e,
                },
            ),
        }
    });
}

