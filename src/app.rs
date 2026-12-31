//! Application state, screens and Win32 message handling for Ferrix Player.

use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::core::store::{PLAYER_EMBEDDED, PLAYER_EXTERNAL};
use crate::core::{self, Channel, Epg, Programme, Source};
use crate::logos::Logos;
use crate::net;
use crate::player::{self, MediaPlayer, Vlc};
use crate::tasks::{self, Task};
use crate::ui::{self, Fonts};

pub const WM_TASK: u32 = WM_APP + 1;

const PREVIEW_DELAY_MS: u64 = 700;
const PREVIEW_TIMEOUT_SECS: u64 = 18;
const PREVIEW_VOLUME: i32 = 70;

#[derive(Clone)]
pub struct Startup {
    pub data_dir: PathBuf,
    pub playlist: Option<PathBuf>,
    pub epg: Option<String>,
    pub vlc: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Sources,
    Browse,
    Guide,
    Player,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pane {
    Groups,
    Channels,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ResizeTarget {
    Groups,
    Preview,
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Action {
    ImportM3u,
    Xtream,
    EpgDialog,
    TogglePlayerMode,
    LocateVlc,
    SourceRow(usize),
    Group(usize),
    Channel(usize),
    HeaderGuide,
    HeaderFavourites,
    HeaderSources,
    HeaderRefresh,
    HeaderBack,
    RetryPreview,
    RetryPlayer,
    OpenLoginsFile,
    Help,
    CloseHelp,
    ResizeGroups,
    ResizePreview,
    TogglePreviewMute,
    FocusSearch,
    ClearSearch,
    ChooseLocalFolder,
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum GroupFilter {
    All,
    Favourites,
    Local,
    Category(String),
}

struct Group {
    filter: GroupFilter,
    name: String,
    count: usize,
}

struct Hit {
    rect: RECT,
    action: Action,
}

#[derive(Clone, Debug)]
enum PreviewStatus {
    Idle,
    Connecting,
    Playing,
    Failed(String),
    NoVlc,
}

/// A render window that waits for its player to be released before it can be
/// destroyed. The window must outlive the video output inside it, and the
/// video output lives as long as the player does.
struct PendingVideo {
    hwnd: HWND,
    released: Arc<AtomicBool>,
    released_at: Option<Instant>,
}

pub struct App {
    pub hwnd: HWND,
    data_dir: PathBuf,
    store: crate::core::Store,
    epg: Epg,
    vlc: Option<Vlc>,
    vlc_error: String,
    fonts: Fonts,
    scale: f32,
    screen: Screen,
    /// Name of the playlist currently being imported (at most one at a time).
    importing: Option<String>,
    xtream_loading: bool,
    loading_epg: bool,
    /// A guide load was requested while another one was still running.
    epg_reload_pending: bool,
    /// Incremented whenever the guide URL changes, so an in-flight result for
    /// the old URL is ignored.
    epg_generation: u64,
    toast: Option<(String, Instant)>,

    // Sources
    source_cursor: usize,
    source_scroll: usize,
    xtream_attempt: Option<(String, String, String)>,

    // Browse
    current_source_id: Option<String>,
    channels: Vec<Channel>,
    /// Media files from the folder chosen for the Local group.
    local_files: Vec<Channel>,
    local_error: String,
    groups: Vec<Group>,
    group_index: usize,
    pane: Pane,
    group_cursor: usize,
    channel_cursor: usize,
    filtered: Vec<usize>,
    group_scroll: usize,
    channel_scroll: usize,
    /// Channel search: the query is session-only and filters the current group.
    search_text: String,
    search_focused: bool,

    // Channel logos (downloaded lazily, cached on disk).
    logos: Logos,

    // Guide
    guide_channel: Option<Channel>,
    guide_programmes: Vec<Programme>,
    guide_cursor: usize,
    guide_scroll: usize,

    // Preview
    preview_player: Option<MediaPlayer>,
    preview_url: String,
    preview_status: PreviewStatus,
    preview_due: Option<Instant>,
    preview_failed_url: String,
    preview_started: Option<Instant>,
    preview_rect: RECT,
    preview_visible: bool,

    // The window libVLC draws into. Every playback gets its own: libVLC
    // refuses to put a second video output into a window that the first one
    // still holds, and opens a window of its own when that happens.
    video_hwnd: HWND,
    /// Turns true once the player that owns `video_hwnd` is released.
    video_release: Option<Arc<AtomicBool>>,
    /// Windows of players that are still being released.
    pending_video: Vec<PendingVideo>,

    // Player (drawn inside the main window; no separate pop-up)
    player_player: Option<MediaPlayer>,
    player_channel: Option<Channel>,
    player_message: String,
    player_volume: i32,
    player_muted: bool,
    player_fullscreen: bool,
    player_saved_rect: RECT,
    player_saved_style: isize,
    external_child: Option<Child>,

    // Input
    hits: Vec<Hit>,
    hover: Option<Action>,
    last_click: Option<(Instant, Action)>,
    mouse_x: i32,
    hand_cursor: HCURSOR,
    size_cursor: HCURSOR,
    resize_drag: Option<ResizeTarget>,

    // Help overlay
    help_visible: bool,
    help_image: Option<crate::image::HelpImage>,
    help_error: String,
    help_paused_player: bool,

    now_ms: i64,
    last_minute: i64,
}

fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(std::ptr::null()) }
}

fn create_video_window(parent: HWND) -> HWND {
    let class = ui::wide("FerrixVideo");
    unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            ui::wide("").as_ptr(),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            parent,
            std::ptr::null_mut(),
            hinstance(),
            std::ptr::null_mut(),
        )
    }
}

/// Build the channel rows for the Local files group from a folder path.
fn local_channels_from_dir(dir: &str) -> Result<Vec<Channel>, String> {
    let dir = dir.trim();
    if dir.is_empty() {
        return Ok(Vec::new());
    }
    let root = std::path::Path::new(dir);
    let files = core::local::list_media_files(root)?;
    let folder_name = root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dir.to_string());
    Ok(files
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| path.to_string_lossy().to_string());
            Channel {
                name,
                group: folder_name.clone(),
                url: net::file_url_from_path(&path),
                ..Channel::default()
            }
        })
        .collect())
}

