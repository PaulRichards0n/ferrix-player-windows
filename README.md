# Ferrix Player for Windows (Rust)

**Download:** [Latest release](https://github.com/PaulRichards0n/ferrix-player-windows/releases/latest) · **Website:** [paulrichards0n.github.io/ferrix-player](https://paulrichards0n.github.io/ferrix-player/)

A native **Windows IPTV player** written in Rust against the Win32 API.
No GUI toolkit, no JSON/XML crates, no runtime installer: a single ~535 KB
`FerrixPlayer.exe` plus the VLC installation you already use for playback.

![Sources](screenshots/01-sources.png)

## What's new in 1.1.0

- **Local movies folder**: the Groups rail now has a **▶ Local files** group and
  a **Choose folder...** button (or press **L**). Pick the folder where your
  movies are stored and its media files appear in the Channels column, ready to
  preview, search and play. The folder is remembered between launches.
- **Large XMLTV guides are no longer cut off at 40,000 programmes** — the limit
  is now 500,000, with streaming guide-cache reads/writes and a faster parser.
- **Reliability fixes**: safer libVLC shutdown/reload, corrupt `store.json` is
  backed up instead of overwritten, atomic Xtream login export, logo cache
  entries reload after eviction, and external VLC windows are cleaned up.
- **Hardening**: bounded gzip decompression and downloads, UTF-16 guide
  support, stricter URL/credential redaction, and parser fixes for XMLTV CDATA,
  tag/attribute boundaries and M3U attributes.

## Features

| Feature | Where |
|---|---|
| M3U / M3U8 playlist import (native file picker) | **Sources → Import M3U file** |
| Xtream Codes login (live categories + streams); details saved and prefilled | **Sources → Xtream server login** |
| Channel groups + All / Favourites rail | Browse screen, left column |
| Channel search: live filter on name or group, inside the selected group | Browse screen, channel panel header — **/** or **Ctrl+F** |
| Favourites (starred, filterable, persisted) | `F` on a channel, or **★ Favourites** |
| Resizable Groups / Channels / Preview panels | Drag the divider handles; double-click one to reset |
| Live preview of the highlighted channel (muted by default, with **Unmute/Mute**), guide list underneath | Browse screen, right-hand panel |
| XMLTV guide: now/next in the list, preview guide, and a full programme screen | **G** on a channel, or **Guide** |
| Built-in player with VLC's engine — **inside the main window**, no pop-up | **Enter** on a channel |
| Channel zapping in the player: jump to the next/previous channel of the list on screen | **PgUp / PgDn** (or **← / →**) while playing |
| Channel logos, downloaded on demand and cached; monogram tile as fallback | Browse screen, channel rows |
| External player (a normal VLC window) | **Sources → Player**, or **P** |
| Browse a local movies folder (media files listed as channels and played in built-in or external VLC) | **Groups** → **▶ Local files / Choose folder...**, or **L** |
| Gzip XMLTV (`.xml.gz`) | **Sources → XMLTV guide** |
| In-app help image (`help.png`), button on every screen | **Help** in the header, or **F1** |

| Browse + live preview + guide | Built-in player (same window) |
|---|---|
| ![Browse](screenshots/02-browse.png) | ![Player](screenshots/03-player.png) |

![Guide](screenshots/04-guide.png)

![Help](screenshots/05-help.png)

## Requirements

- Windows 10 or 11, 64-bit.
- **VLC 3.x (64-bit)**, installed in the usual place (`C:\Program Files\VideoLAN\VLC`)
  or on `PATH`. The app loads `libvlc.dll` from that installation for decoding.
  If you have a 32-bit VLC, install the 64-bit build too (or use the 32-bit
  variant — see *Building*).
- No other runtime: the executable uses only Windows system DLLs and `libvlc.dll`.
  `help.png` is decoded by the built-in Windows GDI+ (no extra install).

VLC is used **in-process** (libVLC) for both the preview and the built-in player;
no VLC windows, playlist or interface are shown. The external-player mode starts
a normal VLC window instead.

libVLC runs with the dummy interface, and every playback gets a render window
of its own: libVLC refuses to put a second video output into a window that the
first one still holds, and opens a window of its own when that happens. That
is why switching channel never pops a VLC window next to the app.

## Run

1. Copy `dist\FerrixPlayer.exe`, `dist\app.ico` and `dist\help.png` anywhere
   (keep them together).
2. Start `FerrixPlayer.exe`.
3. **Import M3U file** (or **Xtream server login**).
4. Paste your XMLTV guide URL/file with **XMLTV guide**.
5. Highlight channels in the list; the right-hand panel previews them, with that
   channel's current/upcoming programmes underneath (the current one is
   highlighted; **G** opens the full guide). The preview starts **muted** — click
   **Unmute** in the preview header (or press **M**) to hear it, and **Mute** to
   silence it again. If your EPG only has past entries for a channel, the preview
   shows the latest ones with “no upcoming · latest shown” instead of an empty
   panel. Press **Enter** to watch in the app's own window (the channel lists
   make way for the video; **Esc** brings them back).
6. Press **Help** (or **F1**) any time to show the illustrated keyboard/mouse
   guide; **Esc** closes it.

Resize the three Browse columns by dragging the vertical divider handles between
**Groups / Channels** and **Channels / Preview**; drag left to give the channel
list more room, or right to widen the preview. The widths are remembered.
**Double-click** a divider to return to the default layout.

If VLC is not found automatically, use **Sources → Locate VLC** and pick
`vlc.exe`; the path is remembered.

### Xtream login details

A successful Xtream login is written to `xtream-logins.txt` in the data
directory, and the file is refreshed when a source is added or removed. It is a
plain-text export of every Xtream account (server, username, password), meant for
your own records:

```ini
[xtream 1]
name=Provider
server=http://example.com:8080
username=alice
password=secret
id=xtream-...
```

The **Xtream server login** dialog is prefilled with the most recent account, so
a reconnect is one click. The details are written **as soon as you press OK**,
not only after the server answers — if the login cannot complete, they appear in
an `[xtream unconfirmed]` section so they are not lost. The file is a convenience
copy — the app manages the accounts through *Sources* (remove one there with
**Delete**).

The **Sources** header has a **Logins file** button that opens the export
directly. Keep it private: it contains the password in clear text.

### Keyboard / mouse

| Key | Action |
|---|---|
| ↑ / ↓ | Move in the focused list (channels or groups) |
| ← / → | Switch focus between groups and channels |
| Enter | Open playlist / play the selected channel |
| F | Toggle favourite for the selected channel |
| / or Ctrl+F | Focus the channel search box (Esc clears it and gives the keys back to the lists) |
| G | Open the guide for the selected channel |
| L | Browse: choose the local movies folder (its media files appear in the channel column) |
| S | Sources screen |
| Esc | Back (player: back to the browser; guide: browse; browse: sources) |
| R | Retry a failed preview / refresh the guide |
| M | Browse: mute/unmute the preview · Player: mute |
| F1 | Open/close help (`help.png`) |
| I / X / E / P | Sources: import, Xtream, guide, player mode |
| Delete | Sources: remove the selected playlist |
| Space / ↑ ↓ / F11 | Player: pause, volume, fullscreen (the main window) |
| PgUp / PgDn (or ← / →) | Player: previous / next channel (zapping) |
| Mouse | Click rows/buttons; double-click a channel to play; wheel scrolls the list under the pointer |

### Help

Every screen's header has a **Help** button (the keyboard shortcut is **F1**).
It displays `help.png`, scaled to fit the window; **Esc** or the **Close** button
returns to what you were doing. The app looks for the image next to
`FerrixPlayer.exe`, then in its data folder. Replace `help.png` with your own
image (PNG, JPG, …) and it is picked up the next time Help is opened.

### Command line

```
FerrixPlayer.exe [--data-dir <dir>] [--playlist <file.m3u>] [--epg <url-or-file>] [--vlc <vlc.exe>]
```

- `--data-dir` keeps settings/caches in a custom folder (portable use, tests).
- `--playlist` imports and opens a playlist on startup.
- `--epg` sets and loads the XMLTV guide on startup (HTTP(S), local file or `.xml.gz`).
- `--vlc` overrides VLC auto-detection.

Defaults to `%APPDATA%\FerrixPlayer` (an existing legacy profile is reused
automatically). Channels, sources, favourites, the guide cache,
`xtream-logins.txt` and the log (`ferrix.log`) live there. If that
folder cannot be written (locked profile, policy, sandbox), the app falls back to
a `data` folder beside the executable and logs the switch; the **Logins file**
button always opens the file actually in use.

> **Back up that `data` folder if the app uses it.** It is your live profile
> (`store.json`, `epg_cache.json`, `xtream-logins.txt`), not an installer
> artifact. Do not delete it when replacing the executable.

## Building

Requires a Rust toolchain (1.75+) and a Windows MSVC target:

```powershell
cargo test
cargo build --release
```

or run `pwsh -File build.ps1`, which tests, builds and copies
`FerrixPlayer.exe` + `app.ico` into `dist\`.

The only crate dependency is [`windows-sys`](https://crates.io/crates/windows-sys)
(bindings only). HTTP(S) uses WinHTTP, drawing uses GDI, and playback uses the
`libvlc` C API loaded at runtime with `LoadLibraryEx`. Gzip guides are unpacked
through .NET's `GZipStream` hosted by Windows PowerShell (present on every
supported Windows version), so no decompression crate is linked. The Windows app
follows a dependency-free design.

## Verified

- 68 unit tests (JSON reader/writer, M3U parser and attribute boundaries, XMLTV
  parser with timezones, entities, CDATA and tag boundaries, Xtream URL/JSON
  helpers and host normalisation, EPG matching, channel search matching, logo
  cache naming, local media folder listing, GDI+ image decoding and drawing,
  store round-trip, corrupt-store backup, streaming/truncated guide cache,
  atomic file replacement, gzip round-trip and scratch-file cleanup, UTF-16
  text decoding, `file://` decoding, Xtream login-file export). One network
  test is `#[ignore]`d and runs with `cargo test -- --ignored`.
- Exercised on Windows 11 with VLC 3.0.24: M3U import, groups/favourites, XMLTV
  now/next + guide, **live muted preview with the channel guide underneath**, the
  built-in player **inside the main window** (only one top-level window; no
  pop-out), fullscreen toggle and restore, gzip XMLTV, HTTP guide fetch,
  retry/fallback for a dead URL, native dialogs, dark title bar, and the **in-app
  help overlay** (Help button, F1, Esc).
- Xtream login was exercised end-to-end against a local fake Xtream server over
  HTTP: player_api.php login, categories, streams, a channel preview, the
  **xtream-logins.txt export**, and the prefilled login dialog. A live provider
  account was not available. Outbound HTTPS could not be tested in the build
  sandbox; HTTP and local files work.
- Real MPEG-TS/HLS playback depends on VLC and the box's codecs. The screenshots
  use a generated test card as the stream.

## Known limitations

- **Channel logos are fetched on demand** from the playlist's `tvg-logo` /
  `stream_icon` URL, cached in the data folder and reused after a restart.
  Only the logos that reach the screen are downloaded; a missing or broken
  logo falls back to the monogram tile.
- The preview starts muted and is stopped while the full player is open, so
  usually only one VLC media player decodes at a time. While a channel is being
  swapped the old player is still shutting down in the background, so two can
  overlap for a moment. Each playback gets its own render window, so the two
  never fight over the same one.
- The interface is designed for a desktop/TV screen; on a very small window the
  preview column gets tight.
- No recording, timeshift, VOD or catch-up.
- The Local files group lists media files directly inside the chosen folder;
  subfolders are not scanned.
- The Xtream password is stored in the app's local JSON **and in
  `xtream-logins.txt`**, both unencrypted. Delete the text file if you do not
  want a plain-text copy.
- 64-bit build: it needs the 64-bit `libvlc.dll`.
