# TerminalDrome

![](https://codeberg.org/thafaker/TerminalDrome/raw/branch/main/terminaldrome_0.9.5.png)

A terminal-based music client for [Navidrome](https://www.navidrome.org/) (and other Subsonic-compatible servers) and Bandcamp, written in Rust.

```
    _______                  _             _
   |__   __|                (_)           | |
      | | ___ _ __ _ __ ___  _ _ __   __ _| |
      | |/ _ \ '__| '_ ` _ \| | '_ \ / _` | |
      | |  __/ |  | | | | | | | | | | (_| | |
    __|_|\___|_|  |_| |_| |_|_|_| |_|\__,_|_|
   |  __ \  w. Bandcamp, Playlists & Lyrics
   | |  | |_ __ ___  _ __ ___   ___
   | |  | | '__/ _ \| '_ ` _ \ / _ \
   | |__| | | | (_) | | | | | |  __/
   |_____/|_|  \___/|_| |_| |_|\___|

by Jan Montag
```

---

## Getting Started with TerminalDrome

I wrote a "Getting Started with TerminalDrome: A First-Time Users Guide" ([Link](https://apfelhammer.de/posts/getting_started_with_terminaldrome/)) on how to configure TerminalDrome and how it works.

## Features

### New in 1.0.2

- 🖥️ **Your desktop knows what is playing** — TerminalDrome now publishes the
  current track over MPRIS on Linux. The Omarchy bar, GNOME, KDE, Waybar and
  `playerctl` show title, artist, album and cover, and can play/pause, skip,
  stop, change the volume or seek without touching the terminal.
- 🍎 **macOS Now Playing** — the same track data goes to the MediaPlayer
  framework, which is what Control Center, the lock screen and the media keys
  read. See [Desktop integration](#desktop-integration-mpris--macos) for the
  one caveat: macOS only accepts this from AppKit app processes with a run
  loop, so a bare terminal launch may not surface it yet.
- 🎧 **Streams are named after the app** — mpv now starts with
  `--audio-client-name=TerminalDrome`, so PipeWire/PulseAudio mixers group the
  audio with the player instead of showing "mpv".

### New in 1.0.1

- 📡 **Now playing, properly** — TerminalDrome reports the track it is playing
  to the server, so Navidrome's `getNowPlaying` — and everything polling it,
  such as a website widget or a multi-scrobbler setup — sees the track while it
  is playing, not only after it is over. This works alongside the web player:
  both show up as separate sources.
- 🧭 **Browsing no longer restarts playback** — opening another album or
  playlist while something plays used to restart mpv on the list just opened,
  which threw away the queue. A list now only starts playing when there is no
  queue to lose; otherwise it opens and the queue carries on.
- ⏱ **Scrobbles that mean something** — a play is submitted on the Last.fm
  rule (half the track, at most four minutes, nothing under 30 seconds) instead
  of after ten seconds, and carries the time the play started. Skipping through
  an album no longer scrobbles every track touched.

### New in 1.0

- ⏭ **A play queue** — line tracks up while something is playing instead of
  replacing what is already there. `q` adds the highlighted song to the end of
  the queue, `Shift+N` puts it straight after the track that is playing, and
  `Shift+U` opens the queue to see what is lined up and drop tracks from it
  with `d`. Queueing with nothing playing simply starts that track.
- 🧭 **Browsing and playing are two lists now** — they used to be one, so
  searching or stepping back to browse an album while a song played could
  throw the now-playing line onto the wrong track. The queue is its own list,
  kept in step with mpv, and the now-playing line stays correct wherever you
  wander.
- 📌 **The now-playing line survives browsing** — going back to the artist or
  album list while a track plays no longer blanks it out.

The queue was the last item on the roadmap; with it, TerminalDrome is
feature-complete.

### New in 0.9.7

- 🎤 **Lyrics that follow the song** — press `Shift+Y` and the line being sung
  is marked, the lines already past are dimmed, and the view scrolls to keep up
  on its own. Read the words along with the music instead of hunting for them.
- 📝 **Lyrics that admit when they have no timings** — a track whose lyrics
  arrive without timestamps says `ohne Zeitangaben` in the title bar. They are
  shown exactly as before, but a still page was otherwise indistinguishable
  from a feature that is not working.
- 📜 **LRC parsing** — `[mm:ss.xx]` and `[mm:ss:xx]`, several timestamps on one
  line, unsorted lines, and section markers such as `[Chorus]`.
- 🔀 **A source switch is a round trip** — each of Navidrome and Bandcamp keeps
  the view it was left in, so going to the other server and back returns to the
  same artist, album or playlist at the same place in its list.

Two changes behind the first one are worth knowing about if you maintain a
server: the timings live in `structuredLyrics`, which reaches clients through
`getLyricsBySongId`, not in the plain `getLyrics` response. TerminalDrome asks
for that endpoint first and falls back to `getLyrics` for servers without the
OpenSubsonic extension, so nothing is required of you and no track loses lyrics
it could be shown before.

### New in 0.9.6

- 🔊 **The visualizer stops lying** — without `cava` the bars were a canned
  demo animation, and nothing on screen said so, so it looked exactly like a
  visualiser reacting to the music. It now labels the bars while they are a
  demo and names the program that is missing. The label disappears as soon as
  real levels arrive, so a working setup shows nothing extra.
- 🌍 **Install commands that match your system** — the setup wizard and these
  instructions resolve the package manager from `/etc/os-release` instead of
  assuming Arch.

### New in 0.9.5

- 🖼️ **Cover art you can recognise** — the character ramp was not monotonic: ink
  rose to `@` and then fell off again, which rendered near-white artwork almost
  blank and made ordinary covers look noisy. Both ramps now run monotonically
  from empty to solid, so brighter pixels always carry more ink. The renderer is
  also selectable now:
  - `blocks` — five tonal steps, keeps the gradation (default)
  - `ascii` — ten tonal steps, pure ASCII
  - `halfblock` — two pixels per cell, sharper edges, but binary per sub-pixel

  All three modes occupy the same grid, so switching never moves the layout. Set
  `ascii` if your terminal font has no block glyphs:

  ```bash
  TERMINALDROME_COVER=ascii terminaldrome
  ```
- ℹ️ **`terminaldrome --about`** — a longer description of the project, what it
  is aimed at, who wrote it and under which license it is released. It works
  before anything is configured, so it will not start the setup wizard.
- ⏸️ **Pause / resume with `Space`** — `Space` now pauses and resumes, the same
  binding mpv itself uses, instead of stopping playback outright. Playback
  continues from the exact position and the track does not change. Stopping for
  good moved to `x`. A `⏸ paused` indicator shows in the status bar.
- 🐛 **`Space` no longer throws you out of the playlist** — it used to force the
  view back to Artists, so pausing in a playlist and pressing `Enter` dropped
  you out of the list entirely. Stopping the playback kept your place too; only
  leaving Jukebox mode still returns to Artists.
- 🎵 **Correct track titles in mpv again** — Bandcamp streams ship without ID3
  tags, so mpv had nothing to display and fell back to the raw stream URL
  (`https://bandcamp.com/api/subsonic/stream?id=…`) in the window title. Every
  track is now handed to mpv with an explicit `Artist - Title`, so the window
  title and any OSC/media display show the song again. Tracks whose server
  metadata has no title keep mpv's own fallback.
- 🩺 **Bandcamp failures are no longer silent** — Bandcamp's Subsonic
  implementation is an open beta and answers endpoints it does not support with
  HTTP 200 and an empty body. That used to be indistinguishable from "this
  account has no albums". TerminalDrome now validates the HTTP status *and* the
  Subsonic response envelope on every call, so a rejected request is reported as
  an error instead of an empty list. A failure now always tells you whether the
  server refused the call or genuinely returned nothing.
- 🩺 **Bandcamp connection check at startup** — if the Bandcamp credentials are
  rejected, you get a warning right after the splash screen instead of
  wondering why the library is empty.
- 🔌 **Hardened source switching** — a `[bandcamp]` block that is not actually
  configured is no longer offered as a source, and a saved-but-broken Bandcamp
  block falls back to Navidrome at startup instead of dropping you into an
  empty view. The footer hint only advertises sources that work.
- 🔑 **Optional `password` in `config.toml`** — instead of a fixed `token`/`salt`
  pair you can store the password and let TerminalDrome mint a freshly salted
  token per request. That is the better option, because a stored token never
  rotates.
- 📣 **Failed actions are visible** — playlist edits, likes and scrobbles report
  failures in the status bar and log instead of failing silently.
- 🧹 **Cleanups** — removed a dead `credentials` module and a stale
  `main.rs.bak`; the version in the splash screen and in `build.sh` is now read
  from `Cargo.toml` and can no longer go stale.

### New in 0.9.0

- 📋 **Playlist management** — TerminalDrome is no longer read-only. You can now create playlists, add songs to them, and remove individual tracks.
  - Press `a` while any song is playing to open the playlist picker.
  - Press `Shift+N` inside the picker to create a new playlist on the fly — the current song is added automatically.
  - Press `d` in the playlist view to remove the selected song from the playlist.
  - Works with both Navidrome and Bandcamp backends.
- 🖥 **Fullscreen help** — the help screen (`Shift+H`) now uses the entire terminal and splits into two columns, so every shortcut fits comfortably even on an 80×24 terminal.
- 📏 **Context-sensitive status bar** — the bottom line shows only the keys that apply to the current view. Universal keys (`H`, `Q`) stay right-aligned at all times.

### New in 0.8.6
- 🎼 **Song info overlay** — press `Shift+I` to see bitrate, format, file size,
  path, server play count, and a local play counter that TerminalDrome maintains
  itself across sessions. Works for both Navidrome and Bandcamp.
- 📊 **Local play counter** — TerminalDrome now tracks how often you've played
  each song in its own state file, independent of the server. Useful when the
  backend (e.g. Bandcamp) doesn't provide a `playCount` field.
- 📏 **Compact status bar** — the bottom bar is now context-sensitive: it only
  shows the keys that actually do something in the current view, so the whole
  TUI stays usable on an 80×25 terminal.

### New in 0.8.5

- 🎸 **Bandcamp support** — switch between Navidrome/Subsonic and a Bandcamp-compatible server with `Shift+B`.
- 🔐 **Secure first-time setup** — if credentials are missing or still placeholders, TerminalDrome asks for them interactively at startup.
- 🧾 **CLI arguments** — `--config <FILE>`, `--server <URL>`, `--user <USERNAME>` (plus the usual `--help` and `--version`).
- 🔑 **Local token derivation** — your password is hashed together with a random salt and stored only as `token` + `salt`. **The plaintext never touches the disk**.
- ⚙️ **Optional Bandcamp config** — can be enabled via `[bandcamp]` in `config.toml`.

### All Features

- 📋 **Playlist editing** — create playlists, add and remove tracks from inside the TUI
- ⏭ **Play queue** — `q` adds a song, `Shift+N` plays it next, `Shift+U` shows and trims the queue
- 🎤 Synced lyrics (`Shift+Y`) with the current line highlighted and auto-scrolling; LRC timestamps supported, untimed lyrics labelled
- 🎼 Song info overlay (`Shift+I`) with bitrate, format, file size, and play counts
- 📊 Local play counter — tracks your plays across sessions, per source
- 🎵 Browse artists, albums, and songs from your Navidrome server
- 🎸 Optional Bandcamp source (Subsonic-compatible endpoint)
- 🔀 Shuffle any album or playlist with `Shift+S` (Fisher-Yates shuffle, restarts playback from the new order)
- 🎉 Jukebox / Party Mode (`Shift+J`) — infinite random playback of your full library, auto-refilling in the background
- 🖼️ ASCII cover art rendered directly in the terminal
- 🖥️ Desktop media controls — MPRIS on Linux (Omarchy, GNOME, KDE, Waybar, `playerctl`, media keys); macOS Now Playing where the MediaPlayer framework allows it
- 🔍 Full-text search across your music library
- ⌨️ Keyboard-driven navigation with quick A–Z jump
- 🔊 Volume control (`+` / `-`) and mute toggle (`m`)
- ⏸️ Pause / resume (`Space`) and stop (`x`) — pausing keeps your place in the playlist
- ⏭️ Next / previous track (`n` / `p`)
- ❤️ Like songs (`Shift+L`)
- 📡 Scrobbling — announces now playing and reports finished plays to Navidrome, which forwards them to ListenBrainz, Last.fm or a Koito/multi-scrobbler setup
- 🔒 Token-based auth (Subsonic API ≥ 1.13.0 — your password is never sent in plaintext)
- 💾 Persistent state — remembers your last position between sessions
- 🎛️ Source switching — `Shift+B` toggles between Navidrome and Bandcamp, each keeping its own place in the library

---

## Security & Token Auth

TerminalDrome authenticates against the Subsonic API using the standard token scheme: token = md5(password + salt). When you enter your Navidrome password during first-time setup, TerminalDrome generates a random salt, computes the token locally, and stores only the resulting token + salt in config.toml. **Your plain-text password is never written to disk**.

Navidrome does not offer dedicated "App Tokens" that you generate in the web UI.

### How it works

1. On first start (or whenever credentials are missing / still contain placeholder values), TerminalDrome prompts for:
   - Server URL
   - Username
   - Password
2. The entered secret is combined with a freshly generated random salt and hashed with MD5:
   ```
   token = MD5(password + salt)
   ```
3. Only `token` and `salt` are written to `config.toml`. The plaintext password is discarded and **never stored**.
4. On Unix systems the config file is saved with `600` permissions.

You do **not** need to visit any website to generate a token. The derivation happens entirely on your machine. All you have to do is enter your normal Navidrome password when prompted.

### Optional: Navidrome App Tokens

If you'd rather not type your account password into a terminal at all, you can create a Navidrome **App Token** and enter *that* as the "password" when TerminalDrome asks for it. TerminalDrome will then hash the App Token the same way (MD5 + salt) and use the result as the Subsonic token.

To create one:

1. Log into your **Navidrome** web interface.
2. Go to **Personal Settings** → **Personal Access Tokens**.
3. Create a new token for `TerminalDrome`.
4. When TerminalDrome asks for your password, paste the App Token instead.

This is purely optional — a normal account password works just as well, and TerminalDrome never writes it to disk either way.

---

## Requirements

- A running [Navidrome](https://www.navidrome.org/) instance (or any Subsonic-compatible server)
- Optional: Bandcamp supports Subsonic at https://bandcamp.com/api/subsonic. With credentials from your Bandcamp fan settings you can use Bandcamp as a second source in TerminalDrome (see [Bandcamp support](#bandcamp-support) for its current limitations)
- [mpv](https://mpv.io/) installed and available in your `$PATH`
- (Optional) [cava](https://github.com/karlstav/cava) for the audio visualizer backend
- Rust toolchain (for building from source)

### Install mpv

**macOS:**
```bash
brew install mpv
```

**Linux (Debian/Ubuntu):**
```bash
sudo apt install mpv
```

**Linux (Fedora):**
```bash
sudo dnf install mpv
```

**Linux (Arch):**
```bash
sudo pacman -S mpv
```

**NixOS:**
```bash
nix profile install nixpkgs#mpv
```

### (Optional) Install cava (Visualizer backend)

If you want the visualizer to react to real audio, install `cava`. Without it
the visualizer still runs, but shows a clearly labelled demo animation instead
of reacting to the music.

**macOS:**
```bash
brew install cava
```

**Linux (Debian/Ubuntu):**
```bash
sudo apt install cava
```

**Linux (Fedora):**
```bash
sudo dnf install cava
```

**Linux (Arch):**
```bash
sudo pacman -S cava
```

**NixOS:**
```bash
nix profile install nixpkgs#cava
```

Package names vary between distributions and some do not package `cava` at
all. If yours does not, use your package manager's search, or build it from
[source](https://github.com/karlstav/cava). TerminalDrome tells you what it
could not find when you open the visualizer.

---

## Installation

### From source

```bash
git clone https://codeberg.org/thafaker/TerminalDrome
cd terminaldrome
cargo build --release
./target/release/terminaldrome
```

### Install system-wide

```bash
cargo install --path .
```

After that, just run:

```bash
terminaldrome
```

### From crates.io

```bash
cargo install terminaldrome
```

---

## Configuration

TerminalDrome looks for a config file in the following locations (in order):

1. `./config.toml` (current directory)
2. OS-specific config directory, e.g.:
   - Linux: `~/.config/terminaldrome/config.toml`
   - macOS: `~/Library/Application Support/terminaldrome/config.toml`

You can also point TerminalDrome at a specific file with `--config <FILE>`.

A minimal `config.toml` looks like this:

```toml
[server]
url      = "https://your-navidrome-server.com"
username = "your-username"
# password = "your-password"   # optional; only needed if you want to skip the interactive prompt
# token    = "..."             # derived automatically from password/app token
# salt     = "..."             # derived automatically from password/app token
```

If the file is missing or credentials are still placeholders, TerminalDrome launches an interactive setup on the next start and writes the resulting `token` + `salt` back to disk.

### Bandcamp support

To use Bandcamp as a second source, add a `[bandcamp]` section:

```toml
[bandcamp]
enabled  = true
url      = "https://bandcamp.com/api/subsonic"
username = "your_username"
token    = "your_token"
salt     = "your_salt"
```

`enabled` defaults to `true`, so you can leave it out; set it to `false` to keep
credentials around while switching the source off. `token` + `salt` are what the
interactive setup writes. You can also supply `password` instead — TerminalDrome
then mints a correctly salted token per request, which is the better option
because a stored token never rotates.

To get started, go to [Fan Settings](http://bandcamp.com/settings?pane=fan), scroll down to Subsonic, and generate your credentials. You can then add Bandcamp as a Subsonic or OpenSubsonic server in your Subsonic client with the server URL https://bandcamp.com/api/subsonic.

TerminalDrome verifies the Bandcamp connection at startup and prints a warning if
it fails, so a bad password shows up immediately rather than as a mysteriously
empty collection.

> **Bandcamp support is partial.** Bandcamp's Subsonic implementation is an open
> beta and does not cover the whole API — `search3` and `getPlaylist` are
> currently unreliable, and unsupported endpoints answer with HTTP 200 and a
> body that carries no data. Browsing by artist/album and streaming work; search
> and opening playlists may not. TerminalDrome reports these as explicit errors
> rather than silently showing an empty list, so a failure always tells you
> whether the server rejected the call or genuinely returned nothing.

### Cover art rendering

Album art is drawn into the terminal as characters. The renderer is selected
with the `TERMINALDROME_COVER` environment variable:

| Value | Ramp | Notes |
|---|---|---|
| `blocks` | `" ░▒▓█"` | **Default.** Five tonal steps |
| `ascii` | `" .:-=+*#%@"` | Pure ASCII, ten tonal steps |
| `halfblock` | `" ▀▄█"` | Two pixels per cell, sharper edges |

```sh
TERMINALDROME_COVER=ascii terminaldrome
```

The default quantises each cell onto a five-step ramp, so covers keep their
tones. `ascii` is the same idea with ten finer steps in pure ASCII.

`halfblock` stacks two pixels per cell, which doubles the vertical resolution
at the same footprint and makes edges crisper. It is *binary* per sub-pixel
though, so a photo loses its gradation and turns into flat silhouettes — worth
using for graphic artwork, misleading for anything tonal. Reach for it with
`TERMINALDROME_COVER=halfblock`.

All three modes produce the same number of rows and columns, so switching never
changes the layout. Set `ascii` if your terminal font has no block glyphs and
you see empty boxes instead of the cover.

---

## CLI Usage

```bash
terminaldrome --help
```

Available arguments:

| Argument | Description |
|----------|-------------|
| `--config <FILE>` | Path to configuration file |
| `--server <URL>` | Subsonic server URL (overrides config) |
| `--user <USERNAME>` | Username (overrides config) |
| `--about` | Longer description of the project, the author and the license |
| `--help` | Show help |
| `--version` | Show version |

`--about` prints a short description of the project, what it is aimed at, who
wrote it and under which license it is released — and it works even before you
have configured anything.

Example:

```bash
terminaldrome --server https://music.example.com --user jan
```

---

## Keyboard Shortcuts

### Navigation

| Key | Action |
|-----|--------|
| `↑` / `↓` | Move selection up / down |
| `←` / `→` | Switch between views (Artists → Albums → Songs) |
| `Enter` | Confirm selection / start playback |
| `Tab` | Toggle between Artists and Playlists view |
| `A`–`Z` | Quick jump to first entry starting with that letter |

### Playback

| Key | Action |
|-----|--------|
| `Space` | Pause / resume (keeps your place in the list) |
| `x` | Stop playback |
| `n` | Next track |
| `p` | Previous track |
| `+` / `=` | Volume up |
| `-` | Volume down |
| `m` | Toggle mute |
| `Shift+S` | Shuffle current album / playlist / Jukebox queue and restart |
| `Shift+L` | ❤️ Like current song |
| `q` | Add the highlighted song to the queue |
| `Shift+N` | Play the highlighted song next |

### Queue

| Key | Action |
|-----|--------|
| `Shift+U` | Show / hide the play queue |
| `d` | Remove the selected track from the queue |
| `ESC` | Close the queue view |

### Lyrics

| Key | Action |
|-----|--------|
| `Shift+Y` | Show lyrics for the playing song |
| `↑` / `↓` | Scroll by one line — this stops the view following the song |
| `PgUp` / `PgDn` | Scroll by a screenful |
| `Home` / `End` | Jump to the start or end, and resume following |
| `ESC` | Close the lyrics view |

### Playlists

| Key	| Action |
|-----|--------|
| `a`	  | Add currently playing song to a playlist |
| `Shift+N` |	Create a new playlist (inside the picker) |
| `d`	  | Remove selected song from the open playlist |

### Modes

| Key | Action |
|-----|--------|
| `Shift+B` | Toggle music source (Navidrome ↔ Bandcamp) |
| `Shift+J` | Start Jukebox / Party Mode (random playback of entire library) |
| `Shift+E` | Toggle fullscreen audio visualizer |
| `Shift+U` | Show / hide the play queue |
| `ESC` | Exit Jukebox Mode and return to Artists (also closes the Visualizer and the queue) |

### Other

| Key | Action |
|-----|--------|
| `/` | Search |
| `Shift+H` | Show help screen |
| `Shift+Q` | Quit |
| `Shift+I` | Show song info (bitrate, format, play count, …) |

---

## Visual Indicators

| Indicator | Meaning |
|-----------|---------|
| `🤖 ND` in status bar | Active source is Navidrome |
| `🎸 BC` in status bar | Active source is Bandcamp |
| `🔊50%` in status bar | Current volume |
| `🔇 muted` in status bar | Audio is muted |
| `⏸ paused` in status bar | Playback is paused |
| `🔀 SHUFFLE` in status bar | Shuffle mode is active |
| `🎉 JUKEBOX` in status bar | Jukebox / Party Mode is running |
| `⏭ N` in status bar | Number of tracks in the play queue |
| **Magenta** progress bar & song info | Shuffle mode |
| **Green** progress bar & song info | Jukebox mode |
| `❤️` next to a song title | Song is liked/favorited |

The bottom status bar is **context-sensitive**: it shows only the shortcuts
that apply to the current view. Universal keys (`H`, `Q`) stay right-aligned
at all times; everything in between changes as you switch modes.

---

## How it works

TerminalDrome communicates with your Navidrome server via the [Subsonic API](http://www.subsonic.org/pages/api.jsp). Audio playback is handled by **mpv**, which runs as a background process and is controlled over a JSON IPC socket. This keeps the TUI responsive while mpv handles all the audio decoding and streaming.

TerminalDrome starts mpv idle and pushes the playlist to it **one track at a time**, attaching a `force-media-title` to each entry. A `force-media-title` given on mpv's *command line* applies to the whole playlist — the last one would win — so the tracks have to go over IPC instead. That is also what makes Bandcamp titles work: those streams carry no ID3 tags, so without an explicit title mpv has nothing to show but the stream URL.

Authentication uses token-based auth. When you enter your password during setup, TerminalDrome derives a random salt, computes `MD5(secret + salt)`, and stores only the resulting `token` and `salt`. From then on, every request to the server carries `t=<token>&s=<salt>` — the plaintext secret never appears in process lists, logs, or on disk. If you store a `password` in `config.toml` instead, a fresh salt and token are generated per request.

Bandcamp support uses an optional second `[bandcamp]` server block. Press `Shift+B` to switch sources. Each source remembers the view it was left in — the mode, the position in the lists, and which artist, album or playlist was open — so switching away and back lands where you left off rather than at the top of the artist list. The lists themselves are refetched, since the other server has its own, so a position that pointed at something on one source can end up past the end of the other's list; those are pulled back to the last row that exists. Playback stops on a switch and is not resumed, since a source swap is a change of library rather than a change of track.

**Shuffle** works entirely client-side: the current song list is shuffled in memory (Fisher-Yates algorithm) and mpv is restarted with the new order from the beginning.

**The play queue** (`Shift+U`) is its own list, separate from whatever is on
screen. It mirrors mpv's playlist exactly: `q` appends a track, `Shift+N`
inserts one directly after the track that is playing, and `d` removes one, each
mirrored into mpv over the same IPC socket that carries the track titles.
Keeping the two apart is what lets a search or a browse happen mid-song without
the now-playing line losing the track it belongs to.

Browsing does not touch what is already playing. Opening another album or
playlist while a queue runs just opens that list — the queue and the
now-playing line stay exactly as they were. The list on screen starts playing
only when there is nothing queued, or when you press `Enter` on a track in it,
so the footer shows `→:open` while a queue is running and `→:play` when there
is none.

**Jukebox Mode** uses Navidrome's `getRandomSongs` endpoint to fetch songs in batches of ~50. As playback approaches the end of the current batch, new songs are loaded in the background and appended to the mpv playlist via IPC. Songs already played are trimmed from memory to keep RAM usage low, even for very large libraries.

**Visualizer** (`Shift+E`) is a fullscreen 8-bar overlay. If `cava` is installed, TerminalDrome uses it as the audio backend; otherwise it falls back to a demo animation.

**Lyrics** (`Shift+Y`) are fetched per track and read from the first server that
has them. Timing information comes from `getLyricsBySongId`, which returns
`structuredLyrics`; the plain `getLyrics` response carries the words but strips
the offsets, so a client that asks only that one can never follow a line along.
TerminalDrome asks for the structured endpoint first and falls back to
`getLyrics`, so servers without the OpenSubsonic extension keep working
unchanged. A track with lyrics but no timestamps is shown as a static page and
labelled `ohne Zeitangaben` — the label means the track has no synced lyrics
available, not that the client failed. Where those timings live is up to the
server: on Navidrome, `LyricsPriority` decides whether embedded tags or `.lrc`
files win, so a sidecar can sit on disk and still be shadowed by the tag.

**Local play counts** are stored in `state.json` alongside the rest of your
session data, keyed by `<source>:<song_id>` so the same track on Navidrome and
Bandcamp is counted separately. This works even when the server has no
`playCount` support — for example on Bandcamp bridges that only implement the
read-only subset of the Subsonic API.

**Scrobbling** goes through the server, not through Last.fm directly: both
halves of the Subsonic scrobble endpoint are used. `submission=false` is sent
when a track starts, which is what puts it into Navidrome's `getNowPlaying` —
the list a web widget or a scrobbling bridge polling that endpoint reads, so a
track played here shows as *now playing* rather than disappearing until it is
finished. `submission=true` follows once the Last.fm threshold is reached: half
the track, at most four minutes in, and nothing at all for tracks under 30
seconds. The timestamp carries the start of the play, not the moment the
threshold was crossed, and a failed submission is retried in the background.

**Desktop media controls** are published by TerminalDrome itself, not by mpv.
A small media service keeps an MPRIS player on Linux (or a MediaPlayer session
on macOS) in step with the track mpv reports: metadata on a track change,
playback status when play/pause flips, and the position once per second.
Control requests from the bar or the media keys travel back over the same JSON
IPC socket that carries the playlist, so they use exactly the same code paths
as the TUI's own keys. On Linux the player owns
`org.mpris.MediaPlayer2.terminaldrome.instance<pid>`; the PID suffix keeps two
running instances apart and Omarchy strips it again for the label. Cover art is
cached as a `file://` URL in the temp directory, so no Subsonic credentials
appear on the bus.

---

### Roadmap

The 1.0 play queue — *Play next* and *Add to queue* — is in. With it,
TerminalDrome is feature-complete.

---

## Desktop integration (MPRIS / macOS)

TerminalDrome plays through mpv, but the desktop's media controls name
TerminalDrome, not "mpv". On Linux the player publishes the standard MPRIS
interfaces on the session bus; macOS uses the MediaPlayer framework.

**Linux.** Any MPRIS client works: the Omarchy bar (Quickshell), GNOME, KDE,
Waybar's `mpris` module, `playerctl`, and the keyboard's media keys. The
player publishes title, artist, album, cover, duration, playback status and
position; play/pause, next, previous, stop, volume and seek are routed back to
mpv. Cover art is cached under `/tmp` and sent as a `file://` URL, so Subsonic
credentials never leave the app. The build is pure Rust — no `libdbus`
development package is needed.

Check that the player is on the bus:

```bash
busctl --user list | grep terminaldrome
playerctl -l
```

**macOS.** The same calls feed `MPNowPlayingInfoCenter` and
`MPRemoteCommandCenter`, which is what Control Center, the lock screen, the
media keys and Bluetooth headphones read. Apple only publishes Now Playing for
AppKit app processes with a running main run loop (in practice, with a window):
a TUI started from Terminal is not one, so the metadata may not appear until
TerminalDrome is packaged as a small `.app` agent. The macOS code path is in
place, but a bare terminal launch is a no-op there.

On any other platform the integration is a no-op.

---

## Troubleshooting

**mpv shows a stream URL instead of the song title**

Fixed in 0.9.5. If you still see `https://bandcamp.com/api/subsonic/stream…` in
the mpv window title, you are running an older build — reinstall with
`cargo install --force terminaldrome` or rebuild from source. This only ever
affected Bandcamp: Navidrome always ships ID3 tags, so it had a title to fall
back on.

**"Bandcamp connection failed" right after startup**

The check only runs when Bandcamp is enabled and configured, so this means your
credentials in `[bandcamp]` were rejected. Regenerate them in Bandcamp under
Fan Settings → Subsonic.

**A Bandcamp view is empty**

Most likely one of the endpoints Bandcamp does not implement yet — `search3` and
`getPlaylist` are the known gaps (see the note above). Browsing by artist and
album works; search and opening playlists may not. If a view is empty *and* you
get no error message, the server genuinely returned nothing.

**Lyrics do not follow along**

Check the title bar first. `ohne Zeitangaben` means the track simply has no
timed lyrics on the server, and the page is static for that reason — there is
nothing for the client to follow. If the label is absent and the page still
stands still, the view was scrolled by hand: the hint line says `follow off`,
and `Home` resumes following. Lyrics without an offset are also served when
the server prefers embedded tags over your `.lrc` sidecars; on Navidrome that
is the `LyricsPriority` setting, and putting `.lrc` first there will surface
the synced file.

**No sound**

Check that mpv is installed and reachable with `mpv --version`, then confirm the
player is not muted (`m`) and the volume is up (`+`). The status bar shows the
current volume and a `🔇 muted` indicator.

**No audio visualizer**

`cava` is optional. Without it TerminalDrome falls back to a demo animation —
see the install notes above.

**The desktop bar does not show TerminalDrome (Linux)**

Check that the player is on the session bus:

```bash
busctl --user list | grep terminaldrome
```

If nothing appears, either an older build is running or the process has no
session bus (headless shell, SSH session without one). Playback still works;
only the desktop integration is skipped. With the name present, make sure the
bar's MPRIS module is enabled — `playerctl -l` is the quickest independent
check.

**Nothing appears in Control Center on macOS**

Expected for a bare terminal launch. MediaPlayer only publishes for AppKit app
processes with a main run loop; see
[Desktop integration](#desktop-integration-mpris--macos).

**Playlist edits fail on Bandcamp**

Playlist support depends on endpoints Bandcamp only partially implements. A
failed edit now reports why in the status bar instead of disappearing.

---

## License

MIT — see [LICENSE](https://codeberg.org/thafaker/TerminalDrome/src/branch/main/LICENSE)

---

*Done with love ♥ in Mitteldeutschland by Jan Montag*

[TerminalDrome.de](https://terminaldrome.de)