impl App {
    pub fn new(hwnd: HWND, startup: &Startup) -> App {

        let scale = ui::scale_for(hwnd).max(0.8);
        let fonts = Fonts::create(scale);
        let mut store = crate::core::Store::new(&startup.data_dir);
        if let Some(vlc) = &startup.vlc {
            store.vlc_path = vlc.clone();
        }
        if let Some(epg) = &startup.epg {
            store.epg_url = epg.clone();
        }
        let epg = Epg::from(store.load_epg_cache());
        let (local_files, local_error) = match local_channels_from_dir(&store.local_dir) {
            Ok(files) => (files, String::new()),
            Err(e) => {
                ui::log(&format!("Local folder: {e}"));
                (Vec::new(), e)
            }
        };
        let mut app = App {
            hwnd,
            data_dir: startup.data_dir.clone(),
            store,
            epg,
            vlc: None,
            vlc_error: String::new(),
            fonts,
            scale,
            screen: Screen::Sources,
            importing: None,
            xtream_loading: false,
            loading_epg: false,
            epg_reload_pending: false,
            epg_generation: 0,
            toast: None,
            source_cursor: 0,
            source_scroll: 0,
            xtream_attempt: None,
            current_source_id: None,
            channels: Vec::new(),
            local_files,
            local_error,
            groups: Vec::new(),
            group_index: 0,
            pane: Pane::Channels,
            group_cursor: 0,
            channel_cursor: 0,
            filtered: Vec::new(),
            group_scroll: 0,
            channel_scroll: 0,
            search_text: String::new(),
            search_focused: false,
            logos: Logos::new(hwnd, &startup.data_dir),
            guide_channel: None,
            guide_programmes: Vec::new(),
            guide_cursor: 0,
            guide_scroll: 0,
            preview_player: None,
            preview_url: String::new(),
            preview_status: PreviewStatus::Idle,
            preview_due: None,
            preview_failed_url: String::new(),
            preview_started: None,
            preview_rect: ui::rect(0, 0, 1, 1),
            preview_visible: false,
            video_hwnd: std::ptr::null_mut(),
            video_release: None,
            pending_video: Vec::new(),
            player_player: None,
            player_channel: None,
            player_message: String::new(),
            player_volume: 100,
            player_muted: false,
            player_fullscreen: false,
            player_saved_rect: ui::rect(0, 0, 0, 0),
            player_saved_style: 0,
            external_child: None,
            hits: Vec::new(),
            hover: None,
            last_click: None,
            mouse_x: 0,
            hand_cursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_HAND) },
            size_cursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_SIZEWE) },
            resize_drag: None,
            help_visible: false,
            help_image: None,
            help_error: String::new(),
            help_paused_player: false,
            now_ms: core::now_ms(),
            last_minute: core::now_ms() / 60_000,
        };

        app.load_vlc();
        ui::log(&format!(
            "App started: data_dir={} vlc={:?} sources={}",
            startup.data_dir.display(),
            app.vlc.as_ref().map(|v| v.version().to_string()),
            app.store.sources.len()
        ));

        if let Some(path) = &startup.playlist {
            // Import on a worker thread: reading and parsing a large playlist
            // here froze the window before its first paint.
            app.importing = Some(
                path.file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default(),
            );
            tasks::spawn_import(hwnd, path.clone());
        }
        if startup.epg.is_some() {
            app.persist();
            app.start_epg_load(true);
        }
        // Create the export on first use, and refresh it from confirmed accounts.
        // If there are no saved Xtream accounts, leave an existing file alone so
        // an `[xtream unconfirmed]` attempt survives a restart.
        if app.store.sources.iter().any(|source| source.is_xtream())
            || !app.store.xtream_logins_path().is_file()
        {
            app.save_xtream_logins();
        }
        if let Some(error) = app.store.take_error() {
            app.toast(error);
        }
        app.update_title();
        app
    }

    // ------------------------------------------------------------ lifecycle

    fn s(&self, value: f32) -> i32 {
        (value * self.scale).round() as i32
    }

    fn invalidate(&self) {
        unsafe {
            InvalidateRect(self.hwnd, std::ptr::null(), 0);
        }
    }

    fn persist(&mut self) {
        if let Err(e) = self.store.save() {
            self.toast(format!("Could not save settings: {e}"));
        }
    }

    fn set_title(&self) {
        let title = match self.screen {
            Screen::Sources => "Ferrix Player".to_string(),
            Screen::Browse => format!(
                "Ferrix Player - {}",
                self.current_source()
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| "Channels".to_string())
            ),
            Screen::Guide => format!(
                "Ferrix Player - Guide{}",
                self.guide_channel
                    .as_ref()
                    .map(|c| format!(" - {}", c.name))
                    .unwrap_or_default()
            ),
            Screen::Player => format!(
                "Ferrix Player - {}",
                self.player_channel
                    .as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "Player".to_string())
            ),
        };
        let w = ui::wide(&title);
        unsafe {
            SetWindowTextW(self.hwnd, w.as_ptr());
        }
    }

    fn update_title(&self) {
        self.set_title();
    }

    fn current_source(&self) -> Option<&Source> {
        self.current_source_id.as_deref().and_then(|id| self.store.source(id))
    }

    fn selected_channel(&self) -> Option<&Channel> {
        if self.channel_cursor >= self.filtered.len() {
            return None;
        }
        let index = self.filtered[self.channel_cursor];
        if self.viewing_local() {
            self.local_files.get(index)
        } else {
            self.channels.get(index)
        }
    }

    pub fn shutdown(&mut self) {
        ui::log("Shutdown");
        self.stop_external();
        self.stop_preview();
        if let Some(player) = self.player_player.take() {
            self.retire_video(player);
        }
        self.player_channel = None;
        // The libVLC instance must outlive its players.
        if !player::retire_drain(std::time::Duration::from_secs(3)) {
            ui::log("Some libVLC players were still stopping at shutdown");
        }
        self.vlc = None;
        for pending in self.pending_video.drain(..) {
            // Destroy only windows whose player has let go of them; an
            // unreleased render window is left to process exit instead of
            // being pulled out from under libVLC.
            if pending.released.load(Ordering::SeqCst) {
                unsafe {
                    DestroyWindow(pending.hwnd);
                }
            }
        }
        if let Err(e) = self.store.save() {
            ui::log(&format!("Could not save settings at shutdown: {e}"));
        }
        self.fonts.destroy();
    }

    fn load_vlc(&mut self) {
        if let Some(player) = self.preview_player.take() {
            self.retire_video(player);
        }
        if let Some(player) = self.player_player.take() {
            self.retire_video(player);
        }
        if self.screen == Screen::Player {
            self.screen = Screen::Browse;
            self.player_channel = None;
            self.player_message.clear();
            self.hide_preview_window();
            self.preview_due = Some(Instant::now());
            self.update_title();
        }
        // A player must be released before the libVLC instance it belongs to.
        player::retire_drain(std::time::Duration::from_secs(3));
        self.vlc = None;
        let configured = if !self.store.vlc_path.is_empty() {
            self.store.vlc_path.clone()
        } else {
            player::find_vlc_exe("")
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        };
        match Vlc::load(&configured, &self.data_dir) {
            Ok(vlc) => {
                ui::log(&format!(
                    "libVLC {} loaded from {}",
                    vlc.version(),
                    vlc.dll_path.display()
                ));
                self.vlc_error.clear();
                self.vlc = Some(vlc);
            }
            Err(e) => {
                ui::log(&format!("VLC unavailable: {e}"));
                self.vlc_error = e;
            }
        }
    }

    fn reload_vlc(&mut self) {
        self.stop_preview();
        if let Some(player) = self.player_player.take() {
            self.retire_video(player);
        }
        // Let the old players go before the instance they belong to.
        player::retire_drain(std::time::Duration::from_secs(3));
        self.vlc = None;
        self.load_vlc();
        if let Err(e) = self.store.save() {
            self.toast(e);
        }
        self.toast(if self.vlc.is_some() {
            "VLC ready".to_string()
        } else {
            self.vlc_error.clone()
        });
        self.invalidate();
    }

    fn toast(&mut self, text: impl Into<String>) {
        let text = text.into();
        ui::log(&text);
        self.toast = Some((text, Instant::now()));
        self.invalidate();
    }

    fn loading_text(&self) -> Option<String> {
        if let Some(name) = &self.importing {
            Some(format!("Importing {name}"))
        } else if self.xtream_loading {
            Some("Logging in to the Xtream server".to_string())
        } else if self.loading_epg {
            Some("Loading XMLTV guide".to_string())
        } else {
            None
        }
    }

    // ------------------------------------------------------------ navigation

    fn viewing_local(&self) -> bool {
        self.groups
            .get(self.group_index)
            .map(|group| matches!(group.filter, GroupFilter::Local))
            .unwrap_or(false)
    }

    fn local_folder_name(&self) -> String {
        let dir = self.store.local_dir.trim();
        if dir.is_empty() {
            return "Local files".to_string();
        }
        std::path::Path::new(dir)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| dir.to_string())
    }

    fn refresh_local_files(&mut self) {
        match local_channels_from_dir(&self.store.local_dir) {
            Ok(files) => {
                self.local_files = files;
                self.local_error.clear();
            }
            Err(e) => {
                self.local_files.clear();
                self.local_error = e;
            }
        }
    }

    /// Re-scan the chosen folder and switch the Groups rail to Local files.
    fn select_local_group(&mut self) {
        self.refresh_local_files();
        self.rebuild_groups();
        if let Some(index) = self
            .groups
            .iter()
            .position(|group| matches!(group.filter, GroupFilter::Local))
        {
            self.pane = Pane::Channels;
            self.apply_group(index);
        }
    }

    fn choose_local_folder(&mut self) {
        let Some(path) = ui::pick_folder(self.hwnd, "Choose the folder where your movies are stored")
        else {
            return;
        };
        self.store.local_dir = path.to_string_lossy().to_string();
        self.persist();
        self.search_text.clear();
        self.search_focused = false;
        self.channel_scroll = 0;
        self.select_local_group();
        if self.local_error.is_empty() {
            self.toast(format!(
                "{} local files in {}",
                self.local_files.len(),
                self.store.local_dir
            ));
        } else {
            self.toast(self.local_error.clone());
        }
        self.invalidate();
    }

    fn open_source_id(&mut self, source_id: &str) {
        let Some(source) = self.store.source(source_id) else {
            return;
        };
        let name = source.name.clone();
        self.current_source_id = Some(source_id.to_string());
        self.channels = self.store.channels(source_id).to_vec();
        self.store.last_source = source_id.to_string();
        self.persist();
        if self.channels.is_empty() {
            self.toast(format!("{name} has no channels"));
            self.screen = Screen::Sources;
            self.update_title();
            self.invalidate();
            return;
        }
        self.rebuild_groups();
        self.group_index = 0;
        self.pane = Pane::Channels;
        self.group_cursor = 0;
        self.group_scroll = 0;
        self.channel_scroll = 0;
        // A query belongs to the playlist it was typed in.
        self.search_text.clear();
        self.search_focused = false;
        self.apply_group(0);
        self.screen = Screen::Browse;
        self.preview_due = Some(Instant::now());
        self.preview_failed_url.clear();
        self.ensure_guide_loaded();
        self.update_title();
        self.invalidate();
    }

    fn open_selected_source(&mut self) {
        if let Some(source) = self.store.sources.get(self.source_cursor) {
            let id = source.id.clone();
            self.open_source_id(&id);
        }
    }

    /// Rebuild the group rail. While a search is active the counts show how many
    /// channels match in each group, so a group with no matches is obvious.
    fn rebuild_groups(&mut self) {
        let query = core::search::normalize(&self.search_text);
        let mut all = 0usize;
        let mut favourites = 0usize;
        let mut order: Vec<String> = Vec::new();
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for channel in &self.channels {
            if !core::search::matches(channel, &query) {
                continue;
            }
            all += 1;
            if self
                .current_source_id
                .as_deref()
                .map(|id| self.store.is_favourite(id, channel))
                .unwrap_or(false)
            {
                favourites += 1;
            }
            let name = channel.display_group();
            match counts.get_mut(name) {
                Some(count) => *count += 1,
                None => {
                    order.push(name.to_string());
                    counts.insert(name.to_string(), 1);
                }
            }
        }
        let local_count = self
            .local_files
            .iter()
            .filter(|channel| core::search::matches(channel, &query))
            .count();
        let mut groups = Vec::with_capacity(order.len() + 3);
        groups.push(Group {
            filter: GroupFilter::All,
            name: "All channels".to_string(),
            count: all,
        });
        groups.push(Group {
            filter: GroupFilter::Favourites,
            name: "\u{2605} Favourites".to_string(),
            count: favourites,
        });
        groups.push(Group {
            filter: GroupFilter::Local,
            name: format!("\u{25B6} {}", self.local_folder_name()),
            count: local_count,
        });
        for name in order {
            let count = counts.get(&name).copied().unwrap_or(0);
            groups.push(Group {
                filter: GroupFilter::Category(name.clone()),
                name,
                count,
            });
        }
        self.groups = groups;
        if self.group_index >= self.groups.len() {
            self.group_index = 0;
        }
        if self.group_cursor >= self.groups.len() {
            self.group_cursor = self.groups.len().saturating_sub(1);
        }
    }

    fn apply_group(&mut self, index: usize) {
        if index >= self.groups.len() {
            return;
        }
        let previous = self
            .selected_channel()
            .map(|c| (c.name.clone(), c.url.clone()));
        self.group_index = index;
        self.group_cursor = index;
        if matches!(self.groups.get(index).map(|g| &g.filter), Some(GroupFilter::Local)) {
            // Pick up movies added/removed since the folder was chosen.
            self.refresh_local_files();
            let query = core::search::normalize(&self.search_text);
            let count = self
                .local_files
                .iter()
                .filter(|channel| core::search::matches(channel, &query))
                .count();
            if let Some(group) = self.groups.get_mut(index) {
                group.count = count;
            }
        }
        self.rebuild_filtered(previous);
        self.preview_due = Some(Instant::now() + Duration::from_millis(PREVIEW_DELAY_MS));
        self.preview_failed_url.clear();
        self.invalidate();
    }

    /// Rebuild `filtered` from the active group *and* the search box, keeping the
    /// highlighted channel when it survives the new filter.
    fn rebuild_filtered(&mut self, previous: Option<(String, String)>) {
        let filter = self
            .groups
            .get(self.group_index)
            .map(|group| group.filter.clone())
            .unwrap_or(GroupFilter::All);
        let query = core::search::normalize(&self.search_text);
        let source_id = self.current_source_id.clone();
        let local = matches!(filter, GroupFilter::Local);
        let list: &[Channel] = if local {
            &self.local_files
        } else {
            &self.channels
        };
        self.filtered = list
            .iter()
            .enumerate()
            .filter(|(_, channel)| {
                let in_group = match &filter {
                    GroupFilter::All | GroupFilter::Local => true,
                    GroupFilter::Favourites => source_id
                        .as_deref()
                        .map(|id| self.store.is_favourite(id, channel))
                        .unwrap_or(false),
                    GroupFilter::Category(name) => channel.display_group() == name,
                };
                in_group && core::search::matches(channel, &query)
            })
            .map(|(i, _)| i)
            .collect();
        self.channel_cursor = previous
            .and_then(|(name, url)| {
                self.filtered.iter().position(|&i| {
                    list[i].name == name && list[i].url == url
                })
            })
            .unwrap_or(0);
        self.channel_scroll = self
            .channel_scroll
            .min(self.filtered.len().saturating_sub(1));
    }

    /// Change the query: the rail counts and the channel list both follow.
    fn set_search_text(&mut self, text: String) {
        if text == self.search_text {
            return;
        }
        self.search_text = text;
        self.rebuild_groups();
        let previous = self
            .selected_channel()
            .map(|c| (c.name.clone(), c.url.clone()));
        self.rebuild_filtered(previous);
        self.preview_due = Some(Instant::now() + Duration::from_millis(PREVIEW_DELAY_MS));
        self.preview_failed_url.clear();
        self.invalidate();
    }

    fn clear_search(&mut self) {
        self.search_focused = false;
        self.set_search_text(String::new());
    }

    fn searching(&self) -> bool {
        !self.search_text.trim().is_empty()
    }

    fn ctrl_down() -> bool {
        // The high bit of GetKeyState means "currently held down".
        unsafe { (GetKeyState(VK_CONTROL as i32) as u16) & 0x8000 != 0 }
    }

    /// Keys while the search box has focus. Returns true when the key was used;
    /// printable characters arrive separately through `WM_CHAR`.
    fn search_key(&mut self, vk: u32) -> bool {
        match vk {
            v if v == VK_ESCAPE as u32 => {
                // One press leaves the box (and drops the query); the next one
                // is the normal "back".
                self.search_focused = false;
                if self.search_text.is_empty() {
                    self.invalidate();
                } else {
                    self.set_search_text(String::new());
                }
                true
            }
            v if v == VK_RETURN as u32 => {
                self.play_selected();
                true
            }
            v if v == VK_UP as u32 => {
                self.move_channel(-1);
                true
            }
            v if v == VK_DOWN as u32 => {
                self.move_channel(1);
                true
            }
            v if v == VK_BACK as u32 => {
                let mut text = self.search_text.clone();
                text.pop();
                self.set_search_text(text);
                true
            }
            v if v == VK_DELETE as u32 => {
                self.set_search_text(String::new());
                true
            }
            v if v == VK_TAB as u32 => {
                self.search_focused = false;
                self.invalidate();
                true
            }
            _ => false,
        }
    }

    /// `WM_CHAR`: focus the search box on "/" and append typed characters to it.
    pub fn on_char(&mut self, ch: u32) {
        if self.screen != Screen::Browse || self.help_visible {
            return;
        }
        let Some(c) = char::from_u32(ch) else {
            return;
        };
        if c.is_control() {
            return;
        }
        if !self.search_focused {
            // "/" opens the box. Handling it here rather than in on_key stops
            // the same key press from also being typed into the fresh box.
            if c == '/' {
                self.search_focused = true;
                self.invalidate();
            }
            return;
        }
        if self.search_text.chars().count() >= core::search::MAX_QUERY_CHARS {
            return;
        }
        let mut text = self.search_text.clone();
        text.push(c);
        self.set_search_text(text);
    }


    fn toggle_favourites_group(&mut self) {
        if self.groups.is_empty() {
            return;
        }
        let target = if matches!(self.groups[self.group_index].filter, GroupFilter::Favourites) {
            0
        } else {
            1
        };
        self.pane = Pane::Channels;
        self.apply_group(target);
    }

    fn move_group(&mut self, delta: i32) {
        if self.groups.is_empty() {
            return;
        }
        let next = (self.group_cursor as i32 + delta)
            .clamp(0, self.groups.len() as i32 - 1) as usize;
        self.group_cursor = next;
        self.invalidate();
    }

    fn move_channel(&mut self, delta: i32) {
        if self.filtered.is_empty() {
            return;
        }
        let next = (self.channel_cursor as i32 + delta)
            .clamp(0, self.filtered.len() as i32 - 1) as usize;
        self.channel_cursor = next;
        self.preview_due = Some(Instant::now() + Duration::from_millis(PREVIEW_DELAY_MS));
        self.preview_failed_url.clear();
        self.invalidate();
    }

    fn toggle_favourite(&mut self) {
        if self.viewing_local() {
            self.toast("Favourites apply to playlist channels, not local files");
            return;
        }
        let Some(channel) = self.selected_channel().cloned() else {
            return;
        };
        let Some(source_id) = self.current_source_id.clone() else {
            return;
        };
        let now_favourite = self.store.toggle_favourite(&source_id, &channel);
        self.persist();
        self.rebuild_groups();
        self.apply_group(self.group_index.min(self.groups.len().saturating_sub(1)));
        self.toast(if now_favourite {
            "Added to favourites"
        } else {
            "Removed from favourites"
        });
    }

    fn open_guide(&mut self) {
        if self.viewing_local() {
            self.toast("The TV guide is not available for local files");
            return;
        }
        let Some(channel) = self.selected_channel().cloned() else {
            return;
        };
        if self.epg.is_empty() || !self.store.epg_is_fresh() {
            self.ensure_guide_loaded();
        }
        self.stop_preview();
        self.guide_programmes = self.epg.programmes(&channel);
        let now = core::now_ms();
        self.guide_cursor = self
            .guide_programmes
            .iter()
            .position(|p| p.covers(now))
            .unwrap_or(0);
        self.guide_scroll = self.guide_cursor.saturating_sub(2);
        self.guide_channel = Some(channel);
        self.screen = Screen::Guide;
        self.update_title();
        self.invalidate();
    }

    fn back(&mut self) {
        match self.screen {
            Screen::Sources => {}
            Screen::Browse => {
                self.stop_preview();
                self.clear_search();
                self.screen = Screen::Sources;
                self.update_title();
                self.invalidate();
            }
            Screen::Guide => {
                self.screen = Screen::Browse;
                self.preview_due = Some(Instant::now());
                self.update_title();
                self.invalidate();
            }
            Screen::Player => self.close_player(),
        }
    }

    fn ensure_guide_loaded(&mut self) {
        if self.store.epg_url.is_empty() || self.loading_epg {
            return;
        }
        if self.epg.is_empty() || !self.store.epg_is_fresh() {
            self.start_epg_load(false);
        }
    }

    // --------------------------------------------------------------- tasks

    fn start_epg_load(&mut self, force: bool) {
        if self.loading_epg {
            // A guide URL typed while a load is in flight must not be dropped:
            // remember it and start again as soon as the current one finishes.
            if force {
                self.epg_reload_pending = true;
            }
            return;
        }
        let url = self.store.epg_url.trim().to_string();
        if url.is_empty() {
            self.toast("Set an XMLTV guide URL first (E in Sources)");
            return;
        }
        if !force && !self.epg.is_empty() && self.store.epg_is_fresh() {
            return;
        }
        self.loading_epg = true;
        tasks::spawn_epg(self.hwnd, url, self.data_dir.clone(), self.epg_generation);
        self.invalidate();
    }

    pub fn on_tasks(&mut self) {
        for task in tasks::drain() {
            match task {
                Task::Imported { source, channels } => {
                    self.importing = None;
                    let name = source.name.clone();
                    let count = channels.len();
                    let id = source.id.clone();
                    self.store.add_source(source, channels);
                    self.persist();
                    self.toast(format!("Imported {count} channels from {name}"));
                    self.open_source_id(&id);
                }
                Task::Xtream {
                    source,
                    channels,
                    summary,
                } => {
                    self.xtream_loading = false;
                    let name = source.name.clone();
                    let count = channels.len();
                    let id = source.id.clone();
                    self.store.add_source(source, channels);
                    self.persist();
                    self.xtream_attempt = None;
                    self.save_xtream_logins();
                    self.toast(format!("{name}: {count} channels ({summary})"));
                    self.open_source_id(&id);
                }
                Task::Epg {
                    epg,
                    count,
                    generation,
                } => {
                    self.loading_epg = false;
                    if generation == self.epg_generation {
                        self.epg = epg;
                        // The URL is whatever the user last asked for; a task
                        // that was started earlier must not write its own URL
                        // back.
                        self.store.epg_stamp = core::now_ms();
                        self.persist();
                        self.toast(format!("Guide loaded: {count} programmes"));
                        if self.screen == Screen::Guide {
                            if let Some(channel) = self.guide_channel.clone() {
                                self.guide_programmes = self.epg.programmes(&channel);
                                let now = core::now_ms();
                                self.guide_cursor = self
                                    .guide_programmes
                                    .iter()
                                    .position(|p| p.covers(now))
                                    .unwrap_or(0);
                                self.guide_scroll = self.guide_cursor.saturating_sub(2);
                            }
                        }
                    } else {
                        ui::log("Discarded guide result for an old URL");
                    }
                    self.invalidate();
                }
                Task::Logo { url, ok } => {
                    self.logos.finish(url, ok);
                }
                Task::Failed { context, message } => {
                    match context.as_str() {
                        "Import" => self.importing = None,
                        "Xtream" => self.xtream_loading = false,
                        "guide" => self.loading_epg = false,
                        _ => {}
                    }
                    self.toast(format!("{context}: {message}"));
                }
            }
        }
        if self.epg_reload_pending {
            self.epg_reload_pending = false;
            self.start_epg_load(true);
        }
        self.invalidate();
    }

    fn import_m3u(&mut self) {
        if self.importing.is_some() {
            self.toast("An import is already running");
            return;
        }
        if let Some(path) = ui::open_file(
            self.hwnd,
            "Import M3U playlist",
            "Playlist files (*.m3u;*.m3u8)\0*.m3u;*.m3u8\0All files (*.*)\0*.*\0",
            "m3u",
        ) {
            self.importing = Some(
                path.file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default(),
            );
            tasks::spawn_import(self.hwnd, path);
            self.invalidate();
        }
    }

    fn xtream_dialog(&mut self) {
        if self.xtream_loading {
            self.toast("A login is already in progress");
            return;
        }
        let (host, user, pass) = self
            .store
            .sources
            .iter()
            .rev()
            .find(|source| source.is_xtream())
            .map(|source| {
                (
                    source.host.clone(),
                    source.username.clone(),
                    source.password.clone(),
                )
            })
            .unwrap_or_default();
        let fields = vec![
            ui::Field::new("Server (host:port, or full player_api.php URL)", &host),
            ui::Field::new("Username", &user),
            ui::Field::password("Password", &pass),
        ];
        let Some(values) = ui::text_inputs(self.hwnd, "Xtream Codes login", &fields) else {
            return;
        };
        let host = values[0].trim().to_string();
        let user = values[1].trim().to_string();
        let pass = values[2].clone();
        if host.is_empty() || user.is_empty() {
            self.toast("Host and username are required");
            return;
        }
        self.xtream_loading = true;
        self.xtream_attempt = Some((host.clone(), user.clone(), pass.clone()));
        self.save_xtream_logins();
        tasks::spawn_xtream(self.hwnd, host, user, pass, self.data_dir.clone());
        self.invalidate();
    }

    /// Keep a plain-text copy of the Xtream logins beside the settings. The
    /// attempt is written before the network call, so the details exist even if
    /// the server is unreachable or rejects the account.
    fn save_xtream_logins(&mut self) {
        match self
            .store
            .save_xtream_logins_with(self.xtream_attempt.as_ref())
        {
            Ok(path) => ui::log(&format!(
                "Xtream login details saved to {}",
                path.display()
            )),
            Err(e) => {
                ui::log(&format!("Could not save Xtream login details: {e}"));
                self.toast(format!("Logins file: {e}"));
            }
        }
    }

    fn open_logins_file(&mut self) {
        let path = self.store.xtream_logins_path();
        if !path.is_file() {
            self.save_xtream_logins();
        }
        if !path.is_file() {
            self.toast(format!("No logins file at {}", path.display()));
            return;
        }
        match std::process::Command::new("notepad.exe").arg(&path).spawn() {
            Ok(_) => self.toast(format!("Opened {}", path.display())),
            Err(e) => self.toast(format!("Could not open {}: {e}", path.display())),
        }
    }

    fn help_path(&self) -> PathBuf {
        let mut candidates = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("help.png"));
            }
        }
        candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("help.png"));
        candidates.push(self.data_dir.join("help.png"));
        let fallback = candidates
            .first()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("help.png"));
        candidates
            .into_iter()
            .find(|path| path.is_file())
            .unwrap_or(fallback)
    }

    fn open_help(&mut self) {
        if self.help_visible {
            return;
        }
        self.help_visible = true;
        self.help_error.clear();
        self.help_image = None;
        let path = self.help_path();
        match crate::image::load_png(&path) {
            Ok(image) => self.help_image = Some(image),
            Err(error) => {
                self.help_error = format!("{error}\n\n{}", path.display());
            }
        }
        if self.screen == Screen::Player {
            if let Some(player) = self.player_player.as_ref() {
                self.help_paused_player = player.state() == player::STATE_PLAYING;
                if self.help_paused_player {
                    player.set_pause_toggle();
                }
            }
        }
        self.hide_preview_window();
        self.invalidate();
    }

    fn close_help(&mut self) {
        if !self.help_visible {
            return;
        }
        self.help_visible = false;
        if self.help_paused_player {
            if let Some(player) = self.player_player.as_ref() {
                if player.state() == player::STATE_PAUSED {
                    player.set_pause_toggle();
                }
            }
            self.help_paused_player = false;
        }
        if self.screen == Screen::Player {
            self.sync_player_video();
        } else if self.screen == Screen::Browse {
            self.sync_preview_window();
        }
        self.invalidate();
    }

    fn epg_dialog(&mut self) {
        let fields = vec![ui::Field::new(
            "XMLTV guide URL (or a local .xml/.xml.gz file)",
            &self.store.epg_url,
        )];
        let Some(values) = ui::text_inputs(self.hwnd, "XMLTV guide", &fields) else {
            return;
        };
        let url = values[0].trim().to_string();
        self.store.epg_url = url;
        self.store.epg_stamp = 0;
        self.persist();
        // Any result still in flight belongs to the previous URL.
        self.epg_generation = self.epg_generation.wrapping_add(1);
        if self.store.epg_url.is_empty() {
            self.epg_reload_pending = false;
            self.toast("Guide URL cleared");
            self.invalidate();
            return;
        }
        self.start_epg_load(true);
    }

    fn locate_vlc(&mut self) {
        if let Some(path) = ui::open_file(
            self.hwnd,
            "Locate vlc.exe",
            "VLC executable (vlc.exe)\0vlc.exe\0Programs (*.exe)\0*.exe\0All files (*.*)\0*.*\0",
            "exe",
        ) {
            self.store.vlc_path = path.to_string_lossy().to_string();
            self.persist();
            self.reload_vlc();
        }
    }

    fn toggle_player_mode(&mut self) {
        self.store.player_mode = if self.store.player_mode == PLAYER_EXTERNAL {
            PLAYER_EMBEDDED.to_string()
        } else {
            PLAYER_EXTERNAL.to_string()
        };
        self.stop_external();
        self.persist();
        self.toast(format!("Player: {}", self.player_mode_label()));
        self.invalidate();
    }

    fn player_mode_label(&self) -> &'static str {
        if self.store.player_mode == PLAYER_EXTERNAL {
            "external VLC window"
        } else {
            "built-in (VLC engine)"
        }
    }

    fn remove_selected_source(&mut self) {
        let Some(source) = self.store.sources.get(self.source_cursor) else {
            return;
        };
        let name = source.name.clone();
        let id = source.id.clone();
        if !ui::confirm(
            self.hwnd,
            "Remove playlist",
            &format!("Remove \"{name}\" and its cached channels?"),
        ) {
            return;
        }
        self.store.remove_source(&id);
        self.persist();
        self.save_xtream_logins();
        if self.current_source_id.as_deref() == Some(&id) {
            self.current_source_id = None;
            self.channels.clear();
            self.filtered.clear();
            self.groups.clear();
            self.group_index = 0;
            self.group_cursor = 0;
            self.group_scroll = 0;
            self.search_text.clear();
            self.search_focused = false;
        }
        if self.source_cursor >= self.store.sources.len() {
            self.source_cursor = self.store.sources.len().saturating_sub(1);
        }
        self.toast(format!("Removed {name}"));
        self.invalidate();
    }

    // ------------------------------------------------------------- playback

    fn play_selected(&mut self) {
        let Some(channel) = self.selected_channel().cloned() else {
            return;
        };
        if channel.url.trim().is_empty() {
            self.toast("This channel has no stream URL");
            return;
        }
        if self.store.player_mode == PLAYER_EXTERNAL {
            self.play_external(&channel);
        } else {
            self.open_player(channel);
        }
    }

    fn play_external(&mut self, channel: &Channel) {
        let exe = player::find_vlc_exe(&self.store.vlc_path);
        let Some(exe) = exe else {
            self.toast("VLC was not found. Install VLC or locate vlc.exe in Sources.");
            return;
        };
        self.stop_preview();
        self.stop_external();
        match player::play_external(&exe, &channel.url) {
            Ok(child) => {
                self.external_child = Some(child);
                self.toast(format!("Playing {} in VLC", channel.name));
            }
            Err(e) => self.toast(e),
        }
    }

    /// Stop the VLC window started in external-player mode.
    ///
    /// Dropping a `Child` does not terminate it, so an untracked VLC window
    /// would keep playing (with sound) after the app exits or switches back to
    /// the built-in player.
    fn stop_external(&mut self) {
        if let Some(mut child) = self.external_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn open_player(&mut self, channel: Channel) {
        if self.vlc.is_none() {
            self.toast(self.vlc_error.clone());
            return;
        }
        self.stop_external();
        self.stop_preview();
        if let Some(player) = self.player_player.take() {
            self.retire_video(player);
        }
        self.player_channel = Some(channel.clone());
        self.player_message.clear();
        self.player_volume = 100;
        self.player_muted = false;
        self.screen = Screen::Player;
        self.update_title();
        self.start_player_media(&channel);
        self.invalidate();
    }

    fn start_player_media(&mut self, channel: &Channel) {
        self.player_message.clear();
        self.layout_player_video();
        if self.vlc.is_none() {
            return;
        }
        // A window of its own for this playback, so libVLC never has to
        // fall back to a window of its own.
        self.new_video_window();
        let Some(vlc) = self.vlc.as_ref() else {
            return;
        };
        match vlc.play(
            &channel.url,
            self.video_hwnd as *mut std::ffi::c_void,
            false,
            self.player_volume,
        ) {
            Ok(player) => {
                ui::log(&format!("Player started: {}", channel.name));
                self.video_release = Some(player.released_flag());
                self.player_player = Some(player);
            }
            Err(e) => {
                ui::log(&format!("Player error: {e}"));
                self.player_message = e;
                self.hide_preview_window();
            }
        }
        self.sync_player_video();
        unsafe {
            SetFocus(self.hwnd);
        }
    }

    fn retry_player(&mut self) {
        let Some(channel) = self.player_channel.clone() else {
            return;
        };
        if let Some(player) = self.player_player.take() {
            self.retire_video(player);
        }
        self.player_message.clear();
        self.start_player_media(&channel);
        self.invalidate();
    }

    fn layout_player_video(&mut self) -> RECT {
        let client = self.viewport();
        let header = self.s(74.0);
        let bottom = (client.bottom - self.s(34.0)).max(header + 1);
        ui::rect(0, header, client.right, bottom)
    }

    fn sync_player_video(&mut self) {
        if self.help_visible {
            self.hide_preview_window();
            return;
        }
        if self.screen != Screen::Player {
            return;
        }
        let show = self.player_player.is_some() && self.player_message.is_empty();
        if show {
            let r = self.layout_player_video();
            unsafe {
                SetWindowPos(
                    self.video_hwnd,
                    std::ptr::null_mut(),
                    r.left,
                    r.top,
                    (r.right - r.left).max(1),
                    (r.bottom - r.top).max(1),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                ShowWindow(self.video_hwnd, SW_SHOWNA);
            }
        } else {
            self.hide_preview_window();
        }
    }

    fn close_player(&mut self) {
        if let Some(player) = self.player_player.take() {
            self.retire_video(player);
        }
        self.player_channel = None;
        self.player_message.clear();
        if self.player_fullscreen {
            self.toggle_main_fullscreen();
        }
        self.hide_preview_window();
        self.screen = Screen::Browse;
        self.preview_due = Some(Instant::now());
        self.update_title();
        unsafe {
            SetFocus(self.hwnd);
        }
        self.invalidate();
    }

    /// Switch to the previous or next channel of the visible list, the way a
    /// TV remote zaps. The list is the one on screen, so a search or a group
    /// filter decides what "next" means.
    fn zap_channel(&mut self, delta: i32) {
        if self.filtered.is_empty() {
            return;
        }
        // Start from the channel that is actually playing, not from the
        // highlighted row, which may have moved since.
        let local = self.viewing_local();
        let list: &[Channel] = if local {
            &self.local_files
        } else {
            &self.channels
        };
        let current = self
            .player_channel
            .as_ref()
            .and_then(|playing| {
                self.filtered.iter().position(|&i| {
                    list[i].url == playing.url && list[i].name == playing.name
                })
            })
            .unwrap_or(self.channel_cursor.min(self.filtered.len() - 1));
        let len = self.filtered.len() as i32;
        let next = (current as i32 + delta).rem_euclid(len) as usize;
        let channel = list[self.filtered[next]].clone();
        self.channel_cursor = next;
        self.open_player(channel);
    }

    fn player_paused(&self) -> bool {
        self.player_player
            .as_ref()
            .map(|player| player.state() == player::STATE_PAUSED)
            .unwrap_or(false)
    }

    fn player_hint(&self) -> String {
        let state = self
            .player_player
            .as_ref()
            .map(|player| player.state())
            .unwrap_or(player::STATE_NOTHING);
        let lead = if !self.player_message.is_empty() {
            self.player_message.clone()
        } else if state == player::STATE_ERROR {
            "Playback error".to_string()
        } else if self.player_paused() {
            "Paused".to_string()
        } else {
            "Space pause".to_string()
        };
        format!(
            "{lead}  \u{00b7}  \u{2191}\u{2193} volume ({}%)  \u{00b7}  M mute  \u{00b7}  PgUp/PgDn channel  \u{00b7}  F11 fullscreen  \u{00b7}  Esc back",
            self.player_volume
        )
    }

    fn toggle_main_fullscreen(&mut self) {
        unsafe {
            if !self.player_fullscreen {
                self.player_saved_style = GetWindowLongPtrW(self.hwnd, GWL_STYLE);
                GetWindowRect(self.hwnd, &mut self.player_saved_rect);
                let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                let mut r = ui::rect(0, 0, self.s(1280.0), self.s(720.0));
                if GetMonitorInfoW(monitor, &mut info) != 0 {
                    r = info.rcMonitor;
                }
                SetWindowLongPtrW(
                    self.hwnd,
                    GWL_STYLE,
                    (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN) as isize,
                );
                SetWindowPos(
                    self.hwnd,
                    std::ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_FRAMECHANGED | SWP_NOZORDER,
                );
                self.player_fullscreen = true;
            } else {
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, self.player_saved_style);
                SetWindowPos(
                    self.hwnd,
                    std::ptr::null_mut(),
                    self.player_saved_rect.left,
                    self.player_saved_rect.top,
                    self.player_saved_rect.right - self.player_saved_rect.left,
                    self.player_saved_rect.bottom - self.player_saved_rect.top,
                    SWP_FRAMECHANGED | SWP_NOZORDER,
                );
                self.player_fullscreen = false;
            }
        }
        self.sync_player_video();
        self.invalidate();
    }

    pub fn player_key(&mut self, vk: u32) -> bool {
        if self.screen != Screen::Player {
            return false;
        }
        match vk {
            v if v == VK_ESCAPE as u32 => {
                self.close_player();
                true
            }
            v if v == VK_SPACE as u32 => {
                if let Some(player) = self.player_player.as_ref() {
                    player.set_pause_toggle();
                }
                self.invalidate();
                true
            }
            v if v == VK_UP as u32 => {
                self.player_volume = (self.player_volume + 5).min(125);
                if let Some(player) = self.player_player.as_ref() {
                    player.set_mute(false);
                    player.set_volume(self.player_volume);
                }
                self.player_muted = false;
                self.invalidate();
                true
            }
            v if v == VK_DOWN as u32 => {
                self.player_volume = (self.player_volume - 5).max(0);
                if let Some(player) = self.player_player.as_ref() {
                    player.set_volume(self.player_volume);
                }
                self.invalidate();
                true
            }
            v if v == VK_M as u32 => {
                self.player_muted = !self.player_muted;
                if let Some(player) = self.player_player.as_ref() {
                    player.set_mute(self.player_muted);
                }
                self.invalidate();
                true
            }
            v if v == VK_F11 as u32 => {
                self.toggle_main_fullscreen();
                true
            }
            v if v == VK_NEXT as u32 || v == VK_RIGHT as u32 => {
                self.zap_channel(1);
                true
            }
            v if v == VK_PRIOR as u32 || v == VK_LEFT as u32 => {
                self.zap_channel(-1);
                true
            }
            _ => false,
        }
    }

    // ------------------------------------------------------------- preview

    /// Give the render window of the player that is being retired back.
    ///
    /// libVLC keeps a list of the windows that are in use by a video output
    /// and refuses to embed a second one in a window that is still on that
    /// list. When that happens VLC opens a window of its own, which shows up
    /// next to the app. So every playback gets a window of its own, and the
    /// old one is only destroyed once its player let go of it.
    fn release_video_window(&mut self) {
        let released = self.video_release.take();
        let hwnd = self.video_hwnd;
        self.video_hwnd = std::ptr::null_mut();
        if hwnd.is_null() {
            return;
        }
        match released {
            Some(released) => {
                unsafe {
                    ShowWindow(hwnd, SW_HIDE);
                }
                self.pending_video.push(PendingVideo {
                    hwnd,
                    released,
                    released_at: None,
                });
            }
            None => unsafe {
                DestroyWindow(hwnd);
            },
        }
    }

    /// A fresh render window for the next playback.
    fn new_video_window(&mut self) {
        self.release_video_window();
        self.video_hwnd = create_video_window(self.hwnd);
        self.video_release = None;
    }

    /// Retire a player and the render window it owns.
    fn retire_video(&mut self, player: MediaPlayer) {
        let flag = player.released_flag();
        let owns_window = self
            .video_release
            .as_ref()
            .map(|current| Arc::ptr_eq(current, &flag))
            .unwrap_or(false);
        if owns_window {
            // The window goes back to the pending list and is destroyed once
            // this player has really let go of it.
            self.release_video_window();
        }
        player::retire(player);
    }

    /// Destroy the render windows of players that have been released.
    fn reap_video_windows(&mut self) {
        let grace = Duration::from_millis(250);
        let mut index = 0;
        while index < self.pending_video.len() {
            let pending = &mut self.pending_video[index];
            if pending.released_at.is_none() {
                if pending.released.load(Ordering::SeqCst) {
                    pending.released_at = Some(Instant::now());
                } else {
                    index += 1;
                    continue;
                }
            }
            if pending
                .released_at
                .map(|at| at.elapsed() >= grace)
                .unwrap_or(false)
            {
                unsafe {
                    DestroyWindow(pending.hwnd);
                }
                self.pending_video.remove(index);
                continue;
            }
            index += 1;
        }
    }

    fn stop_preview(&mut self) {
        if let Some(player) = self.preview_player.take() {
            self.retire_video(player);
        }
        self.preview_url.clear();
        // Leaving the browse screen resets the failure memo as well, so coming
        // back does not silently skip the preview for the last failed channel.
        self.preview_failed_url.clear();
        self.preview_status = PreviewStatus::Idle;
        self.preview_started = None;
        self.hide_preview_window();
    }

    fn hide_preview_window(&mut self) {
        if !self.video_hwnd.is_null() {
            unsafe {
                ShowWindow(self.video_hwnd, SW_HIDE);
            }
        }
        self.preview_visible = false;
    }

    fn start_preview(&mut self) {
        let Some(channel) = self.selected_channel().cloned() else {
            self.preview_status = PreviewStatus::Idle;
            self.hide_preview_window();
            return;
        };
        if channel.url.trim().is_empty() {
            self.preview_status = PreviewStatus::Failed("No stream URL for this channel".to_string());
            self.preview_url = channel.url.clone();
            self.hide_preview_window();
            self.invalidate();
            return;
        }
        if self.preview_url == channel.url && self.preview_player.is_some() {
            return;
        }
        if self.preview_failed_url == channel.url {
            return;
        }
        if self.vlc.is_none() {
            self.preview_status = PreviewStatus::NoVlc;
            self.hide_preview_window();
            self.invalidate();
            return;
        }
        // The old player is released on a worker thread: stopping a libVLC
        // player blocks, and doing that here froze the window.
        if let Some(player) = self.preview_player.take() {
            self.retire_video(player);
        }
        self.preview_url = channel.url.clone();
        self.preview_started = Some(Instant::now());
        self.preview_status = PreviewStatus::Connecting;
        // A window of its own for this playback, so libVLC never has to
        // fall back to a window of its own.
        self.new_video_window();
        self.show_preview_window();
        let Some(vlc) = self.vlc.as_ref() else {
            return;
        };
        match vlc.play(
            &channel.url,
            self.video_hwnd as *mut std::ffi::c_void,
            self.store.preview_muted,
            if self.store.preview_muted {
                0
            } else {
                PREVIEW_VOLUME
            },
        ) {
            Ok(player) => {
                ui::log(&format!("Preview started: {}", channel.name));
                self.video_release = Some(player.released_flag());
                self.preview_player = Some(player);
            }
            Err(e) => {
                ui::log(&format!("Preview error: {e}"));
                self.preview_status = PreviewStatus::Failed(e);
                self.preview_failed_url = channel.url.clone();
                self.hide_preview_window();
            }
        }
        self.invalidate();
    }

    fn toggle_preview_mute(&mut self) {
        self.store.preview_muted = !self.store.preview_muted;
        if let Some(player) = self.preview_player.as_ref() {
            player.set_mute(self.store.preview_muted);
            player.set_volume(if self.store.preview_muted {
                0
            } else {
                PREVIEW_VOLUME
            });
        }
        if let Err(e) = self.store.save() {
            self.toast(e);
        }
        self.invalidate();
    }

    fn show_preview_window(&mut self) {
        if self.video_hwnd.is_null() {
            return;
        }
        let r = self.preview_rect;
        if r.right <= r.left || r.bottom <= r.top {
            return;
        }
        unsafe {
            SetWindowPos(
                self.video_hwnd,
                std::ptr::null_mut(),
                r.left,
                r.top,
                (r.right - r.left).max(1),
                (r.bottom - r.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            ShowWindow(self.video_hwnd, SW_SHOWNA);
        }
        self.preview_visible = true;
    }

    fn tick_preview(&mut self) {
        if self.screen != Screen::Browse {
            return;
        }
        if let Some(due) = self.preview_due {
            if Instant::now() >= due {
                self.preview_due = None;
                self.start_preview();
            }
        }
        let state = match self.preview_player.as_ref() {
            Some(player) => player.state(),
            None => return,
        };
        if state == player::STATE_PLAYING {
            if !matches!(self.preview_status, PreviewStatus::Playing) {
                self.preview_status = PreviewStatus::Playing;
                self.invalidate();
            }
            return;
        }
        let elapsed = self
            .preview_started
            .map(|started| started.elapsed().as_secs())
            .unwrap_or(0);
        let failure = if state == player::STATE_ERROR {
            let raw = self
                .vlc
                .as_ref()
                .map(|vlc| vlc.error_message())
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| "Preview unavailable".to_string());
            // libVLC's error message can echo the stream URL, which for Xtream
            // contains the account password. Keep that out of logs and the UI.
            let message = if self.preview_url.is_empty() {
                raw
            } else {
                raw.replace(&self.preview_url, &net::redact_url(&self.preview_url))
            };
            Some(message)
        } else if state == player::STATE_ENDED || state == player::STATE_STOPPED {
            Some("Preview unavailable".to_string())
        } else if state == player::STATE_NOTHING
            || state == player::STATE_OPENING
            || state == player::STATE_BUFFERING
        {
            if elapsed >= PREVIEW_TIMEOUT_SECS {
                Some("Preview timed out".to_string())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(message) = failure {
            ui::log(&format!("Preview failed: {message}"));
            self.preview_status = PreviewStatus::Failed(format!("{message} - press Retry"));
            self.preview_failed_url = self.preview_url.clone();
            if let Some(player) = self.preview_player.take() {
                self.retire_video(player);
            }
            self.hide_preview_window();
            self.invalidate();
        }
    }

    // ---------------------------------------------------------------- input

    pub fn on_tick(&mut self) {
        self.now_ms = core::now_ms();
        self.reap_video_windows();
        let minute = self.now_ms / 60_000;
        if minute != self.last_minute {
            self.last_minute = minute;
            self.invalidate();
        }
        if let Some((_, started)) = &self.toast {
            if started.elapsed().as_secs() > 7 {
                self.toast = None;
                self.invalidate();
            }
        }
        self.tick_preview();
        if self.screen == Screen::Browse {
            self.sync_preview_window();
        }
        if let Some(child) = self.external_child.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                self.external_child = None;
                self.preview_due = Some(Instant::now());
                self.invalidate();
            }
        }
        if self.screen == Screen::Player {
            let state = self
                .player_player
                .as_ref()
                .map(|player| player.state())
                .unwrap_or(player::STATE_NOTHING);
            if self.player_message.is_empty()
                && matches!(
                    state,
                    player::STATE_ERROR | player::STATE_ENDED | player::STATE_STOPPED
                )
            {
                self.player_message = if state == player::STATE_ERROR {
                    "Playback error".to_string()
                } else {
                    "Stream ended".to_string()
                };
                self.hide_preview_window();
                self.invalidate();
            }
            self.sync_player_video();
        }
    }

    fn sync_preview_window(&mut self) {
        if self.help_visible {
            self.hide_preview_window();
            return;
        }
        if self.screen == Screen::Player {
            return;
        }
        if self.screen != Screen::Browse {
            if self.preview_visible {
                self.hide_preview_window();
            }
            return;
        }
        let should_show = matches!(
            self.preview_status,
            PreviewStatus::Connecting | PreviewStatus::Playing
        ) && self.preview_player.is_some();
        if should_show {
            // Reposition every time, not just when the child first appears: the
            // preview panel can be resized with the splitter while the video is
            // already visible, and the child must follow the new preview_rect.
            self.show_preview_window();
        } else if self.preview_visible {
            self.hide_preview_window();
        }
    }

    pub fn on_size(&mut self) {
        self.invalidate();
    }

    fn hit_at(&self, x: i32, y: i32) -> Option<&Action> {
        self.hits
            .iter()
            .rev()
            .find(|hit| ui::contains(&hit.rect, x, y))
            .map(|hit| &hit.action)
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32) {
        self.mouse_x = x;
        if let Some(target) = self.resize_drag {
            self.resize_to(x, target);
            return;
        }
        let hover = self.hit_at(x, y).cloned();
        if hover != self.hover {
            self.hover = hover;
            self.invalidate();
        }
    }

    pub fn on_click(&mut self, x: i32, y: i32) {
        self.mouse_x = x;
        if self.help_visible {
            if let Some(action) = self.hit_at(x, y).cloned() {
                if action == Action::CloseHelp {
                    self.close_help();
                }
            }
            return;
        }
        let Some(action) = self.hit_at(x, y).cloned() else {
            // Clicking outside everything gives the keyboard back to the lists.
            if self.search_focused {
                self.search_focused = false;
                self.invalidate();
            }
            return;
        };
        if action != Action::FocusSearch && action != Action::ClearSearch && self.search_focused {
            self.search_focused = false;
            self.invalidate();
        }
        let double = self
            .last_click
            .as_ref()
            .map(|(t, a)| *a == action && t.elapsed().as_millis() < 450)
            .unwrap_or(false);
        self.last_click = Some((Instant::now(), action.clone()));
        if action == Action::ResizeGroups || action == Action::ResizePreview {
            if double {
                self.store.groups_width = 0;
                self.store.preview_width = 0;
                if let Err(e) = self.store.save() {
                    self.toast(e);
                }
                self.invalidate();
                return;
            }
            self.resize_drag = Some(if action == Action::ResizeGroups {
                ResizeTarget::Groups
            } else {
                ResizeTarget::Preview
            });
            unsafe {
                SetCapture(self.hwnd);
            }
            self.invalidate();
            return;
        }
        self.perform(action, double);
    }

    pub fn on_mouse_up(&mut self) {
        if self.resize_drag.take().is_some() {
            unsafe {
                ReleaseCapture();
            }
            if let Err(e) = self.store.save() {
                self.toast(e);
            }
            self.invalidate();
        }
    }

    pub fn on_capture_changed(&mut self) {
        if self.resize_drag.is_some() {
            self.resize_drag = None;
            if let Err(e) = self.store.save() {
                self.toast(e);
            }
            self.invalidate();
        }
    }

    fn resize_to(&mut self, x: i32, target: ResizeTarget) {
        let client = self.viewport();
        let pad = self.s(20.0);
        let gap = self.s(12.0);
        // Start from the widths the layout actually paints with, so the
        // splitter limit matches the clamps in browse_panel_widths.
        let (groups_w, preview_w) = self.browse_panel_widths(client);
        match target {
            ResizeTarget::Groups => {
                let min = self.s(140.0);
                let max = (client.right - pad * 2 - preview_w - gap * 2 - self.s(200.0))
                    .max(min);
                let width = (x - pad - gap / 2).clamp(min, max);
                self.store.groups_width =
                    (((width as f32) / self.scale).round() as i32).clamp(140, 360);
            }
            ResizeTarget::Preview => {
                let min = self.s(220.0);
                let max = (client.right - pad * 2 - groups_w - gap * 2 - self.s(200.0))
                    .max(min);
                let width = ((client.right - pad) - (x + gap / 2)).clamp(min, max);
                self.store.preview_width =
                    (((width as f32) / self.scale).round() as i32).clamp(220, 650);
            }
        }
        self.invalidate();
    }

    pub fn on_wheel(&mut self, delta: i32) {
        if self.help_visible {
            return;
        }
        let step = if delta > 0 { -1 } else { 1 };
        match self.screen {
            Screen::Sources => {
                self.source_cursor = (self.source_cursor as i32 + step)
                    .clamp(0, self.store.sources.len().saturating_sub(1) as i32)
                    as usize;
            }
            Screen::Browse => {
                // Scroll the list under the cursor. The group rail scrolls
                // freely (it is clamped when painted); the channel list keeps
                // the selection visible, so a notch moves the cursor with it.
                let client = self.viewport();
                let (groups_w, _) = self.browse_panel_widths(client);
                let rail_right = self.s(20.0) + groups_w + self.s(6.0);
                if self.mouse_x < rail_right {
                    self.group_scroll = (self.group_scroll as i32 + step).max(0) as usize;
                } else {
                    self.move_channel(step);
                    return;
                }
            }
            Screen::Guide => {
                self.guide_cursor = (self.guide_cursor as i32 + step * 2)
                    .clamp(0, self.guide_programmes.len().saturating_sub(1) as i32)
                    as usize;
            }
            Screen::Player => {}
        }
        self.invalidate();
    }

    pub fn on_set_cursor(&self) -> bool {
        let resizing = self.resize_drag.is_some()
            || self.hover == Some(Action::ResizeGroups)
            || self.hover == Some(Action::ResizePreview);
        if resizing {
            unsafe {
                SetCursor(self.size_cursor);
            }
            true
        } else if self.hover.is_some() {
            unsafe {
                SetCursor(self.hand_cursor);
            }
            true
        } else {
            false
        }
    }

    fn perform(&mut self, action: Action, double: bool) {
        match action {
            Action::ImportM3u => self.import_m3u(),
            Action::Xtream => self.xtream_dialog(),
            Action::EpgDialog => self.epg_dialog(),
            Action::TogglePlayerMode => self.toggle_player_mode(),
            Action::LocateVlc => self.locate_vlc(),
            Action::SourceRow(i) => {
                self.source_cursor = i;
                if double {
                    self.open_selected_source();
                }
                self.invalidate();
            }
            Action::Group(i) => {
                let is_local = matches!(
                    self.groups.get(i).map(|group| &group.filter),
                    Some(GroupFilter::Local)
                );
                if is_local && self.store.local_dir.trim().is_empty() {
                    // No folder chosen yet: picking one also selects the group.
                    self.choose_local_folder();
                } else {
                    self.pane = Pane::Groups;
                    self.group_cursor = i;
                    self.apply_group(i);
                    self.pane = Pane::Channels;
                    self.invalidate();
                }
            }
            Action::Channel(i) => {
                self.pane = Pane::Channels;
                if i < self.filtered.len() && i != self.channel_cursor {
                    self.channel_cursor = i;
                    self.preview_due = Some(Instant::now() + Duration::from_millis(300));
                    self.preview_failed_url.clear();
                }
                if double {
                    self.play_selected();
                }
                self.invalidate();
            }
            Action::HeaderGuide => self.open_guide(),
            Action::HeaderFavourites => self.toggle_favourites_group(),
            Action::HeaderSources => {
                self.stop_preview();
                self.clear_search();
                self.screen = Screen::Sources;
                self.update_title();
                self.invalidate();
            }
            Action::HeaderRefresh => self.start_epg_load(true),
            Action::HeaderBack => self.back(),
            Action::RetryPreview => {
                self.preview_failed_url.clear();
                self.preview_due = Some(Instant::now());
                self.invalidate();
            }
            Action::RetryPlayer => self.retry_player(),
            Action::OpenLoginsFile => self.open_logins_file(),
            Action::Help => self.open_help(),
            Action::CloseHelp => self.close_help(),
            Action::ResizeGroups | Action::ResizePreview => {}
            Action::TogglePreviewMute => self.toggle_preview_mute(),
            Action::FocusSearch => {
                self.search_focused = true;
                self.invalidate();
            }
            Action::ClearSearch => {
                self.search_focused = true;
                self.set_search_text(String::new());
            }
            Action::ChooseLocalFolder => self.choose_local_folder(),
        }
    }

    pub fn on_key(&mut self, vk: u32) {
        if vk == VK_F1 as u32 {
            if self.help_visible {
                self.close_help();
            } else {
                self.open_help();
            }
            return;
        }
        if self.help_visible {
            if vk == VK_ESCAPE as u32 {
                self.close_help();
            }
            return;
        }
        match self.screen {
            Screen::Sources => match vk {
                v if v == VK_UP as u32 => {
                    self.source_cursor = self.source_cursor.saturating_sub(1);
                    self.invalidate();
                }
                v if v == VK_DOWN as u32 => {
                    if self.source_cursor + 1 < self.store.sources.len() {
                        self.source_cursor += 1;
                    }
                    self.invalidate();
                }
                v if v == VK_RETURN as u32 => self.open_selected_source(),
                v if v == VK_DELETE as u32 => self.remove_selected_source(),
                v if v == 'I' as u32 => self.import_m3u(),
                v if v == 'X' as u32 => self.xtream_dialog(),
                v if v == 'E' as u32 => self.epg_dialog(),
                v if v == 'P' as u32 => self.toggle_player_mode(),
                _ => {}
            },
            Screen::Browse => {
                // While the search box has focus every key belongs to it;
                // printable characters arrive through WM_CHAR.
                if self.search_focused {
                    self.search_key(vk);
                    return;
                }
                if vk == 'F' as u32 && Self::ctrl_down() {
                    self.search_focused = true;
                    self.invalidate();
                    return;
                }
                match vk {
                    v if v == VK_UP as u32 => match self.pane {
                        Pane::Groups => self.move_group(-1),
                        Pane::Channels => self.move_channel(-1),
                    },
                    v if v == VK_DOWN as u32 => match self.pane {
                        Pane::Groups => self.move_group(1),
                        Pane::Channels => self.move_channel(1),
                    },
                    v if v == VK_LEFT as u32 => {
                        self.pane = Pane::Groups;
                        self.group_cursor = self.group_index;
                        self.invalidate();
                    }
                    v if v == VK_RIGHT as u32 => {
                        self.pane = Pane::Channels;
                        self.invalidate();
                    }
                    v if v == VK_RETURN as u32 => match self.pane {
                        Pane::Groups => {
                            self.apply_group(self.group_cursor);
                            self.pane = Pane::Channels;
                        }
                        Pane::Channels => self.play_selected(),
                    },
                    v if v == 'F' as u32 => self.toggle_favourite(),
                    v if v == 'G' as u32 => self.open_guide(),
                    v if v == 'L' as u32 => self.choose_local_folder(),
                    v if v == 'M' as u32 => self.toggle_preview_mute(),
                    v if v == 'S' as u32 => {
                        self.stop_preview();
                        self.clear_search();
                        self.screen = Screen::Sources;
                        self.update_title();
                        self.invalidate();
                    }
                    v if v == VK_ESCAPE as u32 => self.back(),
                    v if v == 'R' as u32 => {
                        self.preview_failed_url.clear();
                        self.preview_due = Some(Instant::now());
                        self.invalidate();
                    }
                    _ => {}
                }
            }
            Screen::Guide => match vk {
                v if v == VK_UP as u32 => {
                    self.guide_cursor = self.guide_cursor.saturating_sub(1);
                    self.invalidate();
                }
                v if v == VK_DOWN as u32 => {
                    if self.guide_cursor + 1 < self.guide_programmes.len() {
                        self.guide_cursor += 1;
                    }
                    self.invalidate();
                }
                v if v == VK_ESCAPE as u32 => self.back(),
                v if v == 'R' as u32 => self.start_epg_load(true),
                _ => {}
            },
            Screen::Player => {
                self.player_key(vk);
            }
        }
    }

    // ------------------------------------------------------------- geometry

    fn viewport(&self) -> RECT {
        let mut r: RECT = unsafe { std::mem::zeroed() };
        unsafe {
            GetClientRect(self.hwnd, &mut r);
        }
        r
    }

    fn status_rect(&self) -> RECT {
        let client = self.viewport();
        ui::rect(0, client.bottom - self.s(34.0), client.right, client.bottom)
    }

    // ------------------------------------------------------------- painting

    pub fn paint(&mut self) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let screen_dc = BeginPaint(self.hwnd, &mut ps);
            let client = self.viewport();
            let width = (client.right - client.left).max(1);
            let height = (client.bottom - client.top).max(1);
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bitmap = CreateCompatibleBitmap(screen_dc, width, height);
            if mem_dc.is_null() || bitmap.is_null() {
                // Out of memory: draw straight onto the window instead of
                // blitting from a 1x1 default bitmap full of garbage.
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                if !mem_dc.is_null() {
                    DeleteDC(mem_dc);
                }
                self.render(screen_dc, client);
                EndPaint(self.hwnd, &mut ps);
                return;
            }
            let old = SelectObject(mem_dc, bitmap);
            self.render(mem_dc, client);
            BitBlt(screen_dc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old);
            DeleteObject(bitmap);
            DeleteDC(mem_dc);
            EndPaint(self.hwnd, &mut ps);
        }
    }

    /// Draw into an arbitrary DC (used by WM_PRINTCLIENT / PrintWindow).
    pub fn paint_into(&mut self, dc: HDC) {
        let client = self.viewport();
        self.render(dc, client);
        self.sync_preview_window();
    }

    fn render(&mut self, dc: HDC, client: RECT) {
        ui::fill_rect(dc, client, ui::BG);
        self.hits.clear();
        if self.help_visible {
            self.paint_help(dc, client);
            return;
        }
        match self.screen {
            Screen::Sources => self.paint_sources(dc, client),
            Screen::Browse => self.paint_browse(dc, client),
            Screen::Guide => self.paint_guide(dc, client),
            Screen::Player => self.paint_player_screen(dc, client),
        }
    }
    fn hit(&mut self, rect: RECT, action: Action) {
        self.hits.push(Hit { rect, action });
    }

    fn hover_for(&self, action: &Action) -> bool {
        self.hover.as_ref() == Some(action)
    }

    fn draw_header(
        &mut self,
        dc: HDC,
        client: RECT,
        title: &str,
        subtitle: &str,
        buttons: &[(&str, Action)],
    ) -> i32 {
        let header_h = self.s(74.0);
        let pad = self.s(26.0);
        // Lay the buttons out first so the title can stop before them instead
        // of running underneath.
        let mut right = client.right - pad;
        let mut buttons_left = right;
        for (label, action) in buttons {
            let w = ui::text_width(dc, label, self.fonts.small) + self.s(30.0);
            let h = self.s(36.0);
            let r = ui::rect(right - w, self.s(18.0), right, self.s(18.0) + h);
            self.paint_button(dc, r, label, action.clone());
            right -= w + self.s(8.0);
            buttons_left = right + self.s(8.0);
        }
        let text_right = (buttons_left - self.s(14.0)).max(pad + self.s(80.0));
        ui::draw_text(
            dc,
            title,
            ui::rect(pad, self.s(12.0), text_right, self.s(46.0)),
            self.fonts.title,
            ui::TEXT,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        ui::draw_text(
            dc,
            subtitle,
            ui::rect(pad, self.s(44.0), text_right, self.s(68.0)),
            self.fonts.small,
            ui::TEXT_DIM,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        ui::line(dc, 0, header_h, client.right, header_h, ui::PANEL_ALT);
        header_h
    }

    fn paint_button(&mut self, dc: HDC, r: RECT, label: &str, action: Action) {
        let hover = self.hover_for(&action);
        let fill = if hover { ui::FOCUS_FILL } else { ui::PANEL };
        ui::fill_round_border(
            dc,
            r,
            fill,
            if hover { ui::ACCENT } else { ui::PANEL_ALT },
            self.s(7.0),
            1,
        );
        ui::draw_text(
            dc,
            label,
            r,
            self.fonts.small,
            ui::TEXT,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        self.hit(r, action);
    }

    fn paint_status(&mut self, dc: HDC, client: RECT, hint: &str) {
        let r = self.status_rect();
        ui::fill_rect(dc, r, ui::PANEL);
        ui::line(dc, 0, r.top, client.right, r.top, ui::PANEL_ALT);
        let left = if let Some((text, _)) = &self.toast {
            text.clone()
        } else if let Some(loading) = self.loading_text() {
            format!("{loading}...")
        } else {
            hint.to_string()
        };
        ui::draw_text(
            dc,
            &left,
            ui::rect(self.s(26.0), r.top, r.right - self.s(360.0), r.bottom),
            self.fonts.small,
            if self.toast.is_some() {
                ui::ACCENT
            } else {
                ui::TEXT_DIM
            },
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let right = if let Some(vlc) = &self.vlc {
            format!("VLC {}  \u{00b7}  guide: {} programmes", vlc.version(), self.epg.len())
        } else {
            "VLC not found - install VLC to play streams".to_string()
        };
        ui::draw_text(
            dc,
            &right,
            ui::rect(r.left + self.s(600.0), r.top, r.right - self.s(26.0), r.bottom),
            self.fonts.tiny,
            if self.vlc.is_none() { ui::ERROR } else { ui::TEXT_DIM },
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }

    // --------------------------------------------------------------- sources

    fn paint_sources(&mut self, dc: HDC, client: RECT) {
        let has_xtream = self.store.sources.iter().any(|source| source.is_xtream());
        let subtitle = if has_xtream {
            "IPTV for Windows \u{00b7} M3U, Xtream Codes, XMLTV \u{00b7} logins: xtream-logins.txt"
        } else {
            "IPTV for Windows \u{00b7} M3U, Xtream Codes, XMLTV"
        };
        let header_h = self.draw_header(
            dc,
            client,
            "Ferrix Player",
            subtitle,
            &[("Help", Action::Help), ("Logins file", Action::OpenLoginsFile)],
        );
        let pad = self.s(26.0);
        let gap = self.s(14.0);
        let button_h = self.s(50.0);
        let col_w = (client.right - pad * 2 - gap) / 2;
        let mut y = header_h + self.s(18.0);
        let actions = [
            ("Import M3U file", "I", Action::ImportM3u),
            ("Xtream server login", "X", Action::Xtream),
            ("XMLTV guide", "E", Action::EpgDialog),
            (
                if self.store.player_mode == PLAYER_EXTERNAL {
                    "Player: external VLC"
                } else {
                    "Player: built-in VLC"
                },
                "P",
                Action::TogglePlayerMode,
            ),
        ];
        for (i, (label, key, action)) in actions.iter().enumerate() {
            let col = i % 2;
            let row = i / 2;
            let x = pad + col as i32 * (col_w + gap);
            let yy = y + row as i32 * (button_h + gap);
            let r = ui::rect(x, yy, x + col_w, yy + button_h);
            let hover = self.hover_for(action);
            ui::fill_round_border(
                dc,
                r,
                if hover { ui::FOCUS_FILL } else { ui::PANEL },
                if hover { ui::ACCENT } else { ui::PANEL_ALT },
                self.s(9.0),
                1,
            );
            ui::draw_text(
                dc,
                label,
                ui::rect(r.left + self.s(16.0), r.top, r.right - self.s(44.0), r.bottom),
                self.fonts.bold,
                ui::TEXT,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            ui::draw_text(
                dc,
                &format!("[{key}]"),
                ui::rect(r.right - self.s(44.0), r.top, r.right - self.s(12.0), r.bottom),
                self.fonts.tiny,
                ui::TEXT_DIM,
                DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            self.hit(r, action.clone());
        }
        y += button_h * 2 + gap;

        if self.vlc.is_none() {
            let warn = ui::rect(pad, y, client.right - pad, y + self.s(34.0));
            ui::fill_round(dc, warn, ui::PANEL, self.s(7.0));
            ui::draw_text(
                dc,
                &format!("VLC not found. {}", self.vlc_error),
                ui::rect(warn.left + self.s(12.0), warn.top, warn.right - self.s(160.0), warn.bottom),
                self.fonts.small,
                ui::ERROR,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            let b = ui::rect(warn.right - self.s(146.0), warn.top + self.s(3.0), warn.right - self.s(6.0), warn.bottom - self.s(3.0));
            self.paint_button(dc, b, "Locate VLC", Action::LocateVlc);
            y += self.s(44.0);
        }

        ui::draw_text(
            dc,
            "PLAYLISTS",
            ui::rect(pad + self.s(2.0), y, client.right - pad, y + self.s(22.0)),
            self.fonts.tiny,
            ui::ACCENT,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        y += self.s(26.0);
        let list_bottom = self.status_rect().top - self.s(8.0);
        let row_h = self.s(66.0);
        let visible = ((list_bottom - y) / row_h).max(0) as usize;
        self.source_scroll = self
            .source_scroll
            .min(self.store.sources.len().saturating_sub(visible.max(1)));
        if self.source_cursor < self.source_scroll {
            self.source_scroll = self.source_cursor;
        } else if visible > 0 && self.source_cursor >= self.source_scroll + visible {
            self.source_scroll = self.source_cursor + 1 - visible;
        }
        if self.store.sources.is_empty() {
            ui::draw_text(
                dc,
                "No playlists yet. Import an M3U file, or sign in to an Xtream Codes account.",
                ui::rect(pad, y + self.s(18.0), client.right - pad, y + self.s(70.0)),
                self.fonts.body,
                ui::TEXT_DIM,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
        }
        let mut row_hits = Vec::new();
        for (i, source) in self.store.sources.iter().enumerate().skip(self.source_scroll).take(visible) {
            let yy = y + (i - self.source_scroll) as i32 * row_h;
            let r = ui::rect(pad, yy, client.right - pad, yy + row_h - self.s(6.0));
            let selected = i == self.source_cursor;
            let hover = self.hover_for(&Action::SourceRow(i));
            if selected || hover {
                ui::fill_round_border(
                    dc,
                    r,
                    if selected { ui::FOCUS_FILL } else { ui::PANEL },
                    if selected { ui::ACCENT } else { ui::PANEL_ALT },
                    self.s(8.0),
                    1,
                );
            } else {
                ui::fill_round(dc, r, ui::PANEL, self.s(8.0));
            }
            let kind = if source.is_xtream() {
                "Xtream account"
            } else {
                "M3U playlist"
            };
            ui::draw_text(
                dc,
                &source.name,
                ui::rect(r.left + self.s(18.0), r.top + self.s(10.0), r.right - self.s(140.0), r.top + self.s(36.0)),
                self.fonts.bold,
                ui::TEXT,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            ui::draw_text(
                dc,
                &format!(
                    "{kind}  \u{00b7}  {} channels",
                    self.store.channel_count(&source.id)
                ),
                ui::rect(r.left + self.s(18.0), r.top + self.s(34.0), r.right - self.s(140.0), r.bottom - self.s(6.0)),
                self.fonts.small,
                ui::TEXT_DIM,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            ui::draw_text(
                dc,
                if i == self.source_cursor { "ENTER" } else { "" },
                ui::rect(r.right - self.s(130.0), r.top, r.right - self.s(16.0), r.bottom),
                self.fonts.tiny,
                ui::ACCENT,
                DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            row_hits.push(Hit {
                rect: r,
                action: Action::SourceRow(i),
            });
        }
        self.hits.extend(row_hits);
        self.paint_status(
            dc,
            client,
            "I import  \u{00b7}  X Xtream  \u{00b7}  E guide  \u{00b7}  P player mode  \u{00b7}  Enter opens  \u{00b7}  Del removes",
        );
    }

    // ---------------------------------------------------------------- browse

    /// Compact guide for the previewed channel, shown under the channel name.
    fn paint_preview_guide(&mut self, dc: HDC, area: RECT) {
        let Some(channel) = self.selected_channel().cloned() else {
            return;
        };
        if self.viewing_local() {
            ui::draw_text(
                dc,
                "LOCAL FILE",
                ui::rect(area.left, area.top, area.right, area.top + self.s(18.0)),
                self.fonts.tiny,
                ui::ACCENT,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            let message = if self.store.local_dir.trim().is_empty() {
                "No folder chosen. Click the Local files group or press L to pick your movies folder.".to_string()
            } else {
                format!(
                    "{}\n\nPress Enter to watch · Esc back",
                    self.store.local_dir
                )
            };
            ui::draw_text(
                dc,
                &message,
                ui::rect(
                    area.left,
                    area.top + self.s(24.0),
                    area.right,
                    area.bottom,
                ),
                self.fonts.small,
                ui::TEXT_DIM,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
            return;
        }
        ui::draw_text(
            dc,
            "GUIDE",
            ui::rect(area.left, area.top, area.right, area.top + self.s(18.0)),
            self.fonts.tiny,
            ui::ACCENT,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        let mut programmes = self.epg.programmes(&channel);
        programmes.sort_by_key(|programme| programme.start);
        if programmes.is_empty() {
            ui::draw_text(
                dc,
                if self.store.epg_url.is_empty() {
                    "No guide loaded - press E in Sources"
                } else {
                    "No guide data for this channel"
                },
                ui::rect(
                    area.left,
                    area.top + self.s(24.0),
                    area.right,
                    area.top + self.s(68.0),
                ),
                self.fonts.small,
                ui::TEXT_DIM,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
            return;
        }
        let rows_top = area.top + self.s(22.0);
        let row_h = self.s(36.0);
        let capacity = ((area.bottom - rows_top) / row_h.max(1)).max(0) as usize;
        // Start at the current programme, or the next one. If the XMLTV data is
        // stale and every programme has already ended (which the full Guide
        // screen still displays), fall back to the most recent entries instead
        // of leaving the preview panel blank.
        let upcoming = programmes
            .iter()
            .position(|programme| programme.stop > self.now_ms);
        let start = upcoming.unwrap_or_else(|| programmes.len().saturating_sub(capacity));
        if upcoming.is_none() {
            ui::draw_text(
                dc,
                "no upcoming  \u{00b7}  latest shown",
                ui::rect(area.left, area.top, area.right, area.top + self.s(18.0)),
                self.fonts.tiny,
                ui::TEXT_DIM,
                DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
        }
        let time_w = self.s(94.0);
        for (index, programme) in programmes
            .iter()
            .skip(start)
            .take(capacity)
            .enumerate()
        {
            let y = rows_top + index as i32 * row_h;
            let row = ui::rect(area.left, y, area.right, y + row_h - self.s(2.0));
            let current = programme.covers(self.now_ms);
            if current {
                ui::fill_round(dc, row, ui::FOCUS_FILL, self.s(5.0));
                ui::fill_rect(
                    dc,
                    ui::rect(row.left, row.top, row.left + self.s(3.0), row.bottom),
                    ui::ACCENT,
                );
            }
            ui::draw_text(
                dc,
                &ui::local_range(programme.start, programme.stop),
                ui::rect(
                    row.left + self.s(8.0),
                    row.top,
                    row.left + self.s(8.0) + time_w,
                    row.bottom,
                ),
                self.fonts.tiny,
                if current { ui::ACCENT } else { ui::TEXT_DIM },
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            ui::draw_text(
                dc,
                &programme.title,
                ui::rect(
                    row.left + self.s(10.0) + time_w,
                    row.top,
                    row.right - self.s(4.0),
                    row.bottom,
                ),
                self.fonts.small,
                if current { ui::TEXT } else { ui::TEXT_GUIDE },
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
    }

    fn paint_browse(&mut self, dc: HDC, client: RECT) {
        let local_mode = self.viewing_local();
        let source_name = if local_mode {
            format!("\u{25B6} {}", self.local_folder_name())
        } else {
            self.current_source()
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Channels".to_string())
        };
        let subtitle = if local_mode {
            if self.store.local_dir.trim().is_empty() {
                "Local files  \u{00b7}  no folder chosen".to_string()
            } else {
                format!(
                    "{} local files  \u{00b7}  {}",
                    self.local_files.len(),
                    self.store.local_dir
                )
            }
        } else {
            format!("{} channels  \u{00b7}  guide: {} programmes", self.channels.len(), self.epg.len())
        };
        let header_h = self.draw_header(
            dc,
            client,
            &source_name,
            &subtitle,
            &[
                ("Help", Action::Help),
                ("Guide", Action::HeaderGuide),
                ("\u{2605} Favourites", Action::HeaderFavourites),
                ("Sources", Action::HeaderSources),
            ],
        );
        let pad = self.s(20.0);
        let gap = self.s(12.0);
        let top = header_h + self.s(12.0);
        let bottom = self.status_rect().top - self.s(10.0);
        let (groups_w, preview_w) = self.browse_panel_widths(client);
        let preview_x = client.right - pad - preview_w;
        let groups_x = pad;
        let channels_x = groups_x + groups_w + gap;
        let channels_w = (preview_x - gap - channels_x).max(self.s(160.0));
        let groups_r = ui::rect(groups_x, top, groups_x + groups_w, bottom);
        let channels_r = ui::rect(channels_x, top, channels_x + channels_w, bottom);
        let preview_r = ui::rect(preview_x, top, preview_x + preview_w, bottom);
        let groups_split = groups_r.right + gap / 2;
        let preview_split = preview_r.left - gap / 2;

        // Group rail.
        ui::fill_round(dc, groups_r, ui::PANEL, self.s(10.0));
        ui::draw_text(
            dc,
            "GROUPS",
            ui::rect(groups_r.left + self.s(14.0), groups_r.top + self.s(8.0), groups_r.right - self.s(14.0), groups_r.top + self.s(30.0)),
            self.fonts.tiny,
            ui::ACCENT,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        let group_row = self.s(44.0);
        let group_top = groups_r.top + self.s(32.0);
        // Reserve a row at the bottom of the Groups rail for local playback.
        let local_h = self.s(46.0);
        let group_bottom = groups_r.bottom - local_h;
        let group_visible = ((group_bottom - group_top) / group_row).max(0) as usize;
        // Keep the rail inside its content even when the wheel scrolled it
        // while the Channels pane had focus.
        self.group_scroll = self
            .group_scroll
            .min(self.groups.len().saturating_sub(group_visible.max(1)));
        if self.pane == Pane::Groups {
            if self.group_cursor < self.group_scroll {
                self.group_scroll = self.group_cursor;
            } else if group_visible > 0 && self.group_cursor >= self.group_scroll + group_visible {
                self.group_scroll = self.group_cursor + 1 - group_visible;
            }
        }
        let mut group_hits = Vec::new();
        for (i, group) in self.groups.iter().enumerate().skip(self.group_scroll).take(group_visible) {
            let yy = group_top + (i - self.group_scroll) as i32 * group_row;
            let r = ui::rect(groups_r.left + self.s(6.0), yy, groups_r.right - self.s(6.0), yy + group_row - self.s(2.0));
            let focused = self.pane == Pane::Groups && self.group_cursor == i;
            let active = self.group_index == i;
            let hover = self.hover_for(&Action::Group(i));
            if focused || hover || active {
                ui::fill_round_border(
                    dc,
                    r,
                    if focused { ui::FOCUS_FILL } else { ui::PANEL_ALT },
                    if focused { ui::ACCENT } else if active { ui::ACCENT_DARK } else { ui::PANEL_ALT },
                    self.s(6.0),
                    1,
                );
            }
            ui::draw_text(
                dc,
                &group.name,
                ui::rect(r.left + self.s(10.0), r.top, r.right - self.s(34.0), r.bottom),
                self.fonts.body,
                if active { ui::TEXT } else { ui::TEXT_DIM },
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            let count_text = if group.count > 0 {
                group.count.to_string()
            } else {
                String::new()
            };
            ui::draw_text(
                dc,
                &count_text,
                ui::rect(r.right - self.s(34.0), r.top, r.right - self.s(8.0), r.bottom),
                self.fonts.tiny,
                ui::TEXT_DIM,
                DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            group_hits.push(Hit {
                rect: r,
                action: Action::Group(i),
            });
        }
        self.hits.extend(group_hits);
        if group_visible > 0 || self.groups.is_empty() {
            ui::line(
                dc,
                groups_r.left + self.s(12.0),
                group_bottom + self.s(4.0),
                groups_r.right - self.s(12.0),
                group_bottom + self.s(4.0),
                ui::PANEL_ALT,
            );
        }
        let local_r = ui::rect(
            groups_r.left + self.s(8.0),
            groups_r.bottom - self.s(40.0),
            groups_r.right - self.s(8.0),
            groups_r.bottom - self.s(8.0),
        );
        let local_hover = self.hover_for(&Action::ChooseLocalFolder);
        ui::fill_round_border(
            dc,
            local_r,
            if local_hover { ui::FOCUS_FILL } else { ui::PANEL_ALT },
            if local_hover { ui::ACCENT } else { ui::PANEL_ALT },
            self.s(7.0),
            1,
        );
        ui::draw_text(
            dc,
            if self.store.local_dir.trim().is_empty() {
                "\u{25B6} Choose folder..."
            } else {
                "\u{25B6} Change folder..."
            },
            local_r,
            self.fonts.small,
            ui::TEXT,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        self.hit(local_r, Action::ChooseLocalFolder);

        // Channel list.
        ui::fill_round(dc, channels_r, ui::PANEL, self.s(10.0));
        let searching = self.searching();
        let list_label = if searching {
            format!("MATCHES  \u{00b7}  {}", self.filtered.len())
        } else if local_mode {
            format!("LOCAL FILES  \u{00b7}  {}", self.filtered.len())
        } else {
            format!("CHANNELS  \u{00b7}  {}", self.filtered.len())
        };
        // The label and the search box share the panel header. Give the box
        // room first and shorten the label (count only, or nothing) rather
        // than letting the box cover the count.
        let field_right = channels_r.right - self.s(10.0);
        let label_left = channels_r.left + self.s(16.0);
        let min_field = self.s(104.0);
        let full_w = ui::text_width(dc, &list_label, self.fonts.tiny);
        let (label_text, label_w) = if field_right - (label_left + full_w + self.s(14.0)) >= min_field {
            (list_label.clone(), full_w)
        } else {
            let short = format!("{}", self.filtered.len());
            let short_w = ui::text_width(dc, &short, self.fonts.tiny);
            if field_right - (label_left + short_w + self.s(14.0)) >= min_field {
                (short, short_w)
            } else {
                (String::new(), 0)
            }
        };
        let field_left = if label_w > 0 {
            label_left + label_w + self.s(14.0)
        } else {
            channels_r.left + self.s(8.0)
        };
        if !label_text.is_empty() {
            ui::draw_text(
                dc,
                &label_text,
                ui::rect(label_left, channels_r.top + self.s(8.0), field_left - self.s(6.0), channels_r.top + self.s(30.0)),
                self.fonts.tiny,
                ui::ACCENT,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        // Search box, right-aligned in the panel header.
        self.paint_search_field(
            dc,
            ui::rect(field_left, channels_r.top + self.s(5.0), field_right, channels_r.top + self.s(29.0)),
        );
        let row_h = self.s(68.0);
        let rows_top = channels_r.top + self.s(32.0);
        let rows_visible = ((channels_r.bottom - rows_top) / row_h).max(0) as usize;
        self.channel_scroll = self
            .channel_scroll
            .min(self.filtered.len().saturating_sub(rows_visible.max(1)));
        if self.channel_cursor < self.channel_scroll {
            self.channel_scroll = self.channel_cursor;
        } else if rows_visible > 0 && self.channel_cursor >= self.channel_scroll + rows_visible {
            self.channel_scroll = self.channel_cursor + 1 - rows_visible;
        }
        if self.filtered.is_empty() {
            let empty_text = if local_mode {
                if self.store.local_dir.trim().is_empty() {
                    "No movies folder chosen.\nClick the Local files group or press L to choose a folder."
                        .to_string()
                } else if !self.local_error.is_empty() {
                    self.local_error.clone()
                } else if self.local_files.is_empty() {
                    format!("No video or audio files found in {}.", self.store.local_dir)
                } else if searching {
                    format!("No local files match \u{201c}{}\u{201d}.", self.search_text.trim())
                } else {
                    "No files in this folder.".to_string()
                }
            } else if self.channels.is_empty() {
                "This playlist has no channels.".to_string()
            } else if searching {
                // The rail counts are search-aware, so point at them.
                let elsewhere = self.groups.first().map(|g| g.count).unwrap_or(0);
                if elsewhere > 0 && self.group_index != 0 {
                    format!(
                        "No matches in this group.\n{elsewhere} match All channels — pick a group on the left."
                    )
                } else {
                    format!("No channels match \u{201c}{}\u{201d}.", self.search_text.trim())
                }
            } else {
                "No channels in this group.".to_string()
            };
            ui::draw_text(
                dc,
                &empty_text,
                ui::rect(channels_r.left + self.s(16.0), rows_top + self.s(20.0), channels_r.right - self.s(16.0), channels_r.bottom - self.s(20.0)),
                self.fonts.body,
                ui::TEXT_DIM,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
        }
        let mut channel_hits = Vec::new();
        for (row, &index) in self.filtered.iter().enumerate().skip(self.channel_scroll).take(rows_visible) {
            let channel = if local_mode {
                &self.local_files[index]
            } else {
                &self.channels[index]
            };
            let yy = rows_top + (row - self.channel_scroll) as i32 * row_h;
            let r = ui::rect(channels_r.left + self.s(6.0), yy, channels_r.right - self.s(6.0), yy + row_h - self.s(4.0));
            let selected = row == self.channel_cursor;
            let hover = self.hover_for(&Action::Channel(row));
            if selected {
                ui::fill_round_border(dc, r, ui::FOCUS_FILL, ui::ACCENT, self.s(8.0), 1);
            } else if hover {
                ui::fill_round(dc, r, ui::PANEL_ALT, self.s(8.0));
            }
            let logo = ui::rect(r.left + self.s(12.0), r.top + self.s(14.0), r.left + self.s(52.0), r.top + self.s(54.0));
            // The real logo when it is available, the monogram tile otherwise.
            // The URL is cloned so the logo cache can be borrowed mutably while
            // the channel itself is still borrowed.
            let logo_url = channel.logo.clone();
            let drawn = match self.logos.peek(&logo_url) {
                Some(image) => image.draw(dc, logo),
                None => false,
            };
            if !drawn {
                self.logos.request(&logo_url);
                self.paint_monogram(dc, logo, channel);
            }
            let text_x = r.left + self.s(64.0);
            ui::draw_text(
                dc,
                &channel.name,
                ui::rect(text_x, r.top + self.s(8.0), r.right - self.s(56.0), r.top + self.s(34.0)),
                self.fonts.list,
                ui::TEXT,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            let now_next = if local_mode {
                String::new()
            } else {
                self.epg.now_next(channel, self.now_ms)
            };
            let has_now_next = !now_next.is_empty();
            let sub = if local_mode {
                format!("Local file  \u{00b7}  {}", channel.group)
            } else if has_now_next {
                now_next.clone()
            } else if !channel.group.is_empty() {
                channel.group.clone()
            } else {
                channel.url.clone()
            };
            ui::draw_text(
                dc,
                &sub,
                ui::rect(text_x, r.top + self.s(34.0), r.right - self.s(56.0), r.bottom - self.s(4.0)),
                self.fonts.small,
                if has_now_next { ui::TEXT_GUIDE } else { ui::TEXT_DIM },
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            let is_fav = if local_mode {
                false
            } else {
                self.current_source_id
                    .as_deref()
                    .map(|id| self.store.is_favourite(id, channel))
                    .unwrap_or(false)
            };
            if is_fav {
                ui::draw_text(
                    dc,
                    "\u{2605}",
                    ui::rect(r.right - self.s(46.0), r.top, r.right - self.s(14.0), r.bottom),
                    self.fonts.bold,
                    ui::ACCENT,
                    DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                );
            }
            channel_hits.push(Hit {
                rect: r,
                action: Action::Channel(row),
            });
        }
        self.hits.extend(channel_hits);

        // Preview panel.
        ui::fill_round(dc, preview_r, ui::PANEL, self.s(10.0));
        let inner_pad = self.s(14.0);
        let caption_r = ui::rect(
            preview_r.left + inner_pad,
            preview_r.top + self.s(8.0),
            preview_r.right - inner_pad,
            preview_r.top + self.s(30.0),
        );
        ui::draw_text(
            dc,
            "PREVIEW",
            caption_r,
            self.fonts.tiny,
            ui::ACCENT,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let muted = self.store.preview_muted;
        let label = if muted { "Unmute" } else { "Mute" };
        let button_w = ui::text_width(dc, label, self.fonts.tiny) + self.s(18.0);
        let button_r = ui::rect(
            caption_r.right - button_w,
            caption_r.top,
            caption_r.right,
            caption_r.bottom,
        );
        ui::draw_text(
            dc,
            if muted {
                "MUTED  \u{00b7}  click Unmute"
            } else {
                "SOUND ON  \u{00b7}  click Mute"
            },
            ui::rect(
                caption_r.left + self.s(58.0),
                caption_r.top,
                button_r.left - self.s(8.0),
                caption_r.bottom,
            ),
            self.fonts.tiny,
            ui::TEXT_DIM,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        self.paint_button(dc, button_r, label, Action::TogglePreviewMute);
        let video_w = preview_r.right - preview_r.left - inner_pad * 2;
        let video_h = (video_w as f32 * 9.0 / 16.0).round() as i32;
        let video_r = ui::rect(
            preview_r.left + inner_pad,
            preview_r.top + self.s(36.0),
            preview_r.left + inner_pad + video_w,
            preview_r.top + self.s(36.0) + video_h,
        );
        self.preview_rect = video_r;
        ui::fill_rect(dc, video_r, ui::BLACK);
        ui::frame_rect(dc, video_r, ui::PANEL_ALT, 1);
        let preview_status = self.preview_status.clone();
        match &preview_status {
            PreviewStatus::Connecting => {
                ui::draw_text(
                    dc,
                    "Connecting...",
                    video_r,
                    self.fonts.small,
                    ui::TEXT_DIM,
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                );
            }
            PreviewStatus::Playing => {}
            PreviewStatus::Failed(message) => {
                self.paint_preview_message(dc, video_r, message);
            }
            PreviewStatus::NoVlc => {
                self.paint_preview_message(dc, video_r, "VLC not found");
            }
            PreviewStatus::Idle => {
                if self.selected_channel().is_none() {
                    self.paint_preview_message(dc, video_r, "Select a channel");
                }
            }
        }

        let info_top = video_r.bottom + self.s(12.0);
        if let Some(channel) = self.selected_channel() {
            ui::draw_text(
                dc,
                &channel.name,
                ui::rect(preview_r.left + inner_pad, info_top, preview_r.right - inner_pad, info_top + self.s(46.0)),
                self.fonts.preview,
                ui::TEXT,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            ui::draw_text(
                dc,
                channel.display_group(),
                ui::rect(preview_r.left + inner_pad, info_top + self.s(46.0), preview_r.right - inner_pad, info_top + self.s(66.0)),
                self.fonts.small,
                ui::TEXT_DIM,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            let guide_area = ui::rect(
                preview_r.left + inner_pad,
                info_top + self.s(72.0),
                preview_r.right - inner_pad,
                preview_r.bottom - self.s(46.0),
            );
            self.paint_preview_guide(dc, guide_area);
        } else {
            ui::draw_text(
                dc,
                "Select a channel",
                ui::rect(preview_r.left + inner_pad, info_top, preview_r.right - inner_pad, info_top + self.s(40.0)),
                self.fonts.preview,
                ui::TEXT,
                DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
            );
            ui::draw_text(
                dc,
                "Highlight a channel to see it here.",
                ui::rect(preview_r.left + inner_pad, info_top + self.s(44.0), preview_r.right - inner_pad, info_top + self.s(72.0)),
                self.fonts.small,
                ui::TEXT_DIM,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
        }
        let hint = "Enter watch  \u{00b7}  F favourite  \u{00b7}  G guide  \u{00b7}  L folder  \u{00b7}  R retry";
        ui::draw_text(
            dc,
            hint,
            ui::rect(preview_r.left + inner_pad, preview_r.bottom - self.s(40.0), preview_r.right - inner_pad, preview_r.bottom - self.s(10.0)),
            self.fonts.tiny,
            ui::TEXT_DIM,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );
        self.paint_splitter(
            dc,
            groups_split,
            top,
            bottom,
            Action::ResizeGroups,
            ResizeTarget::Groups,
        );
        self.paint_splitter(
            dc,
            preview_split,
            top,
            bottom,
            Action::ResizePreview,
            ResizeTarget::Preview,
        );

        self.paint_status(
            dc,
            client,
            "\u{2191}\u{2193} channels  \u{00b7}  \u{2190} groups  \u{00b7}  / search  \u{00b7}  Enter watch  \u{00b7}  F favourite  \u{00b7}  G guide  \u{00b7}  L folder  \u{00b7}  S sources",
        );
        self.sync_preview_window();
    }

    /// Current group-rail and preview widths, clamped to leave room for the
    /// channel list. A stored width of 0 means "use the default".
    fn browse_panel_widths(&self, client: RECT) -> (i32, i32) {
        let pad = self.s(20.0);
        let gap = self.s(12.0);
        let available = (client.right - pad * 2).max(1);
        let mut groups_w = if self.store.groups_width > 0 {
            self.s(self.store.groups_width as f32)
        } else {
            self.s(196.0)
        };
        let mut preview_w = if self.store.preview_width > 0 {
            self.s(self.store.preview_width as f32)
        } else {
            ((client.right as f32) * 0.32)
                .clamp(self.s(280.0) as f32, self.s(470.0) as f32) as i32
        };
        groups_w = groups_w.clamp(self.s(140.0), self.s(360.0));
        preview_w = preview_w.clamp(self.s(220.0), self.s(650.0));
        let min_channels = self.s(200.0);
        let max_side = (available - min_channels - gap * 2).max(self.s(240.0));
        if groups_w + preview_w > max_side {
            let over = groups_w + preview_w - max_side;
            let take = over.min((preview_w - self.s(220.0)).max(0));
            preview_w -= take;
            let over = over - take;
            groups_w -= over.min((groups_w - self.s(140.0)).max(0));
        }
        (groups_w.max(self.s(120.0)), preview_w.max(self.s(180.0)))
    }

    fn paint_splitter(
        &mut self,
        dc: HDC,
        x: i32,
        top: i32,
        bottom: i32,
        action: Action,
        target: ResizeTarget,
    ) {
        let active = self.resize_drag == Some(target) || self.hover_for(&action);
        let color = if active { ui::ACCENT } else { ui::PANEL_ALT };
        ui::fill_rect(
            dc,
            ui::rect(
                x - self.s(1.0),
                top + self.s(4.0),
                x + self.s(1.0),
                bottom - self.s(4.0),
            ),
            color,
        );
        let mid = (top + bottom) / 2;
        ui::fill_round(
            dc,
            ui::rect(
                x - self.s(2.0),
                mid - self.s(14.0),
                x + self.s(2.0),
                mid + self.s(14.0),
            ),
            color,
            self.s(2.0),
        );
        self.hit(
            ui::rect(x - self.s(6.0), top, x + self.s(6.0), bottom),
            action,
        );
    }

    /// The search box in the channel panel header: placeholder, query, caret and
    /// a clear button. Registers its own hit areas.
    fn paint_search_field(&mut self, dc: HDC, r: RECT) {
        let focused = self.search_focused;
        ui::fill_round_border(
            dc,
            r,
            ui::BG,
            if focused { ui::ACCENT } else { ui::PANEL_ALT },
            self.s(6.0),
            1,
        );
        let clear_w = if self.search_text.is_empty() { 0 } else { self.s(22.0) };
        let text_r = ui::rect(
            r.left + self.s(8.0),
            r.top,
            r.right - self.s(6.0) - clear_w,
            r.bottom,
        );
        if self.search_text.is_empty() {
            let placeholder = if (r.right - r.left) < self.s(120.0) {
                "Search\u{2026}"
            } else {
                "Search channels  ( / )"
            };
            ui::draw_text(
                dc,
                placeholder,
                text_r,
                self.fonts.small,
                ui::TEXT_DIM,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        } else {
            ui::draw_text(
                dc,
                &self.search_text,
                text_r,
                self.fonts.small,
                ui::TEXT,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        if focused {
            // A solid caret at the end of the text; blinking would mean
            // repainting the whole window twice a second.
            let w = ui::text_width(dc, &self.search_text, self.fonts.small);
            let x = (text_r.left + w + self.s(1.0)).min(text_r.right - self.s(2.0));
            let caret_w = self.s(1.5).max(1);
            ui::fill_rect(
                dc,
                ui::rect(x, r.top + self.s(5.0), x + caret_w, r.bottom - self.s(5.0)),
                ui::ACCENT,
            );
        }
        self.hit(r, Action::FocusSearch);
        if clear_w > 0 {
            let x = ui::rect(r.right - clear_w - self.s(2.0), r.top, r.right - self.s(2.0), r.bottom);
            ui::draw_text(
                dc,
                "\u{00d7}",
                x,
                self.fonts.small,
                if self.hover_for(&Action::ClearSearch) { ui::ACCENT } else { ui::TEXT_DIM },
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            // Added last so hit_at (which scans in reverse) prefers it.
            self.hit(x, Action::ClearSearch);
        }
    }

    fn paint_monogram(&self, dc: HDC, r: RECT, channel: &Channel) {
        let mut hash: u32 = 0;
        for b in channel.name.as_bytes() {
            hash = hash.wrapping_mul(31).wrapping_add(*b as u32);
        }
        let palette = [
            ui::rgb(54, 78, 110),
            ui::rgb(92, 66, 110),
            ui::rgb(110, 82, 54),
            ui::rgb(54, 100, 82),
            ui::rgb(104, 54, 66),
            ui::rgb(62, 90, 100),
        ];
        let color = palette[(hash as usize) % palette.len()];
        ui::fill_round(dc, r, color, self.s(7.0));
        let letter = channel
            .name
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());
        ui::draw_text(
            dc,
            &letter,
            r,
            self.fonts.bold,
            ui::TEXT,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
    }

    fn paint_preview_message(&mut self, dc: HDC, r: RECT, message: &str) {
        ui::draw_text(
            dc,
            message,
            ui::rect(r.left + self.s(16.0), r.top, r.right - self.s(16.0), r.bottom),
            self.fonts.small,
            ui::TEXT_DIM,
            DT_CENTER | DT_WORDBREAK | DT_VCENTER | DT_NOPREFIX,
        );
        if matches!(self.preview_status, PreviewStatus::Failed(_)) {
            let b = ui::rect(
                r.left + (r.right - r.left) / 2 - self.s(52.0),
                r.bottom - self.s(40.0),
                r.left + (r.right - r.left) / 2 + self.s(52.0),
                r.bottom - self.s(12.0),
            );
            self.paint_button(dc, b, "Retry", Action::RetryPreview);
        }
    }

    fn paint_help(&mut self, dc: HDC, client: RECT) {
        let header_h = self.draw_header(
            dc,
            client,
            "Help",
            "Keyboard / mouse guide  \u{00b7}  help.png",
            &[("Close", Action::CloseHelp)],
        );
        let status = self.status_rect();
        let content = ui::rect(0, header_h, client.right, status.top);
        ui::fill_rect(dc, content, ui::BG);
        if let Some(image) = &self.help_image {
            let pad = self.s(18.0);
            let available_w = (client.right - pad * 2).max(1);
            let available_h = (content.bottom - content.top - pad * 2).max(1);
            let scale = (available_w as f32 / image.width.max(1) as f32)
                .min(available_h as f32 / image.height.max(1) as f32);
            let w = ((image.width as f32) * scale).round() as i32;
            let h = ((image.height as f32) * scale).round() as i32;
            let x = (client.right - w) / 2;
            let y = content.top + ((content.bottom - content.top) - h) / 2;
            let r = ui::rect(x, y, x + w, y + h);
            let border = self.s(6.0);
            let panel = ui::rect(
                r.left - border,
                r.top - border,
                r.right + border,
                r.bottom + border,
            );
            ui::fill_round(dc, panel, ui::PANEL, self.s(6.0));
            ui::draw_bitmap(dc, image.bitmap, image.width, image.height, r);
            ui::frame_rect(dc, panel, ui::PANEL_ALT, 1);
        } else {
            ui::draw_text(
                dc,
                &self.help_error,
                ui::rect(
                    self.s(40.0),
                    content.top + self.s(40.0),
                    client.right - self.s(40.0),
                    content.bottom - self.s(40.0),
                ),
                self.fonts.body,
                ui::ERROR,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
        }
        self.paint_status(dc, client, "Esc close  \u{00b7}  F1 help");
    }

    fn paint_player_screen(&mut self, dc: HDC, client: RECT) {
        let channel = self.player_channel.clone().unwrap_or_default();
        let now_next = self.epg.now_next(&channel, self.now_ms);
        let header_h = self.draw_header(
            dc,
            client,
            &channel.name,
            &now_next,
            &[("Help", Action::Help), ("Back", Action::HeaderBack)],
        );
        let status_top = self.status_rect().top;
        let video_r = ui::rect(
            0,
            header_h,
            client.right,
            status_top.max(header_h + 1),
        );
        ui::fill_rect(dc, video_r, ui::BLACK);
        let show_video = self.player_player.is_some() && self.player_message.is_empty();
        if show_video {
            unsafe {
                SetWindowPos(
                    self.video_hwnd,
                    std::ptr::null_mut(),
                    video_r.left,
                    video_r.top,
                    (video_r.right - video_r.left).max(1),
                    (video_r.bottom - video_r.top).max(1),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                ShowWindow(self.video_hwnd, SW_SHOWNA);
            }
        } else {
            self.hide_preview_window();
            let message = if !self.player_message.is_empty() {
                self.player_message.clone()
            } else if self.player_player.is_none() {
                "Ready".to_string()
            } else {
                "Playback unavailable".to_string()
            };
            let mid = video_r.top + (video_r.bottom - video_r.top) / 2;
            ui::draw_text(
                dc,
                &message,
                ui::rect(
                    video_r.left + self.s(40.0),
                    mid - self.s(40.0),
                    video_r.right - self.s(40.0),
                    mid + self.s(10.0),
                ),
                self.fonts.body,
                ui::ERROR,
                DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
            );
            let b = ui::rect(
                video_r.left + (video_r.right - video_r.left) / 2 - self.s(52.0),
                mid + self.s(26.0),
                video_r.left + (video_r.right - video_r.left) / 2 + self.s(52.0),
                mid + self.s(62.0),
            );
            self.paint_button(dc, b, "Retry", Action::RetryPlayer);
        }
        let hint = self.player_hint();
        self.paint_status(dc, client, &hint);
    }

    // ----------------------------------------------------------------- guide

    fn paint_guide(&mut self, dc: HDC, client: RECT) {
        let channel_name = self
            .guide_channel
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "Guide".to_string());
        let subtitle = self
            .guide_channel
            .as_ref()
            .map(|c| c.display_group().to_string())
            .unwrap_or_default();
        let header_h = self.draw_header(
            dc,
            client,
            &channel_name,
            &subtitle,
            &[
                ("Help", Action::Help),
                ("Refresh", Action::HeaderRefresh),
                ("Back", Action::HeaderBack),
            ],
        );
        let pad = self.s(26.0);
        let top = header_h + self.s(12.0);
        let bottom = self.status_rect().top - self.s(10.0);
        let list_r = ui::rect(pad, top, client.right - pad, bottom);
        ui::fill_round(dc, list_r, ui::PANEL, self.s(10.0));
        if self.guide_programmes.is_empty() {
            ui::draw_text(
                dc,
                if self.loading_epg {
                    "Loading the guide..."
                } else {
                    "No guide data for this channel.\n\nPress R (or Refresh) to load the XMLTV guide."
                },
                ui::rect(list_r.left + self.s(26.0), list_r.top + self.s(30.0), list_r.right - self.s(26.0), list_r.bottom - self.s(30.0)),
                self.fonts.body,
                ui::TEXT_DIM,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
        }
        let row_h = self.s(74.0);
        let rows_visible = ((list_r.bottom - list_r.top - self.s(12.0)) / row_h).max(0) as usize;
        self.guide_scroll = self
            .guide_scroll
            .min(self.guide_programmes.len().saturating_sub(rows_visible.max(1)));
        if self.guide_cursor < self.guide_scroll {
            self.guide_scroll = self.guide_cursor;
        } else if rows_visible > 0 && self.guide_cursor >= self.guide_scroll + rows_visible {
            self.guide_scroll = self.guide_cursor + 1 - rows_visible;
        }
        let now = core::now_ms();
        for (i, programme) in self
            .guide_programmes
            .iter()
            .enumerate()
            .skip(self.guide_scroll)
            .take(rows_visible)
        {
            let yy = list_r.top + self.s(8.0) + (i - self.guide_scroll) as i32 * row_h;
            let r = ui::rect(list_r.left + self.s(8.0), yy, list_r.right - self.s(8.0), yy + row_h - self.s(4.0));
            let current = programme.covers(now);
            if current {
                ui::fill_round(dc, r, ui::NOW_BG, self.s(7.0));
                let bar = ui::rect(r.left, r.top + self.s(8.0), r.left + self.s(3.0), r.bottom - self.s(8.0));
                ui::fill_rect(dc, bar, ui::ACCENT);
            } else if i == self.guide_cursor {
                ui::fill_round(dc, r, ui::FOCUS_FILL, self.s(7.0));
            }
            ui::draw_text(
                dc,
                &ui::local_range(programme.start, programme.stop),
                ui::rect(r.left + self.s(18.0), r.top + self.s(8.0), r.left + self.s(150.0), r.top + self.s(34.0)),
                self.fonts.small,
                if current { ui::ACCENT } else { ui::TEXT_GUIDE },
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            ui::draw_text(
                dc,
                &programme.title,
                ui::rect(r.left + self.s(160.0), r.top + self.s(6.0), r.right - self.s(18.0), r.top + self.s(36.0)),
                self.fonts.bold,
                ui::TEXT,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            if !programme.description.is_empty() {
                ui::draw_text(
                    dc,
                    &programme.description,
                    ui::rect(r.left + self.s(160.0), r.top + self.s(36.0), r.right - self.s(18.0), r.bottom - self.s(4.0)),
                    self.fonts.small,
                    ui::TEXT_DIM,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
        }
        self.paint_status(
            dc,
            client,
            "\u{2191}\u{2193} browse programmes  \u{00b7}  R refresh guide  \u{00b7}  Esc back",
        );
    }
    pub fn window_scale(&self) -> f32 {
        self.scale
    }

    pub fn on_dpi_changed(&mut self) {
        let scale = ui::scale_for(self.hwnd).max(0.8);
        if (scale - self.scale).abs() > 0.01 {
            self.scale = scale;
            self.fonts.destroy();
            self.fonts = Fonts::create(scale);
            self.invalidate();
        }
    }


}
