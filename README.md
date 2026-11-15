# Ferrix Player for Windows (Rust)

**Download:** [Latest release](https://github.com/PaulRichards0n/ferrix-player-windows/releases/latest) · **Website:** [paulrichards0n.github.io/ferrix-player](https://paulrichards0n.github.io/ferrix-player/)

A native **Windows IPTV player** written in Rust against the Win32 API.
No GUI toolkit, no JSON/XML crates, no runtime installer: a single ~465 KB
`FerrixPlayer.exe` plus the VLC installation you already use for playback.

![Sources](screenshots/01-sources.png)

## Features

| Feature | Where |
|---|---|
| M3U / M3U8 playlist import (native file picker) | **Sources → Import M3U file** |
| Xtream Codes login (live categories + streams); details saved and prefilled | **Sources → Xtream server login** |
| Channel groups + All / Favourites rail | Browse screen, left column |
| Favourites (starred, filterable, persisted) | `F` on a channel, or **★ Favourites** |
| Resizable Groups / Channels / Preview panels | Drag the divider handles; double-click one to reset |
| Live preview of the highlighted channel (muted by default, with **Unmute/Mute**), guide list underneath | Browse screen, right-hand panel |
| XMLTV guide: now/next in the list, preview guide, and a full programme screen | **G** on a channel, or **Guide** |
| Built-in player with VLC's engine — **inside the main window**, no pop-up | **Enter** on a channel |
| External player (a normal VLC window) | **Sources → Player**, or **P** |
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
| G | Open the guide for the selected channel |
| S | Sources screen |
| Esc | Back (player: back to the browser; guide: browse; browse: sources) |
| R | Retry a failed preview / refresh the guide |
| M | Browse: mute/unmute the preview · Player: mute |
| F1 | Open/close help (`help.png`) |
| I / X / E / P | Sources: import, Xtream, guide, player mode |
| Delete | Sources: remove the selected playlist |
| Space / ↑ ↓ / F11 | Player: pause, volume, fullscreen (the main window) |
| Mouse | Click rows/buttons; double-click a channel to play |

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

- 33 unit tests (JSON reader/writer, M3U parser, XMLTV parser with timezones and
  entities, Xtream URL/JSON helpers, EPG matching, store round-trip, Xtream
  login-file export).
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

- **Channel logos are monogram tiles**, not remote images. Remote logos are not
  downloaded.
- The preview starts muted and is stopped while the full player is open, so only
  one VLC media player decodes at a time.
- The interface is designed for a desktop/TV screen; on a very small window the
  preview column gets tight.
- No recording, timeshift, VOD or catch-up.
- The Xtream password is stored in the app's local JSON **and in
  `xtream-logins.txt`**, both unencrypted. Delete the text file if you do not
  want a plain-text copy.
- 64-bit build: it needs the 64-bit `libvlc.dll`.

