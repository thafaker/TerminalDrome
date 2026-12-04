use std::collections::HashMap;
use std::{
    fs,
    path::Path,
    process::{Child, Command},
    sync::Arc,
    sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

use crate::api::{build_stream_url, endpoints::*, models::*};
use crate::config::Config;
use crate::visual::Visualizer;

// ── ViewMode ─────────────────────────────────────────────────────────────────

#[derive(Debug, PartialEq, Clone, Copy, Serialize, Deserialize)]
pub enum ViewMode {
    Artists,
    Albums,
    Songs,
    Playlists,
    PlaylistSongs,
    Jukebox,
    Visualizer,
    /// The play queue: what mpv is playing and what is lined up after it.
    Queue,
}

impl Default for ViewMode {
    fn default() -> Self { ViewMode::Artists }
}

impl ViewMode {
    pub fn previous(&self) -> Self {
        match self {
            ViewMode::Songs         => ViewMode::Albums,
            ViewMode::Albums        => ViewMode::Artists,
            ViewMode::Artists       => ViewMode::Artists,
            ViewMode::PlaylistSongs => ViewMode::Playlists,
            ViewMode::Playlists     => ViewMode::Playlists,
            ViewMode::Jukebox       => ViewMode::Jukebox,
            ViewMode::Visualizer    => ViewMode::Visualizer,
            ViewMode::Queue         => ViewMode::Queue,
        }
    }
}

// ── PanelState ────────────────────────────────────────────────────────────────

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize, Clone, Copy)]
pub struct PanelState {
    pub selected: usize,
    pub scroll:   usize,
}

impl PanelState {
    /// Pull the selection back inside a list that turned out to be shorter.
    ///
    /// The two sources have their own artists and their own albums, so an index
    /// that pointed at something on one of them can be past the end of the
    /// other. A selection past the end draws nothing highlighted, which reads
    /// as a broken panel rather than as an out-of-range index.
    pub fn clamp(&mut self, len: usize) {
        self.selected = self.selected.min(len.saturating_sub(1));
        self.scroll   = self.scroll.min(self.selected);
    }
}

// ── SourceViewState ───────────────────────────────────────────────────────────

/// Where one source's browsing had got to.
///
/// `Shift+B` swaps the whole library, so everything on screen is replaced. The
/// lists themselves have to be fetched again — the other server has different
/// artists and different albums — but the place inside them does not, and
/// throwing that away means a round trip through the other source costs the
/// reader their position in a list they were reading. The state file already
/// keeps this across restarts; this keeps it across a source switch, so the two
/// behave alike.
#[derive(Debug, Default, Clone)]
pub struct SourceViewState {
    pub mode:             ViewMode,
    pub artist_state:     PanelState,
    pub album_state:      PanelState,
    pub song_state:       PanelState,
    pub playlist_state:   PanelState,
    pub current_artist:   Option<Artist>,
    pub current_album:    Option<Album>,
    pub current_playlist: Option<Playlist>,
}

impl SourceViewState {
    /// The view this source can be put back into.
    ///
    /// Jukebox, the visualizer and the queue are transient: all three stand on
    /// a play queue that is rebuilt on demand and is not part of this snapshot.
    /// Restoring any of them would show a mode whose songs are not loaded, so
    /// they fall back to the artist list.
    pub fn restorable_mode(&self) -> ViewMode {
        match self.mode {
            ViewMode::Artists
            | ViewMode::Albums
            | ViewMode::Songs
            | ViewMode::Playlists
            | ViewMode::PlaylistSongs => self.mode,
            ViewMode::Jukebox | ViewMode::Visualizer | ViewMode::Queue => ViewMode::Artists,
        }
    }

    /// Whether this snapshot holds a position worth going back to, as opposed
    /// to the default a source that has never been visited would have.
    fn is_interesting(&self) -> bool {
        self.mode != ViewMode::Artists
            || self.current_artist.is_some()
            || self.current_album.is_some()
            || self.current_playlist.is_some()
            || self.artist_state != PanelState::default()
            || self.album_state != PanelState::default()
            || self.song_state != PanelState::default()
            || self.playlist_state != PanelState::default()
    }
}

/// What a source switch has settled on, before anything has been fetched.
pub struct SourceSwitch {
    /// The view to show once the new source's lists are back.
    pub restore:   SourceViewState,
    /// Whether the source being entered had been visited before. A first visit
    /// shows the artist list, which needs no second fetch.
    pub returning: bool,
}

/// Work out where a source switch leaves the view.
///
/// Kept apart from the fetching because this is where the bug was: the decision
/// to drop the panel positions, not the network calls. Given whatever the
/// incoming source left the last time it was active, it returns the view to
/// land in. The view being left behind is the caller's to remember, since it
/// already has it in hand.
pub fn plan_source_switch(entering: Option<&SourceViewState>) -> SourceSwitch {
    match entering {
        Some(saved) if saved.is_interesting() => SourceSwitch {
            restore:   saved.clone(),
            returning: true,
        },
        // A source seen for the first time, or one that was left at the very
        // top of the artist list, is the same thing: show the artist list.
        _ => SourceSwitch {
            restore:   SourceViewState::default(),
            returning: false,
        },
    }
}

// ── SongInfoOverlay ───────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct SongInfoOverlay {
    pub fallback_song:    Song,
    pub detail:           Option<SongDetail>,
    pub error:            Option<String>,
    pub local_play_count: u32,
}

/// A full screen view of the lyrics of the currently playing song.
///
/// This is a separate overlay rather than another section of the song info
/// box, because that box is already full on an 80x25 terminal. A lyric that
/// cannot be seen is worse than one that is not offered.
#[derive(Debug)]
pub struct LyricsOverlay {
    pub title:  String,
    pub artist: Option<String>,
    pub state:  LyricsState,
    /// First visible line, in rows.
    pub scroll: u16,
    /// The song the loaded lyrics belong to. Playback may have moved on while
    /// the overlay was open, and the highlight has to notice that instead of
    /// walking through the previous song's words with the new song's clock.
    pub song_id: String,
    /// Playback position the view is showing.
    ///
    /// Held here rather than read from the player at draw time, because the
    /// freeze on a song change has to cover the highlight as well as the
    /// scroll. The render has no way to know whether the words on screen still
    /// belong to what is playing, so it can only show what it is told.
    pub now_ms:  u64,
    /// Whether the view is following playback. Scrolling by hand turns this
    /// off, because a page that scrolls itself back is unreadable.
    pub follow:  bool,
}

impl LyricsOverlay {
    /// Scroll by `delta` rows, which may be negative.
    ///
    /// Clamped against the rows actually on screen, so scrolling past either
    /// end does nothing instead of leaving a blank view. A hand scroll stops
    /// the view from following playback, which `Home` turns back on.
    pub fn scroll_by(&mut self, delta: i32, width: u16, visible_rows: u16) {
        let total = self.state.row_count_at(width);
        let max_scroll = total.saturating_sub(visible_rows);
        let next = (self.scroll as i32 + delta).clamp(0, max_scroll as i32);
        self.scroll = next as u16;
        self.follow = false;
    }

    /// Back to the top, and back to following playback from there.
    pub fn scroll_home(&mut self) {
        self.scroll = 0;
        self.follow = true;
    }

    /// To the end, used by the End key.
    pub fn scroll_end(&mut self, width: u16, visible_rows: u16) {
        self.scroll = self.state.row_count_at(width).saturating_sub(visible_rows);
        self.follow = false;
    }

    /// Move the highlight to wherever playback is and bring it into view.
    ///
    /// Does nothing unless the view is following, and freezes entirely when
    /// `same_song` is false: both the recorded clock and the scroll stop, so a
    /// song change cannot make the old words walk along with the new clock.
    /// Freezing rather than clearing is deliberate. The reader keeps the text
    /// they opened, and can still scroll it by hand, and the highlight simply
    /// stays where it was instead of jumping to a line that means nothing.
    pub fn follow_playback(
        &mut self,
        now_ms: u64,
        width: u16,
        visible_rows: u16,
        same_song: bool,
    ) {
        if !self.follow || !same_song { return; }
        self.now_ms = now_ms;

        let Some(active) = self.state.active_index(now_ms) else { return };

        let top = self.state.row_offset_at(width, active);
        // The last row of the line, so a lyric wrapping over several rows is
        // followed by its end and not by its first fragment.
        let bottom = self.state.row_offset_at(width, active + 1).saturating_sub(1);
        let bottom = std::cmp::max(bottom, top);
        let last_row = visible_rows.saturating_sub(1);

        // Scroll only once the line has left the window, so the page does not
        // creep upwards on every line that happens to be near an edge.
        if bottom < self.scroll || top > self.scroll + last_row {
            // Park the line about a third down rather than against an edge:
            // at the bottom there is nothing to read ahead into, and at the top
            // nothing that came before it.
            let anchor = visible_rows / 3;
            let wanted = top.saturating_sub(anchor);
            let max_scroll = self.state.row_count_at(width).saturating_sub(visible_rows);
            self.scroll = wanted.min(max_scroll);
        }
    }
}

/// Where the lyrics of the inspected song currently stand.
///
/// A track without lyrics is a normal outcome and gets its own state rather
/// than an error, so the UI can say "no lyrics for this track" without
/// suggesting that something went wrong.
#[derive(Debug, Clone, Default)]
pub enum LyricsState {
    #[default]
    NotAsked,
    Loading,
    /// The server answered. `is_empty()` on the payload means the track has
    /// none, which is not a failure.
    Ready(Box<Lyrics>),
    /// The request itself failed.
    Failed(String),
}

impl LyricsState {
    /// Columns the timestamp prefix takes in front of a timed lyric.
    ///
    /// The view formats it as `"  M:SS  "`, so this has to stay in step with
    /// that format or a wrapped line is measured one row short.
    pub const TIMESTAMP_COLS: usize = 10;

    /// Columns left for lyric text once the overlay's borders are taken off.
    fn inner_width(width: u16) -> u16 {
        width.saturating_sub(2).max(1)
    }

    /// Screen rows a rendered line of `cols` characters occupies.
    ///
    /// Ratatui wraps at word boundaries, which can need one row more than a
    /// straight division of the widths. Counting the short way is deliberate:
    /// being a row out on a very long line only shifts the follow position
    /// slightly, whereas a wrong count would clamp scrolling to the wrong end.
    fn rows_of(cols: usize, inner: u16) -> u16 {
        let len = cols as u16;
        if len == 0 { return 1; }
        std::cmp::max(len.div_ceil(inner), 1)
    }

    /// How many screen rows the lyrics need at the given terminal width.
    pub fn row_count_at(&self, width: u16) -> u16 {
        let inner = Self::inner_width(width);
        match self {
            LyricsState::Ready(l) if !l.is_empty() => {
                if l.lines.is_empty() {
                    l.value
                        .lines()
                        .filter(|t| !t.trim().is_empty())
                        .map(|t| Self::rows_of(t.trim().chars().count() + 2, inner))
                        .sum()
                } else {
                    l.lines
                        .iter()
                        .map(|x| Self::rows_of(x.value.chars().count() + Self::TIMESTAMP_COLS, inner))
                        .sum()
                }
            }
            _ => 1,
        }
    }

    /// Screen row at which the lyric with this source index starts.
    ///
    /// The view scrolls in rows, not in lyrics, so the follow position has to
    /// know how many rows the lines above occupied once they were wrapped.
    pub fn row_offset_at(&self, width: u16, line_index: usize) -> u16 {
        let inner = Self::inner_width(width);
        match self {
            LyricsState::Ready(l) if !l.is_empty() => {
                if l.lines.is_empty() {
                    l.value
                        .lines()
                        .filter(|t| !t.trim().is_empty())
                        .take(line_index)
                        .map(|t| Self::rows_of(t.trim().chars().count() + 2, inner))
                        .sum()
                } else {
                    l.lines
                        .iter()
                        .take(line_index)
                        .map(|x| Self::rows_of(x.value.chars().count() + Self::TIMESTAMP_COLS, inner))
                        .sum()
                }
            }
            _ => 0,
        }
    }

    /// Source index of the lyric the highlight belongs on right now, if the
    /// lyrics are timed at all and belong to the song that is playing.
    pub fn active_index(&self, now_ms: u64) -> Option<usize> {
        match self {
            LyricsState::Ready(l) => l.active_line(now_ms),
            _ => None,
        }
    }
}

// ── PlaylistPickerOverlay ─────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct PlaylistPickerOverlay {
    /// The song we want to add to a playlist.
    pub song:      Song,
    /// Current selection index in `app.playlists`.
    pub selected:  usize,
    /// Set while the "create new playlist" prompt is open.
    pub creating:  bool,
    /// Text buffer for the new playlist name.
    pub new_name:  String,
    /// Whether the currently highlighted playlist is being operated on.
    pub busy:      bool,
}

// ── AppState (persistence) ────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
pub struct AppState {
    pub mode:             ViewMode,
    pub active_source:    MusicSource,
    pub artist_state:     PanelState,
    pub album_state:      PanelState,
    pub song_state:       PanelState,
    pub playlist_state:   PanelState,
    pub current_artist:   Option<Artist>,
    pub current_album:    Option<Album>,
    pub current_playlist: Option<Playlist>,
    pub now_playing:      Option<usize>,
    #[serde(default)]
    pub play_counts:      HashMap<String, u32>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            mode:             ViewMode::Artists,
            active_source:    MusicSource::Navidrome,
            artist_state:     PanelState::default(),
            album_state:      PanelState::default(),
            song_state:       PanelState::default(),
            playlist_state:   PanelState::default(),
            current_artist:   None,
            current_album:    None,
            current_playlist: None,
            now_playing:      None,
            play_counts:      HashMap::new(),
        }
    }
}

// ── PlayerStatus ──────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct PlayerStatus {
    pub current_index:            AtomicUsize,
    pub current_time:             AtomicU32,
    pub force_ui_update:          AtomicBool,
    pub should_quit:              AtomicBool,
    pub songs:                    AtomicUsize,
    pub current_scrobble_sent:    AtomicBool,
    pub current_now_playing_sent: AtomicBool,
    /// From mpv's `pause` property, so the UI can show and reason about it.
    pub is_paused:                AtomicBool,
}

// ── App ───────────────────────────────────────────────────────────────────────

pub struct App {
    pub artists:                Vec<Artist>,
    pub albums:                 Vec<Album>,
    pub songs:                  Vec<Song>,
    /// The play queue, in mpv's own order. `songs` is what is on the screen;
    /// this is what is coming out of the speakers. They are the same list right
    /// after playback starts, and drift apart as soon as something is queued.
    pub queue:                  Vec<Song>,
    pub playlists:              Vec<Playlist>,
    pub mode:                   ViewMode,
    pub prev_mode:              ViewMode,
    pub active_source:          MusicSource,
    pub should_quit:            bool,
    pub current_player:         Option<Child>,
    pub status_message:         String,
    pub current_artist:         Option<Artist>,
    pub current_album:          Option<Album>,
    pub current_playlist:       Option<Playlist>,
    pub artist_state:           PanelState,
    pub album_state:            PanelState,
    pub song_state:             PanelState,
    pub queue_state:            PanelState,
    pub playlist_state:         PanelState,
    pub now_playing:            Option<usize>,
    /// When the current queue entry started. A scrobble is timestamped with
    /// this rather than with the moment its threshold was crossed, otherwise
    /// every submitted play lands half a track late in the scrobbler.
    pub now_playing_started:    Option<SystemTime>,
    pub temp_dir:               Option<tempfile::TempDir>,
    pub config:                 Config,
    pub is_search_mode:         bool,
    pub search_query:           String,
    pub search_results:         Vec<Song>,
    pub player_status:          Arc<PlayerStatus>,
    /// Desktop media controls (MPRIS on Linux). `None` when the process has no
    /// session bus; playback never depends on it.
    pub media:                  Option<crate::media::MediaService>,
    /// Control requests from the desktop (bar, media keys, playerctl).
    pub media_events:           Option<tokio::sync::mpsc::UnboundedReceiver<crate::media::MediaEvent>>,
    /// What was last published, so properties only change when they really do.
    media_track_id:             Option<String>,
    media_playing:              Option<bool>,
    media_progress_sec:         u64,
    pub search_history:         Vec<String>,
    pub is_help_mode:           bool,
    pub volume:                 u16,
    pub is_muted:               bool,
    pub is_jukebox_mode:        bool,
    pub jukebox_trim_offset:    usize,
    pub jukebox_fetching:       bool,
    pub is_shuffle:             bool,
    pub visualizer:             Visualizer,
    pub play_counts:            HashMap<String, u32>,
    pub song_info_overlay:      Option<SongInfoOverlay>,
    pub lyrics_overlay:         Option<LyricsOverlay>,
    pub playlist_picker:        Option<PlaylistPickerOverlay>,
    /// Where each source's browsing had got to, so `Shift+B` is a round trip
    /// rather than a reset. In memory only: the state file keeps the active
    /// source's view across restarts, and adding a second source's worth of
    /// stale indices to it would outlive the library it points into.
    pub source_views:           HashMap<MusicSource, SourceViewState>,
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(mut player) = self.current_player.take() {
            let _ = player.kill();
        }
        if let Some(ref temp_dir) = self.temp_dir {
            let _ = fs::remove_dir_all(temp_dir.path());
        }
    }
}

impl App {
    pub async fn new() -> Result<Self> {
        let config = crate::config::read_config()?;
        let loaded = Self::load_state().unwrap_or_default();

        // The restored source may no longer be usable — the `[bandcamp]`
        // section could have been removed, disabled or left with placeholders.
        // Falling back silently would show "🎸 BC" while every request still
        // went to Navidrome, so say so instead.
        let mut status_message = String::new();
        let mut active_source = loaded.active_source;
        if active_source == MusicSource::Bandcamp
            && !is_source_usable(MusicSource::Bandcamp, &config)
        {
            active_source = MusicSource::Navidrome;
            status_message =
                "⚠️ Saved Bandcamp source is no longer configured — switched back to Navidrome"
                    .to_string();
        }

        let artists = get_artists(active_source, &config).await?;

        // A failing playlist fetch must not abort startup, but it should be
        // visible rather than looking like an account without playlists.
        let playlists = match get_playlists(active_source, &config).await {
            Ok(playlists) => playlists,
            Err(e) => {
                if status_message.is_empty() {
                    status_message = format!("⚠️ Could not load playlists: {}", e);
                }
                Vec::new()
            }
        };

        let (media, media_events) = match crate::media::MediaService::new() {
            Some((media, events)) => (Some(media), Some(events)),
            None => (None, None),
        };

        let mut app = Self {
            config,
            artists,
            albums:           Vec::new(),
            songs:            Vec::new(),
            queue:            Vec::new(),
            playlists,
            mode:             loaded.mode,
            prev_mode:        loaded.mode,
            active_source,
            should_quit:      false,
            current_player:   None,
            status_message,
            current_artist:   loaded.current_artist,
            current_album:    loaded.current_album,
            current_playlist: loaded.current_playlist,
            artist_state:     loaded.artist_state,
            album_state:      loaded.album_state,
            song_state:       loaded.song_state,
            queue_state:      PanelState::default(),
            playlist_state:   loaded.playlist_state,
            now_playing:      loaded.now_playing,
            now_playing_started: None,
            volume:           50,
            is_muted:         false,
            is_help_mode:     false,
            is_search_mode:   false,
            search_query:     String::new(),
            search_results:   Vec::new(),
            search_history:   Vec::new(),
            player_status:    Arc::new(PlayerStatus {
                current_index:            AtomicUsize::new(usize::MAX),
                current_time:             AtomicU32::new(0),
                force_ui_update:          AtomicBool::new(false),
                should_quit:              AtomicBool::new(false),
                songs:                    AtomicUsize::new(0),
                current_scrobble_sent:    AtomicBool::new(false),
                current_now_playing_sent: AtomicBool::new(false),
                is_paused:                AtomicBool::new(false),
            }),
            media,
            media_events,
            media_track_id:      None,
            media_playing:       None,
            media_progress_sec:  0,
            temp_dir:            None,
            is_jukebox_mode:     false,
            jukebox_trim_offset: 0,
            jukebox_fetching:    false,
            is_shuffle:          false,
            visualizer:          Visualizer::new(8),
            play_counts:         loaded.play_counts,
            song_info_overlay:   None,
            lyrics_overlay:      None,
            playlist_picker:     None,
            source_views:        HashMap::new(),
        };
        // The view that came back from the state file belongs to the active
        // source and has to be seeded into the per-source memory here.
        // Otherwise the first switch away and back after a restart finds
        // nothing remembered and drops the reader at the top of the list,
        // which is the very thing the state file went to the trouble of
        // preserving.
        app.remember_view_for(app.active_source);
        if let Some(media) = app.media.as_mut() {
            media.set_volume(app.volume as f64 / 100.0);
        }

        Ok(app)
    }

    pub async fn reset_to_artist_view(&mut self) -> Result<()> {
        self.mode = ViewMode::Artists;
        self.albums.clear();
        self.songs.clear();
        self.queue.clear();
        self.queue_state    = PanelState::default();
        self.current_album   = None;
        self.is_jukebox_mode = false;
        self.is_shuffle      = false;
        Ok(())
    }

    // ── Persistence ──────────────────────────────────────────────────────────

    fn state_file_path() -> std::path::PathBuf {
        ProjectDirs::from("com", "TerminalDrome", "TerminalDrome")
            .map(|d| {
                let dir = d.data_local_dir().to_path_buf();
                let _ = fs::create_dir_all(&dir);
                dir.join("state.json")
            })
            .unwrap_or_else(|| Path::new("state.json").to_path_buf())
    }

    pub fn save_state(&self) -> Result<()> {
        let state = AppState {
            mode:             self.mode,
            active_source:    self.active_source,
            artist_state:     self.artist_state,
            album_state:      self.album_state,
            song_state:       self.song_state,
            playlist_state:   self.playlist_state,
            current_artist:   self.current_artist.clone(),
            current_album:    self.current_album.clone(),
            current_playlist: self.current_playlist.clone(),
            now_playing:      self.now_playing,
            play_counts:      self.play_counts.clone(),
        };
        fs::write(Self::state_file_path(), serde_json::to_string(&state)?)?;
        Ok(())
    }

    pub fn load_state() -> Result<AppState> {
        let path = Self::state_file_path();
        if path.exists() {
            Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
        } else {
            Ok(AppState::default())
        }
    }

    // ── Navigation ───────────────────────────────────────────────────────────

    pub fn current_state_mut(&mut self) -> &mut PanelState {
        match self.mode {
            ViewMode::Artists       => &mut self.artist_state,
            ViewMode::Albums        => &mut self.album_state,
            ViewMode::Songs         => &mut self.song_state,
            ViewMode::Playlists     => &mut self.playlist_state,
            ViewMode::PlaylistSongs => &mut self.song_state,
            ViewMode::Jukebox       => &mut self.song_state,
            ViewMode::Visualizer    => &mut self.song_state,
            ViewMode::Queue         => &mut self.queue_state,
        }
    }

    pub fn on_down(&mut self) {
        match self.mode {
            ViewMode::Artists => {
                let max = self.artists.len().saturating_sub(1);
                if self.artist_state.selected < max {
                    self.artist_state.selected += 1;
                    self.adjust_scroll();
                }
            }
            ViewMode::Albums => {
                let max = self.albums.len().saturating_sub(1);
                if self.album_state.selected < max {
                    self.album_state.selected += 1;
                    self.adjust_album_scroll();
                }
            }
            ViewMode::Songs | ViewMode::PlaylistSongs | ViewMode::Jukebox | ViewMode::Visualizer => {
                let max = self.songs.len().saturating_sub(1);
                if self.song_state.selected < max {
                    self.song_state.selected += 1;
                    self.adjust_scroll();
                }
            }
            ViewMode::Playlists => {
                let max = self.playlists.len().saturating_sub(1);
                if self.playlist_state.selected < max {
                    self.playlist_state.selected += 1;
                    self.adjust_playlist_scroll();
                }
            }
            ViewMode::Queue => {
                let max = self.queue.len().saturating_sub(1);
                if self.queue_state.selected < max {
                    self.queue_state.selected += 1;
                    self.adjust_scroll();
                }
            }
        }
    }

    pub fn on_up(&mut self) {
        match self.mode {
            ViewMode::Artists => {
                if self.artist_state.selected > 0 {
                    self.artist_state.selected -= 1;
                    self.adjust_scroll();
                }
            }
            ViewMode::Albums => {
                if self.album_state.selected > 0 {
                    self.album_state.selected -= 1;
                    self.adjust_album_scroll();
                }
            }
            ViewMode::Songs | ViewMode::PlaylistSongs | ViewMode::Jukebox | ViewMode::Visualizer => {
                if self.song_state.selected > 0 {
                    self.song_state.selected -= 1;
                    self.adjust_scroll();
                }
            }
            ViewMode::Playlists => {
                if self.playlist_state.selected > 0 {
                    self.playlist_state.selected -= 1;
                    self.adjust_playlist_scroll();
                }
            }
            ViewMode::Queue => {
                if self.queue_state.selected > 0 {
                    self.queue_state.selected -= 1;
                    self.adjust_scroll();
                }
            }
        }
    }

    pub fn adjust_scroll(&mut self) {
        let visible = 15usize;
        let state   = self.current_state_mut();
        if state.selected < state.scroll {
            state.scroll = state.selected;
        } else if state.selected >= state.scroll + visible {
            state.scroll = state.selected - visible + 1;
        }
    }

    pub fn adjust_album_scroll(&mut self) {
        let visible = 5usize;
        if self.album_state.selected < self.album_state.scroll {
            self.album_state.scroll = self.album_state.selected;
        } else if self.album_state.selected >= self.album_state.scroll + visible {
            self.album_state.scroll = self.album_state.selected - visible + 1;
        }
    }

    pub fn adjust_playlist_scroll(&mut self) {
        let visible = 15usize;
        if self.playlist_state.selected < self.playlist_state.scroll {
            self.playlist_state.scroll = self.playlist_state.selected;
        } else if self.playlist_state.selected >= self.playlist_state.scroll + visible {
            self.playlist_state.scroll = self.playlist_state.selected - visible + 1;
        }
    }

    // ── Data loading ──────────────────────────────────────────────────────────

    pub async fn load_albums(&mut self) -> Result<()> {
        self.albums.clear();
        self.current_album = None;
        self.songs.clear();
        // The queue is untouched: browsing an artist's albums does not stop
        // what is playing, so the now-playing line has to keep its track.
        self.album_state   = PanelState::default();
        if let Some(artist) = self.artists.get(self.artist_state.selected) {
            self.albums         = get_artist_albums(self.active_source, &artist.id, &self.config).await?;
            self.current_artist = Some(artist.clone());
            self.mode           = ViewMode::Albums;
        }
        Ok(())
    }

    /// Open the selected album's song list.
    ///
    /// Opening a list is not the same as asking for it to be played. Starting
    /// playback here used to be unconditional, so stepping into another album
    /// while something was running killed mpv and made the list just opened
    /// the queue — the queue the reader had lined up with `q` disappeared,
    /// together with what was playing. The list now opens either way, and only
    /// starts playing when there is no queue to lose. `now_playing` is left
    /// alone for the same reason `load_albums` leaves it alone: the track that
    /// is playing belongs to the queue, not to the list on screen.
    pub async fn load_songs(&mut self) -> Result<()> {
        self.songs.clear();
        self.is_shuffle  = false;
        if let Some(album) = self.albums.get(self.album_state.selected) {
            self.songs         = get_album_songs(self.active_source, &album.id, &self.config).await?;
            self.current_album = Some(album.clone());
            self.mode          = ViewMode::Songs;
            self.song_state.selected = 0;
            self.adjust_scroll();
            if browse_starts_playback(self.queue.len()) {
                self.start_playback().await?;
            }
        }
        Ok(())
    }

    /// Open the selected playlist's song list — same rule as `load_songs`:
    /// browsing never takes a running queue away, so playback only starts
    /// when there is nothing playing to lose.
    pub async fn load_playlist_songs(&mut self) -> Result<()> {
        self.songs.clear();
        self.is_shuffle  = false;
        if let Some(playlist) = self.playlists.get(self.playlist_state.selected) {
            self.songs            = get_playlist_songs(self.active_source, &playlist.id, &self.config).await?;
            self.current_playlist = Some(playlist.clone());
            self.mode             = ViewMode::PlaylistSongs;
            self.song_state.selected = 0;
            self.adjust_scroll();
            if browse_starts_playback(self.queue.len()) {
                self.start_playback().await?;
            }
        }
        Ok(())
    }

    // ── Shuffle ───────────────────────────────────────────────────────────────

    pub async fn shuffle_and_restart(&mut self) -> Result<()> {
        if self.songs.is_empty() { return Ok(()); }
        use rand::seq::SliceRandom;
        self.songs.shuffle(&mut rand::thread_rng());
        self.song_state.selected = 0;
        self.song_state.scroll   = 0;
        self.now_playing         = None;
        self.is_shuffle          = true;
        self.status_message      = "🔀 Shuffled!".to_string();
        self.start_playback().await
    }

    // ── Jukebox ───────────────────────────────────────────────────────────────

    pub async fn start_jukebox(&mut self) -> Result<()> {
        if let Some(mut player) = self.current_player.take() { let _ = player.kill(); }
        self.is_jukebox_mode     = true;
        self.jukebox_trim_offset = 0;
        self.jukebox_fetching    = false;
        self.is_shuffle          = false;
        self.current_artist      = None;
        self.current_album       = None;
        self.current_playlist    = None;
        self.albums.clear();
        self.album_state = PanelState::default();
        self.status_message = "🎉 Jukebox – Loading songs…".to_string();
        let initial = get_random_songs(self.active_source, &self.config, 50).await?;
        if initial.is_empty() {
            self.status_message = "Jukebox: No songs found!".to_string();
            return Ok(());
        }
        self.songs          = initial;
        self.song_state     = PanelState::default();
        self.mode           = ViewMode::Jukebox;
        self.status_message = "🎉 Jukebox / Party Mode – Shuffle your library!".to_string();
        self.start_playback().await
    }

    pub async fn jukebox_tick(&mut self) -> Result<()> {
        if !self.is_jukebox_mode { return Ok(()); }
        let current = self.player_status.current_index.load(Ordering::Acquire);
        if current == usize::MAX { return Ok(()); }
        let total = self.queue.len();
        if !self.jukebox_fetching && total.saturating_sub(current) < 10 {
            self.jukebox_fetching = true;
            let config        = self.config.clone();
            let source        = self.active_source;
            let socket_path   = self.temp_dir
                .as_ref()
                .map(|t| t.path().join("mpv.sock").to_str().unwrap_or("").to_string())
                .unwrap_or_default();
            let new_songs = get_random_songs(source, &config, 30).await.unwrap_or_default();
            for song in &new_songs {
                let url = build_stream_url(&song.id, source, &config);
                // JSON IPC rather than the text form, because the per-file
                // title has to travel in the options map.
                let cmd = format!(
                    "{}\n",
                    loadfile_command(&url, "append", media_title(song).as_deref())
                );
                if !socket_path.is_empty() {
                    if let Ok(mut stream) = UnixStream::connect(&socket_path).await {
                        let _ = stream.write_all(cmd.as_bytes()).await;
                    }
                }
            }
            self.songs.extend(new_songs.clone());
            self.queue.extend(new_songs);
            let trim_until = current.saturating_sub(5);
            if trim_until > 0 && self.queue.len() > 100 {
                self.songs.drain(..trim_until);
                self.queue.drain(..trim_until);
                self.jukebox_trim_offset += trim_until;
                let corrected = current.saturating_sub(trim_until);
                self.player_status.current_index.store(corrected, Ordering::Release);
                // The queue and mpv's index both move down; the pointer the
                // rest of the app follows has to move with them. Otherwise the
                // next tick reads the trim as a track change, which resets the
                // scrobble flags and reports the same track as now playing
                // again.
                if let Some(np) = self.now_playing {
                    self.now_playing = Some(np.saturating_sub(trim_until));
                }
                self.song_state.selected = self.song_state.selected.saturating_sub(trim_until);
                self.adjust_scroll();
            }
            self.player_status.songs.store(self.queue.len(), Ordering::Release);
            self.jukebox_fetching = false;
        }
        Ok(())
    }

    // ── Playback ──────────────────────────────────────────────────────────────

    pub async fn adjust_volume(&mut self, delta: i32) {
        let volume = (self.volume as i32 + delta).clamp(0, 100) as u16;
        self.set_volume_percent(volume).await;
    }

    /// Set the volume to an absolute percentage and publish it to the desktop.
    pub async fn set_volume_percent(&mut self, percent: u16) {
        self.volume = percent.min(100);
        let cmd = format!("set volume {}\n", self.volume);
        self.send_mpv_command(&cmd).await;
        if let Some(media) = self.media.as_mut() {
            media.set_volume(self.volume as f64 / 100.0);
        }
        self.player_status.force_ui_update.store(true, Ordering::Relaxed);
    }

    /// Seek by a number of seconds (negative goes back).
    async fn seek_by(&mut self, seconds: f64) {
        if self.player_status.current_index.load(Ordering::Acquire) == usize::MAX {
            return;
        }
        let cmd = format!("seek {:.3}\n", seconds);
        self.send_mpv_command(&cmd).await;
    }

    /// Seek to an absolute position.
    async fn seek_to(&mut self, seconds: f64) {
        if self.player_status.current_index.load(Ordering::Acquire) == usize::MAX {
            return;
        }
        let cmd = format!("seek {:.3} absolute\n", seconds.max(0.0));
        self.send_mpv_command(&cmd).await;
    }

    pub async fn toggle_mute(&mut self) {
        self.is_muted = !self.is_muted;
        let cmd = format!("set mute {}\n", if self.is_muted { "yes" } else { "no" });
        self.send_mpv_command(&cmd).await;
        self.player_status.force_ui_update.store(true, Ordering::Relaxed);
    }

    pub async fn next_track(&mut self) { self.send_mpv_command("playlist-next\n").await; }
    pub async fn previous_track(&mut self) { self.send_mpv_command("playlist-prev\n").await; }

    /// Pause/Resume, analog zu mpvs eigener Space-Belegung.
    ///
    /// `cycle pause` schaltet um, ohne dass der aktuelle Zustand bekannt sein
    /// muss. `is_paused` pflegt der MonitorTask ueber `observe_property`.
    /// Bewusst kein `stop_playback`: die Wiedergabe und damit auch der
    /// aktuelle Playlist-Eintrag bleiben erhalten.
    pub async fn toggle_pause(&mut self) {
        if self.player_status.current_index.load(Ordering::Acquire) == usize::MAX {
            self.status_message = "❌ Nothing is playing".to_string();
            return;
        }
        self.send_mpv_command("cycle pause\n").await;
        self.player_status.force_ui_update.store(true, Ordering::Relaxed);
    }

    pub async fn send_mpv_command(&self, cmd: &str) {
        if let Some(ref temp_dir) = self.temp_dir {
            let socket_path = temp_dir.path().join("mpv.sock");
            match UnixStream::connect(socket_path).await {
                Ok(mut stream) => {
                    if let Err(e) = stream.write_all(cmd.as_bytes()).await {
                        eprintln!("MPV command error: {}", e);
                    }
                }
                Err(e) => eprintln!("MPV connection error: {}", e),
            }
        }
    }

    pub async fn like_current_song(&mut self) -> Result<()> {
        let current_index = self.player_status.current_index.load(Ordering::Acquire);
        if current_index == usize::MAX {
            self.status_message = "❌ No song currently playing".to_string();
            return Ok(());
        }
        let Some(song) = self.queue.get(current_index).cloned() else { return Ok(()) };

        match crate::api::endpoints::star_song(self.active_source, &song.id, &self.config).await {
            Ok(_) => {
                if let Some(s) = self.queue.get_mut(current_index) {
                    s.starred = Some("true".to_string());
                }
                // The same track may be on screen in a browse list; carry the
                // heart over so the two views agree.
                for s in self.songs.iter_mut().filter(|s| s.id == song.id) {
                    s.starred = Some("true".to_string());
                }
                self.status_message = format!("❤️ Liked: {}", song.title);
            }
            Err(e) => {
                self.status_message = format!("❌ Failed to like song: {}", e);
            }
        }
        Ok(())
    }

    // ── Song Info Overlay ─────────────────────────────────────────────────────

    pub async fn open_song_info(&mut self) -> Result<()> {
        let current = self.player_status.current_index.load(Ordering::Acquire);
        if current == usize::MAX {
            self.status_message = "❌ No song currently playing".to_string();
            return Ok(());
        }
        let Some(song) = self.queue.get(current).cloned() else { return Ok(()); };

        let key              = play_count_key(self.active_source, &song.id);
        let local_play_count = self.play_counts.get(&key).copied().unwrap_or(0);

        // Open the overlay immediately with fallback data
        self.song_info_overlay = Some(SongInfoOverlay {
            fallback_song: song.clone(),
            detail: None,
            error: None,
            local_play_count,
        });

        // Fetch detailed metadata with a timeout so the UI never hangs
        let source = self.active_source;
        let config = self.config.clone();
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            get_song_info(source, &song.id, &config),
        ).await;

        if let Some(overlay) = self.song_info_overlay.as_mut() {
            match result {
                Ok(Ok(detail)) => overlay.detail = Some(detail),
                Ok(Err(e))      => overlay.error  = Some(e.to_string()),
                Err(_)          => overlay.error  = Some("Request timed out".to_string()),
            }
        }
        Ok(())
    }

    /// Open the lyrics view for the song that is playing.
    ///
    /// The overlay appears straight away in a loading state so the key feels
    /// like it did something, and the lyrics arrive into it afterwards. The
    /// lookup is by artist and title rather than by song id, because that is
    /// what the plain Subsonic endpoint accepts.
    pub async fn open_lyrics(&mut self) -> Result<()> {
        let current = self.player_status.current_index.load(Ordering::Acquire);
        if current == usize::MAX {
            self.status_message = "❌ No song currently playing".to_string();
            return Ok(());
        }
        let Some(song) = self.queue.get(current).cloned() else { return Ok(()) };

        let artist = song.artist.clone().unwrap_or_default();
        let title  = song.title.clone();

        self.lyrics_overlay = Some(LyricsOverlay {
            title:  title.clone(),
            artist: song.artist.clone(),
            state:  LyricsState::Loading,
            scroll: 0,
            song_id: song.id.clone(),
            now_ms:  0,
            follow: true,
        });

        let source = self.active_source;
        let config = self.config.clone();
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            async {
                // A track with no artist cannot be matched by the API.
                if artist.trim().is_empty() || title.trim().is_empty() {
                    return Ok(Lyrics::default());
                }
                get_lyrics(source, &song.id, &artist, &title, &config).await
            },
        )
        .await;

        if let Some(overlay) = self.lyrics_overlay.as_mut() {
            overlay.state = match result {
                Ok(Ok(l)) => LyricsState::Ready(Box::new(l)),
                Ok(Err(e)) => LyricsState::Failed(e.to_string()),
                Err(_)     => LyricsState::Failed("Request timed out".into()),
            };
        }
        Ok(())
    }

    pub fn close_lyrics(&mut self) {
        self.lyrics_overlay = None;
    }

    /// Move the lyric highlight along with playback.
    ///
    /// The overlay is told whether the loaded lyrics still belong to the track
    /// that is playing, because the view can stay open across a song change.
    pub fn tick_lyrics(&mut self, width: u16, visible_rows: u16) {
        let Some(o) = self.lyrics_overlay.as_mut() else { return };
        let now_ms = self.player_status.current_time.load(Ordering::Relaxed) as u64;
        let current = self.player_status.current_index.load(Ordering::Acquire);
        let same_song = self.queue.get(current).map(|s| s.id == o.song_id).unwrap_or(false);
        o.follow_playback(now_ms, width, visible_rows, same_song);
    }

    /// Scroll the lyrics view. `delta` is in rows and may be negative.
    pub fn scroll_lyrics(&mut self, delta: i32, width: u16, visible_rows: u16) {
        if let Some(o) = self.lyrics_overlay.as_mut() {
            o.scroll_by(delta, width, visible_rows);
        }
    }

    /// Back to the top, and back to following playback.
    pub fn scroll_lyrics_home(&mut self) {
        if let Some(o) = self.lyrics_overlay.as_mut() { o.scroll_home(); }
    }

    /// To the end, used by the End key.
    pub fn scroll_lyrics_end(&mut self, width: u16, visible_rows: u16) {
        if let Some(o) = self.lyrics_overlay.as_mut() {
            o.scroll_end(width, visible_rows);
        }
    }

    pub fn close_song_info(&mut self) {
        self.song_info_overlay = None;
    }

    // ── Playlist management ───────────────────────────────────────────────────

    /// Open the "add to playlist" picker for the currently playing song.
    pub async fn open_playlist_picker(&mut self) -> Result<()> {
        let current = self.player_status.current_index.load(Ordering::Acquire);
        if current == usize::MAX {
            self.status_message = "❌ No song currently playing".to_string();
            return Ok(());
        }
        let Some(song) = self.queue.get(current).cloned() else { return Ok(()); };

        // Ensure we have a fresh playlist list, especially if the user just
        // switched sources or created playlists elsewhere.
        if let Ok(fresh) = get_playlists(self.active_source, &self.config).await {
            self.playlists = fresh;
        }

        self.playlist_picker = Some(PlaylistPickerOverlay {
            song,
            selected: 0,
            creating: false,
            new_name: String::new(),
            busy:     false,
        });
        Ok(())
    }

    pub fn close_playlist_picker(&mut self) {
        self.playlist_picker = None;
    }

    /// Add the currently picked song to the selected playlist.
    pub async fn confirm_playlist_pick(&mut self) -> Result<()> {
        let Some(picker) = self.playlist_picker.as_mut() else { return Ok(()); };
        picker.busy = true;

        let song  = picker.song.clone();
        let index = picker.selected;

        let Some(playlist) = self.playlists.get(index).cloned() else {
            self.status_message = "❌ No playlist selected".to_string();
            self.close_playlist_picker();
            return Ok(());
        };

        match add_song_to_playlist(self.active_source, &playlist.id, &song.id, &self.config).await {
            Ok(_) => {
                self.status_message = format!("✅ Added to '{}'", playlist.name);
                // Bump the local song count so the UI reflects the change
                // without a round-trip refetch.
                if let Some(pl) = self.playlists.iter_mut().find(|p| p.id == playlist.id) {
                    pl.song_count = pl.song_count.saturating_add(1);
                }
            }
            Err(e) => {
                self.status_message = format!("❌ Failed to add: {}", e);
            }
        }
        self.close_playlist_picker();
        Ok(())
    }

    /// Create a new playlist containing the currently picked song.
    pub async fn create_playlist_with_song(&mut self) -> Result<()> {
        let Some(picker) = self.playlist_picker.as_ref() else { return Ok(()); };
        let name = picker.new_name.trim().to_string();
        let song = picker.song.clone();

        if name.is_empty() {
            self.status_message = "❌ Playlist name cannot be empty".to_string();
            return Ok(());
        }

        match create_playlist(self.active_source, &name, Some(&song.id), &self.config).await {
            Ok(_) => {
                self.status_message = format!("✅ Created '{}'", name);
                // Refresh the playlists list so the new entry appears.
                if let Ok(fresh) = get_playlists(self.active_source, &self.config).await {
                    self.playlists = fresh;
                }
            }
            Err(e) => {
                self.status_message = format!("❌ Failed to create: {}", e);
            }
        }
        self.close_playlist_picker();
        Ok(())
    }

    /// Remove a song from the currently open playlist.
    ///
    /// The index passed to the server is the position within the *server-side*
    /// playlist, which is what `self.songs` reflects right after loading. The
    /// play queue is left alone: it is mpv's own list, and removing a track
    /// from the server-side playlist does not stop it if it is already playing.
    pub async fn remove_from_current_playlist(&mut self) -> Result<()> {
        if self.mode != ViewMode::PlaylistSongs {
            self.status_message =
                "❌ Not in a playlist view".to_string();
            return Ok(());
        }
        let Some(playlist) = self.current_playlist.as_ref().cloned() else {
            self.status_message = "❌ No playlist open".to_string();
            return Ok(());
        };
        let index = self.song_state.selected;
        if index >= self.songs.len() {
            return Ok(());
        }
        let song_title = self.songs[index].title.clone();

        match remove_song_from_playlist(self.active_source, &playlist.id, index, &self.config).await {
            Ok(_) => {
                // ── Remove locally ────────────────────────────────────────
                self.songs.remove(index);

                // The queue is not corrected here. It is mpv's playlist, and
                // a removal on the server does not change it, so `now_playing`
                // and the queue keep pointing at the same track as the audio.

                // ── Fix up the list selection ─────────────────────────────
                if self.song_state.selected >= self.songs.len() && !self.songs.is_empty() {
                    self.song_state.selected = self.songs.len() - 1;
                }

                // ── Update the playlist's local song count ────────────────
                if let Some(pl) = self.playlists.iter_mut().find(|p| p.id == playlist.id) {
                    pl.song_count = pl.song_count.saturating_sub(1);
                }

                self.status_message = format!("🗑 Removed '{}'", song_title);
                self.adjust_scroll();

                // If we just shifted the current pointer, make sure the UI
                // knows to redraw the "now playing" row correctly.
                self.player_status.force_ui_update.store(true, Ordering::Release);
            }
            Err(e) => {
                self.status_message = format!("❌ Failed to remove: {}", e);
            }
        }
        Ok(())
    }

    // ── Playback (continued) ──────────────────────────────────────────────────

    pub async fn start_playback(&mut self) -> Result<()> {
        let start_index = self.song_state.selected.min(self.songs.len().saturating_sub(1));
        let list        = self.songs.clone();
        self.start_playback_with(list, start_index).await
    }

    /// Start mpv on `list` and make that list the queue, playing from
    /// `start_index`.
    ///
    /// `start_playback` hands it the current browse list; queueing a track
    /// hands it that one song. Either way this is where the browse list and the
    /// queue part ways: `songs` carries on as whatever is on screen, and the
    /// queue becomes the order mpv actually plays.
    async fn start_playback_with(&mut self, list: Vec<Song>, start_index: usize) -> Result<()> {
        if let Some(mut player) = self.current_player.take() { let _ = player.kill(); }

        if list.is_empty() {
            // The songs arrive over IPC, so mpv would sit there forever on an
            // empty playlist — clean up after it.
            self.temp_dir = None;
            self.status_message = "Nothing to play".to_string();
            return Ok(());
        }

        self.queue       = list;
        self.queue_state = PanelState::default();
        let start_index  = start_index.min(self.queue.len() - 1);
        self.player_status.songs.store(self.queue.len(), Ordering::Release);
        self.player_status.current_index.store(usize::MAX, Ordering::Release);
        self.player_status.is_paused.store(false, Ordering::Relaxed);
        // A restart begins a new play: the flags belong to the old one, and
        // carrying them over would silently swallow the first scrobble (and
        // the first now-playing report) of the queue that is starting.
        self.player_status.current_scrobble_sent.store(false, Ordering::Release);
        self.player_status.current_now_playing_sent.store(false, Ordering::Release);
        self.player_status.current_time.store(0, Ordering::Relaxed);
        self.now_playing_started = Some(SystemTime::now());
        self.temp_dir = Some(tempfile::tempdir_in("/tmp")?);
        let socket_path     = self.temp_dir.as_ref().unwrap().path().join("mpv.sock");
        let socket_path_str = socket_path.to_str().unwrap().to_string();
        self.player_status.force_ui_update.store(true, Ordering::Release);
        self.now_playing = Some(start_index);

        // Snapshot the playlist for mpv. Songs are not passed on the command
        // line any more, because a command-line `force-media-title` is global
        // and would apply one title to the whole playlist. Each song is loaded
        // over IPC with its own title instead — see `loadfile_command`.
        let playlist: Vec<(String, Option<String>)> = self
            .queue
            .iter()
            .map(|song| {
                (
                    build_stream_url(&song.id, self.active_source, &self.config),
                    media_title(song),
                )
            })
            .collect();

        let mut command = Command::new("mpv");
        command
            .arg("--no-video")
            .arg(format!("--volume={}", self.volume))
            .arg("--really-quiet")
            .arg("--no-terminal")
            .arg("--audio-display=no")
            .arg("--loop-playlist=no")
            .arg("--msg-level=all=error")
            // Name the PipeWire/PulseAudio stream after the app, so desktop
            // audio panels group it with the MPRIS player instead of "mpv".
            .arg("--audio-client-name=TerminalDrome")
            // Stay alive with an empty playlist; the songs are pushed below.
            .arg("--idle=yes")
            .arg(format!("--input-ipc-server={}", socket_path_str));

        match command.spawn() {
            Ok(child) => {
                self.current_player = Some(child);
                let label = if self.is_jukebox_mode {
                    "🎉 Jukebox / Party Mode".to_string()
                } else if self.is_shuffle {
                    match self.mode {
                        ViewMode::PlaylistSongs =>
                            format!("🔀 {}", self.current_playlist.as_ref().map(|p| p.name.as_str()).unwrap_or("")),
                        _ =>
                            format!("🔀 {}", self.current_album.as_ref().map(|a| a.name.as_str()).unwrap_or("")),
                    }
                } else {
                    match self.mode {
                        ViewMode::PlaylistSongs =>
                            self.current_playlist.as_ref().map(|p| p.name.as_str()).unwrap_or("").to_string(),
                        _ =>
                            self.current_album.as_ref().map(|a| a.name.as_str()).unwrap_or("").to_string(),
                    }
                };
                self.status_message = format!("Playing: {}", label);

                let status_clone      = self.player_status.clone();
                let socket_path_clone = socket_path_str.clone();
                let playlist_clone    = playlist;

                tokio::spawn(async move {
                    let mut playlist_loaded = false;
                    loop {
                        match UnixStream::connect(&socket_path_clone).await {
                            Ok(mut stream) => {
                                // Observe before loading, otherwise the event
                                // for the track we select would fire before
                                // anything is watching and `current_index`
                                // would stay unset.
                                let obs_pos  = serde_json::json!({"command": ["observe_property", 1, "playlist-pos"]});
                                let obs_time = serde_json::json!({"command": ["observe_property", 2, "time-pos"]});
                                let obs_paus = serde_json::json!({"command": ["observe_property", 3, "pause"]});
                                let _ = stream.write_all(obs_pos.to_string().as_bytes()).await;
                                let _ = stream.write_all(b"\n").await;
                                let _ = stream.write_all(obs_time.to_string().as_bytes()).await;
                                let _ = stream.write_all(b"\n").await;
                                let _ = stream.write_all(obs_paus.to_string().as_bytes()).await;
                                let _ = stream.write_all(b"\n").await;

                                if !playlist_loaded {
                                    playlist_loaded = true;

                                    // Pause GLOBAL setzen, bevor irgendetwas
                                    // angehängt wird, damit der erste Song
                                    // nicht losplappt, bevor der Sprung unten
                                    // sitzt.
                                    //
                                    // Wichtig: die Pause darf auf KEINEN Fall
                                    // per-file in die Options-Map von
                                    // `loadfile`. mpv wendet per-file Options
                                    // erneut an, sobald der Eintrag aktiv
                                    // wird — dann pausiert jeder Track die
                                    // Wiedergabe und es läuft nur der erste.
                                    let hold = serde_json::json!({
                                        "command": ["set_property", "pause", "yes"]
                                    });
                                    let _ = stream.write_all(hold.to_string().as_bytes()).await;
                                    let _ = stream.write_all(b"\n").await;

                                    for (url, title) in &playlist_clone {
                                        let cmd = loadfile_command(url, "append", title.as_deref());
                                        let _ = stream.write_all(cmd.as_bytes()).await;
                                        let _ = stream.write_all(b"\n").await;
                                    }

                                    let select = serde_json::json!({
                                        "command": ["set_property", "playlist-pos", start_index]
                                    });
                                    let _ = stream.write_all(select.to_string().as_bytes()).await;
                                    let _ = stream.write_all(b"\n").await;

                                    let resume = serde_json::json!({
                                        "command": ["set_property", "pause", "no"]
                                    });
                                    let _ = stream.write_all(resume.to_string().as_bytes()).await;
                                    let _ = stream.write_all(b"\n").await;
                                }

                                let mut buf    = String::new();
                                let mut reader = BufReader::new(stream);
                                while let Ok(n) = reader.read_line(&mut buf).await {
                                    if n == 0 { break; }
                                    if let Ok(ev) = serde_json::from_str::<Value>(buf.trim()) {
                                        if let (Some(Value::String(name)), Some(data)) =
                                            (ev.get("name"), ev.get("data"))
                                        {
                                            match name.as_str() {
                                                "playlist-pos" => {
                                                    if let Some(idx) = data.as_i64().or_else(|| data.as_f64().map(|f| f as i64)) {
                                                        let i = idx as usize;
                                                        if i < status_clone.songs.load(Ordering::Acquire) {
                                                            status_clone.current_index.store(i, Ordering::Release);
                                                            status_clone.force_ui_update.store(true, Ordering::Release);
                                                        }
                                                    }
                                                }
                                                "time-pos" => {
                                                    if let Some(t) = data.as_f64() {
                                                        status_clone.current_time.store((t * 1000.0) as u32, Ordering::Relaxed);
                                                    }
                                                }
                                                // mpv meldet jeden Pause-Wechsel, auch
                                                // den aus `cycle pause` heraus.
                                                // `time-pos` friert bei Pause von
                                                // selbst ein, den Fortschritt
                                                // deshalb hier NICHT zuruecksetzen.
                                                "pause" => {
                                                    let paused = data.as_bool().unwrap_or(false);
                                                    status_clone.is_paused.store(paused, Ordering::Relaxed);
                                                    status_clone.force_ui_update.store(true, Ordering::Release);
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                    buf.clear();
                                }
                            }
                            Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,                        }
                        if status_clone.should_quit.load(Ordering::Acquire) { break; }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                });
            }
            Err(e) => self.status_message = format!("Error starting mpv: {}", e),
        }
        Ok(())
    }

    pub async fn stop_playback(&mut self) {
        self.player_status.should_quit.store(true, Ordering::Relaxed);
        if let Some(mut player) = self.current_player.take() { let _ = player.kill(); }
        self.visualizer.stop_ffmpeg_feeder();
        self.status_message      = "Stopped".to_string();
        self.now_playing         = None;
        self.now_playing_started = None;
        self.queue.clear();
        self.queue_state         = PanelState::default();
        self.is_jukebox_mode     = false;
        self.jukebox_trim_offset = 0;
        self.is_shuffle          = false;
        self.player_status.current_index.store(usize::MAX, Ordering::Relaxed);
        self.player_status.current_time.store(0, Ordering::Relaxed);
        self.player_status.current_scrobble_sent.store(false, Ordering::Relaxed);
        self.player_status.current_now_playing_sent.store(false, Ordering::Relaxed);
        self.player_status.is_paused.store(false, Ordering::Relaxed);
        self.player_status.should_quit.store(false, Ordering::Relaxed);
        self.player_status.force_ui_update.store(true, Ordering::Relaxed);
    }

    // ── Queue ─────────────────────────────────────────────────────────────────

    /// The track the queue keys act on: the highlighted row in whichever list
    /// is on screen.
    pub fn selected_song(&self) -> Option<Song> {
        match self.mode {
            ViewMode::Songs
            | ViewMode::PlaylistSongs
            | ViewMode::Jukebox
            | ViewMode::Visualizer => self.songs.get(self.song_state.selected).cloned(),
            ViewMode::Queue => self.queue.get(self.queue_state.selected).cloned(),
            ViewMode::Artists | ViewMode::Albums | ViewMode::Playlists => None,
        }
    }

    /// Whether mpv is up. It stays alive on an empty playlist, so the process
    /// is the signal that there is a queue to add to.
    fn has_player(&self) -> bool { self.current_player.is_some() }

    /// Append the highlighted track to the end of the queue.
    ///
    /// With nothing playing there is no queue to append to, so this starts one
    /// with the track instead — which is what the key means to a reader who
    /// pressed it on a track they want to hear.
    pub async fn add_to_queue(&mut self) -> Result<()> {
        let Some(song) = self.selected_song() else {
            self.status_message = "❌ No song selected".to_string();
            return Ok(());
        };
        if !self.has_player() {
            self.start_playback_with(vec![song], 0).await?;
            return Ok(());
        }
        let url = build_stream_url(&song.id, self.active_source, &self.config);
        let cmd = format!("{}\n", loadfile_command(&url, "append", media_title(&song).as_deref()));
        self.send_mpv_command(&cmd).await;
        self.queue.push(song.clone());
        self.player_status.songs.store(self.queue.len(), Ordering::Release);
        self.status_message = format!("➕ Queued: {}", song.title);
        Ok(())
    }

    /// Put the highlighted track directly after the one that is playing.
    pub async fn play_next(&mut self) -> Result<()> {
        let Some(song) = self.selected_song() else {
            self.status_message = "❌ No song selected".to_string();
            return Ok(());
        };
        if !self.has_player() {
            self.start_playback_with(vec![song], 0).await?;
            return Ok(());
        }
        let current = self.player_status.current_index.load(Ordering::Acquire);
        let pos     = play_next_position(current, self.queue.len());
        let url = build_stream_url(&song.id, self.active_source, &self.config);
        let cmd = format!("{}\n", loadfile_command(&url, "insert-next", media_title(&song).as_deref()));
        self.send_mpv_command(&cmd).await;
        self.queue.insert(pos, song.clone());
        self.player_status.songs.store(self.queue.len(), Ordering::Release);
        self.status_message = format!("⏭ Playing next: {}", song.title);
        Ok(())
    }

    /// Show the queue, or close it again if it is already up.
    pub fn toggle_queue_view(&mut self) {
        if self.is_jukebox_mode {
            self.status_message = "🎉 Jukebox mode has its own queue".to_string();
            return;
        }
        // The visualizer owns the whole screen while it is up; leaving it
        // through here would strand its audio feed. Close it first.
        if self.mode == ViewMode::Visualizer {
            self.status_message = "❌ Close the visualizer first".to_string();
            return;
        }
        if self.mode == ViewMode::Queue {
            self.mode = if self.prev_mode == ViewMode::Queue { ViewMode::Artists } else { self.prev_mode };
        } else {
            self.prev_mode = self.mode;
            self.mode      = ViewMode::Queue;
            self.queue_state.clamp(self.queue.len());
            self.adjust_scroll();
        }
    }

    /// Drop the highlighted track from the queue and from mpv.
    pub async fn remove_from_queue(&mut self) -> Result<()> {
        if self.mode != ViewMode::Queue {
            self.status_message = "❌ Not in the queue view".to_string();
            return Ok(());
        }
        let index = self.queue_state.selected;
        if index >= self.queue.len() { return Ok(()); }
        let title   = self.queue[index].title.clone();
        let current = self.player_status.current_index.load(Ordering::Acquire);

        // Remove it on mpv's side first; the local list is the mirror.
        let cmd = format!("{}\n", serde_json::json!({"command": ["playlist-remove", index]}));
        self.send_mpv_command(&cmd).await;
        self.queue.remove(index);

        // Everything after the removed entry shifts down one, and so does the
        // playing position if it sat behind it.
        if current != usize::MAX && index < current {
            let corrected = current - 1;
            self.player_status.current_index.store(corrected, Ordering::Release);
            if self.now_playing == Some(current) {
                self.now_playing = Some(corrected);
            }
        } else if current != usize::MAX && index == current {
            // mpv moves on to whatever takes the removed track's place, which
            // may well be the same index. Clearing the pointer makes the next
            // tick treat that as a fresh track, so scrobbling and the lyrics
            // view restart instead of carrying the old track's state over.
            self.now_playing = None;
        }

        self.queue_state.clamp(self.queue.len());
        self.player_status.songs.store(self.queue.len(), Ordering::Release);
        self.adjust_scroll();
        self.player_status.force_ui_update.store(true, Ordering::Release);
        self.status_message = format!("🗑 Removed from queue: {}", title);
        Ok(())
    }

    pub async fn update_now_playing(&mut self) {
        let current_index = self.player_status.current_index.load(Ordering::Acquire);
        let prev_index    = self.now_playing.unwrap_or(usize::MAX);
        let queue_len     = self.queue.len();

        if current_index != prev_index {
            if current_index < queue_len {
                self.player_status.current_scrobble_sent.store(false, Ordering::Release);
                self.player_status.current_now_playing_sent.store(false, Ordering::Release);
                self.now_playing = Some(current_index);
                // The old track's clock says nothing about the new one. Left
                // in place it would make the new track look minutes into its
                // play on the very first tick and scrobble it immediately.
                self.player_status.current_time.store(0, Ordering::Relaxed);
                self.now_playing_started = Some(SystemTime::now());
                self.follow_playback_in_view(current_index);
                self.save_state().unwrap_or_else(|e| eprintln!("Failed to save state: {}", e));
                if self.mode == ViewMode::Visualizer {
                    if let Some(fifo) = self.visualizer.fifo_path().map(|p| p.to_path_buf()) {
                        if let Some(song) = self.queue.get(current_index) {
                            let url = build_stream_url(&song.id, self.active_source, &self.config);
                            self.visualizer.start_ffmpeg_feeder(&url, &fifo, 0);
                        }
                    }
                }
            } else if queue_len > 0 && !self.is_jukebox_mode {
                self.now_playing = None;
                self.now_playing_started = None;
                self.player_status.current_index.store(usize::MAX, Ordering::Release);
                self.save_state().unwrap_or_else(|e| eprintln!("Failed to save state: {}", e));
            }
        }

        // Announce the track once mpv has actually moved to it. This is what
        // the server's `getNowPlaying` reports — and therefore what a web
        // widget or a scrobbling bridge polling it sees. Sending it only on an
        // index change would miss the first track, whose index `start_playback`
        // already parked in `now_playing`; the flag covers both cases.
        if current_index != usize::MAX
            && current_index < queue_len
            && !self.player_status.current_now_playing_sent.swap(true, Ordering::AcqRel)
        {
            if let Some(song) = self.queue.get(current_index).cloned() {
                let position = (self.player_status.current_time.load(Ordering::Relaxed) / 1000) as u64;
                self.announce_now_playing(&song, position);
            }
        }

        // Keep the desktop's media controls in step with mpv. Cheap when
        // nothing changed, and independent from the server announcement above.
        self.sync_media().await;
    }

    /// Publish the current track, status and position to the desktop.
    ///
    /// MPRIS is push-based: metadata goes out when the track changes, the
    /// status when play/pause flips, and the position once per second while
    /// playing. Sending the same values on every tick would spam the bar with
    /// `PropertiesChanged` signals, so everything is diffed first.
    async fn sync_media(&mut self) {
        if self.media.is_none() {
            return;
        }

        let current_index = self.player_status.current_index.load(Ordering::Acquire);
        let song = if current_index < self.queue.len() {
            self.queue.get(current_index).cloned()
        } else {
            None
        };

        let track_id = song.as_ref().map(|song| song.id.clone());
        if track_id != self.media_track_id {
            let art_url = match song.as_ref() {
                Some(song) => {
                    crate::media::art_url_for(song, self.active_source, &self.config).await
                }
                None => None,
            };

            if let Some(media) = self.media.as_mut() {
                match song.as_ref() {
                    Some(song) => media.set_track(
                        &song.title,
                        song.artist.as_deref(),
                        song.album.as_deref(),
                        art_url.as_deref(),
                        song.duration,
                    ),
                    None => media.clear(),
                }
            }

            self.media_track_id = track_id;
            self.media_playing = None;
            self.media_progress_sec = 0;
        }

        // A cleared player is already "Stopped"; sending "Paused" on top of it
        // would make an idle player look alive.
        if song.is_none() {
            return;
        }

        let playing = !self.player_status.is_paused.load(Ordering::Relaxed);
        let position_sec =
            (self.player_status.current_time.load(Ordering::Relaxed) / 1000) as u64;
        let status_changed = self.media_playing != Some(playing);
        let progress_changed = self.media_progress_sec != position_sec;

        if status_changed || progress_changed {
            if let Some(media) = self.media.as_mut() {
                media.set_playing(playing, position_sec as f64);
            }
            self.media_playing = Some(playing);
            self.media_progress_sec = position_sec;
        }
    }

    /// Apply control requests that arrived from the desktop's media controls.
    pub async fn handle_media_events(&mut self) {
        loop {
            let Some(event) = self
                .media_events
                .as_mut()
                .and_then(|events| events.try_recv().ok())
            else {
                return;
            };

            let playing = self.player_status.current_index.load(Ordering::Acquire) != usize::MAX;
            let paused = self.player_status.is_paused.load(Ordering::Relaxed);

            match event {
                crate::media::MediaEvent::Play => {
                    if playing && paused {
                        self.toggle_pause().await;
                    }
                }
                crate::media::MediaEvent::Pause => {
                    if playing && !paused {
                        self.toggle_pause().await;
                    }
                }
                crate::media::MediaEvent::Toggle => self.toggle_pause().await,
                crate::media::MediaEvent::Next => self.next_track().await,
                crate::media::MediaEvent::Previous => self.previous_track().await,
                crate::media::MediaEvent::Stop => self.stop_playback().await,
                crate::media::MediaEvent::SeekBy { forward, seconds } => {
                    self.seek_by(if forward { seconds } else { -seconds }).await;
                }
                crate::media::MediaEvent::SetPosition(seconds) => {
                    self.seek_to(seconds).await;
                }
                crate::media::MediaEvent::SetVolume(volume) => {
                    self.set_volume_percent((volume.clamp(0.0, 1.0) * 100.0).round() as u16)
                        .await;
                }
                crate::media::MediaEvent::Quit => self.should_quit = true,
            }
        }
    }

    /// Tell the server what is playing, off the UI thread.
    ///
    /// Best effort: a failed announcement must not interrupt playback or hold
    /// up the interface, so the request is spawned and only its error ends up
    /// on stderr.
    fn announce_now_playing(&self, song: &Song, position_secs: u64) {
        let source    = self.active_source;
        let config    = self.config.clone();
        let song_id   = song.id.clone();

        tokio::spawn(async move {
            if let Err(e) = now_playing(source, &song_id, position_secs, &config).await {
                eprintln!("now-playing rejected by {}: {}", source.label(), e);
            }
        });
    }

    /// Bring the row that just started playing into view, in whichever list is
    /// on screen.
    ///
    /// In the queue view that is the queue itself. Elsewhere the playing track
    /// is looked up in the browse list by id, because the two lists are no
    /// longer the same and an index into one means nothing in the other. A
    /// search results list is left alone: it is a deliberate shortlist, and
    /// having it jump around under the reader would undo the search.
    fn follow_playback_in_view(&mut self, index: usize) {
        if self.mode == ViewMode::Queue {
            if index < self.queue.len() {
                self.queue_state.selected = index;
                self.adjust_scroll();
            }
            return;
        }
        if self.is_search_mode { return; }
        let Some(song) = self.queue.get(index) else { return };
        if let Some(pos) = self.songs.iter().position(|s| s.id == song.id) {
            self.song_state.selected = pos;
            self.adjust_scroll();
        }
    }

    /// The track mpv is on right now, looked up in the queue.
    pub fn now_playing_song(&self) -> Option<&Song> {
        self.now_playing.and_then(|i| self.queue.get(i))
    }

    // ── Scrobbling + local play counting ──────────────────────────────────────

    pub async fn check_and_scrobble(&mut self) {
        let current_index = self.player_status.current_index.load(Ordering::Acquire);
        if current_index == usize::MAX { return; }
        let Some(song) = self.queue.get(current_index).cloned() else { return };

        let current_time_sec = (self.player_status.current_time.load(Ordering::Relaxed) / 1000) as u64;
        let Some(scrobble_at) = scrobble_point(song.duration) else { return };
        if current_time_sec < scrobble_at { return; }
        // `swap` rather than load-then-store: this runs on every tick, and two
        // ticks must never both decide to submit the same play.
        if self.player_status.current_scrobble_sent.swap(true, Ordering::AcqRel) { return; }

        // 1. Local play count — always, source-independent
        let key = play_count_key(self.active_source, &song.id);
        *self.play_counts.entry(key).or_insert(0) += 1;
        let _ = self.save_state();

        // 2. Server scrobble — timestamped with the start of the play, not
        //    with this tick. Best effort, but not silent: Bandcamp's Subsonic
        //    beta rejects several of these calls, and knowing which ones is
        //    the only way to tell a real bug from an unsupported endpoint.
        let timestamp_ms = self
            .now_playing_started
            .unwrap_or_else(SystemTime::now)
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        spawn_scrobble(self.active_source, self.config.clone(), song, timestamp_ms);
    }

    // ── Music Source Toggle ───────────────────────────────────────────────────

    /// The current view, in the form that gets remembered per source.
    fn view_state(&self) -> SourceViewState {
        SourceViewState {
            mode:             self.mode,
            artist_state:     self.artist_state,
            album_state:      self.album_state,
            song_state:       self.song_state,
            playlist_state:   self.playlist_state,
            current_artist:   self.current_artist.clone(),
            current_album:    self.current_album.clone(),
            current_playlist: self.current_playlist.clone(),
        }
    }

    /// Remember the current view under `source`, so a later switch back finds it.
    fn remember_view_for(&mut self, source: MusicSource) {
        self.source_views.insert(source, self.view_state());
    }

    /// Put a remembered view back on screen.
    fn apply_view_state(&mut self, saved: SourceViewState) {
        self.mode             = saved.restorable_mode();
        self.prev_mode        = self.mode;
        self.artist_state     = saved.artist_state;
        self.album_state      = saved.album_state;
        self.song_state       = saved.song_state;
        self.playlist_state   = saved.playlist_state;
        self.current_artist   = saved.current_artist;
        self.current_album    = saved.current_album;
        self.current_playlist = saved.current_playlist;
    }

    /// Report a view that could not be put back, and fall back to the artist
    /// list. Staying in a view whose rows never arrived would draw an empty
    /// panel, which reads as a bug rather than as a server that said no.
    fn view_restore_failed(&mut self, what: &str, e: anyhow::Error) {
        self.status_message = format!("❌ {} {}: {}", self.active_source.label(), what, e);
        self.mode = ViewMode::Artists;
    }

    /// Fetch the rows for the view being restored.
    ///
    /// The songs are fetched straight from the API rather than through
    /// `load_songs`, because those start playback and a source switch stops it.
    /// Resuming the tune on the way back would be a change nobody asked for.
    async fn restore_view_data(&mut self) {
        match self.mode {
            ViewMode::Albums => {
                let Some(artist) = self.current_artist.clone() else { return };
                match get_artist_albums(self.active_source, &artist.id, &self.config).await {
                    Ok(albums) => self.albums = albums,
                    Err(e)     => self.view_restore_failed("albums", e),
                }
            }
            ViewMode::Songs => {
                let Some(album) = self.current_album.clone() else { return };
                match get_album_songs(self.active_source, &album.id, &self.config).await {
                    Ok(songs) => self.songs = songs,
                    Err(e)    => self.view_restore_failed("songs", e),
                }
            }
            ViewMode::PlaylistSongs => {
                let Some(playlist) = self.current_playlist.clone() else { return };
                match get_playlist_songs(self.active_source, &playlist.id, &self.config).await {
                    Ok(songs) => self.songs = songs,
                    Err(e)    => self.view_restore_failed("playlist", e),
                }
            }
            // The artist and playlist lists are fetched for every switch
            // anyway, and jukebox, the visualizer and the queue are not
            // restored at all.
            ViewMode::Artists | ViewMode::Playlists | ViewMode::Jukebox | ViewMode::Visualizer | ViewMode::Queue => {}
        }
    }

    pub async fn toggle_music_source(&mut self) -> Result<()> {
        let target = self.active_source.toggled();

        if !is_source_usable(target, &self.config) {
            self.status_message = match target {
                MusicSource::Navidrome => "⚠️ Navidrome is not configured".to_string(),
                MusicSource::Bandcamp if self.config.bandcamp.is_none() => {
                    "⚠️ No Bandcamp server configured in config.toml".to_string()
                }
                MusicSource::Bandcamp => {
                    "⚠️ Bandcamp is disabled or incomplete in config.toml \
                     (needs enabled = true, url, username and a token/salt or password)"
                        .to_string()
                }
            };
            return Ok(());
        }

        // Remember where this source was left before its library is torn down.
        // Without this the two sources overwrite each other's state on every
        // switch and neither ever comes back to where it was.
        let plan = plan_source_switch(self.source_views.get(&target));
        self.remember_view_for(self.active_source);

        self.active_source = target;

        self.stop_playback().await;

        // The lists are the other server's and have to be fetched again. The
        // position inside them is ours to keep, so it is not cleared here.
        self.artists.clear();
        self.albums.clear();
        self.songs.clear();
        self.playlists.clear();
        self.search_results.clear();
        self.search_query.clear();
        self.is_search_mode = false;

        self.status_message = format!("🔄 Switched to {}", self.active_source.label());

        self.apply_view_state(plan.restore);

        match get_artists(self.active_source, &self.config).await {
            Ok(artists) => {
                self.artists = artists;
                if self.artists.is_empty() {
                    self.status_message =
                        format!("{} returned no artists", self.active_source.label());
                }
            }
            Err(e) => {
                self.status_message =
                    format!("❌ {}: {}", self.active_source.label(), e);
            }
        }

        match get_playlists(self.active_source, &self.config).await {
            Ok(playlists) => self.playlists = playlists,
            Err(e) => {
                self.status_message =
                    format!("❌ {} playlists: {}", self.active_source.label(), e);
            }
        }

        if plan.returning {
            self.restore_view_data().await;
        }

        // The lists are back, so the remembered positions can be checked
        // against them. This is the step that makes a saved index safe: it was
        // an index into this source's list last time, but the list now on
        // screen is the one that was just fetched, and the two need not be the
        // same length.
        self.artist_state.clamp(self.artists.len());
        self.album_state.clamp(self.albums.len());
        self.song_state.clamp(self.songs.len());
        self.playlist_state.clamp(self.playlists.len());

        // A view whose rows never arrived cannot be shown, however well it was
        // remembered. The artist list is the one that always has something.
        let rows_gone = match self.mode {
            ViewMode::Albums        => self.albums.is_empty(),
            ViewMode::Songs         => self.songs.is_empty(),
            ViewMode::PlaylistSongs => self.songs.is_empty(),
            ViewMode::Playlists     => self.playlists.is_empty(),
            _                       => false,
        };
        if rows_gone {
            self.mode = ViewMode::Artists;
        }

        // The snapshot is now stale in one respect: the panel positions have
        // been clamped, and a shorter list on the next switch back should not
        // drag an impossible index along with it.
        self.remember_view_for(self.active_source);

        let _ = self.save_state();
        self.player_status.force_ui_update.store(true, Ordering::Release);
        Ok(())
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// The title mpv should display for `song`.
///
/// mpv reads its title from the ID3 tags embedded in the stream. Navidrome
/// includes them, Bandcamp does not — and without tags mpv has nothing to
/// show. The metadata is already known from the Subsonic API, so hand it to
/// mpv directly instead of relying on tags the server may not embed.
pub fn media_title(song: &Song) -> Option<String> {
    let title = song.title.trim();
    if title.is_empty() {
        return None;
    }

    let artist = song.artist.as_deref().unwrap_or("").trim();
    if artist.is_empty() {
        Some(title.to_string())
    } else {
        Some(format!("{} - {}", artist, title))
    }
}

/// A JSON-IPC `loadfile` command carrying per-file options.
///
/// `force-media-title` has to travel inside the options map: given on mpv's
/// command line it is a global option, so the last value would win for every
/// track. The options map of `loadfile` is the only way to scope a title to the
/// file it belongs to.
fn loadfile_command(url: &str, flags: &str, title: Option<&str>) -> String {
    let mut options = serde_json::Map::new();
    if let Some(title) = title {
        options.insert("force-media-title".into(), Value::String(title.to_string()));
    }

    // Hier gehören ausschliesslich echte per-file-Optionen hinein. Globale
    // Wiedergabe-Properties — insbesondere `pause` — bitte NICHT hier setzen:
    // mpv wendet die Options-Map erneut an, sobald der Eintrag aktiv wird, und
    // pausierte damit jeder weitere Song die Wiedergabe. Solche Properties
    // gehören per `set_property` gesetzt (siehe `start_playback`).
    //
    // The trailing `1` is the 1-based append position, required positionally
    // before the options map.
    serde_json::json!({
        "command": ["loadfile", url, flags, 1, Value::Object(options)]
    })
    .to_string()
}

/// Where a "play next" track lands in the queue.
///
/// mpv's `insert-next` puts the track directly after the one that is playing,
/// so the mirror has to insert at the same place. Before the first track has
/// reported a position there is nothing to sit behind yet, and the track goes
/// to slot 1 — still queued, just after whatever is starting. `queue_len` is
/// the length before the insert, which keeps the position from landing past
/// the end.
pub fn play_next_position(current_index: usize, queue_len: usize) -> usize {
    match current_index {
        usize::MAX => 1,
        i => i.saturating_add(1),
    }
    .min(queue_len)
}

/// Whether opening a browse list — an album, a playlist — may start it playing.
///
/// `queue_len` is the queue as it stands before the list is opened. An empty
/// queue means there is nothing playing and nothing to lose, so opening a list
/// plays it, which is the behaviour a reader who pressed `→` on an album
/// expects. A queue that is not empty is mpv's list: starting the album just
/// opened would restart the player and throw it away, so the list opens
/// silently and the queue carries on. Playback of the list on screen still
/// starts explicitly, with `Enter` on a track.
pub fn browse_starts_playback(queue_len: usize) -> bool {
    queue_len == 0
}

/// When a play counts as a listen.
///
/// This is the Last.fm rule, which the servers and the bridges behind them
/// assume: half the track, but no later than four minutes in, and nothing at
/// all for tracks shorter than 30 seconds. The ten seconds this used to be is
/// not a listen, it is a keypress — skipping through an album scrobbled every
/// track touched. A track of unknown length falls back to the four-minute
/// mark, since there is no half to take.
fn scrobble_point(duration_secs: u64) -> Option<u64> {
    if duration_secs == 0 {
        return Some(240);
    }
    if duration_secs < 30 {
        return None;
    }
    Some(std::cmp::min(duration_secs / 2, 240))
}

/// Submit a play in the background, retrying a couple of times.
///
/// This is called from the UI tick, which must not wait on a network round
/// trip: a server that is slow or down would freeze the interface. The flag
/// that keeps one play from being submitted twice is set by the caller; the
/// retries here only cover transport and server hiccups.
fn spawn_scrobble(source: MusicSource, config: Config, song: Song, timestamp_ms: u128) {
    tokio::spawn(async move {
        let mut last_error = None;
        for attempt in 0..3u64 {
            match scrobble(source, &song.id, timestamp_ms, &config).await {
                Ok(()) => return,
                Err(e) => {
                    last_error = Some(e);
                    if attempt < 2 {
                        tokio::time::sleep(Duration::from_secs(2 * (attempt + 1))).await;
                    }
                }
            }
        }
        if let Some(e) = last_error {
            eprintln!("scrobble rejected by {}: {}", source.label(), e);
        }
    });
}

fn play_count_key(source: MusicSource, song_id: &str) -> String {
    format!("{:?}:{}", source, song_id)
}

pub fn normalize_for_search(s: &str) -> String {
    s.to_lowercase()
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The round trip from the bug report: sit somewhere in the Navidrome
    /// artist list, go to Bandcamp and come back.
    #[test]
    fn a_source_comes_back_to_where_it_was_left() {
        let mut views: HashMap<MusicSource, SourceViewState> = HashMap::new();

        // Reading the Navidrome artist list, scrolled down to the Fs.
        let navidrome = SourceViewState {
            artist_state: PanelState { selected: 412, scroll: 405 },
            ..Default::default()
        };
        views.insert(MusicSource::Navidrome, navidrome);

        // Switch to Bandcamp, which has never been visited.
        let plan = plan_source_switch(views.get(&MusicSource::Bandcamp));
        assert!(!plan.returning, "a first visit has nothing to come back to");
        assert_eq!(plan.restore.mode, ViewMode::Artists);
        views.insert(MusicSource::Bandcamp, plan.restore);

        // And back again.
        let plan = plan_source_switch(views.get(&MusicSource::Navidrome));
        assert!(plan.returning, "Navidrome was left mid-list and says so");
        assert_eq!(plan.restore.artist_state.selected, 412, "the selection");
        assert_eq!(plan.restore.artist_state.scroll, 405, "and the scroll");
    }

    /// A source is left alone while another one is being visited.
    #[test]
    fn one_sources_position_does_not_leak_into_the_other() {
        let mut views: HashMap<MusicSource, SourceViewState> = HashMap::new();
        let navidrome = SourceViewState {
            artist_state: PanelState { selected: 412, scroll: 405 },
            ..Default::default()
        };
        views.insert(MusicSource::Navidrome, navidrome);

        // Bandcamp, browsed to an album of its own.
        let bandcamp = SourceViewState {
            mode:           ViewMode::Albums,
            artist_state:   PanelState { selected: 7, scroll: 3 },
            current_artist: Some(Artist {
                id:   "bc-1".into(),
                name: "Someone Else".into(),
            }),
            ..Default::default()
        };
        views.insert(MusicSource::Bandcamp, bandcamp);

        // Bandcamp to Navidrome: Bandcamp's album must not follow along.
        let plan = plan_source_switch(views.get(&MusicSource::Navidrome));
        assert_eq!(plan.restore.mode, ViewMode::Artists, "Navidrome was on the list");
        assert_eq!(plan.restore.artist_state.selected, 412);
        assert!(plan.restore.current_artist.is_none(), "and had no artist open");

        // Navidrome to Bandcamp: the album comes back with it.
        let plan = plan_source_switch(views.get(&MusicSource::Bandcamp));
        assert_eq!(plan.restore.mode, ViewMode::Albums);
        assert_eq!(
            plan.restore.current_artist.as_ref().map(|a| a.id.as_str()),
            Some("bc-1")
        );
    }

    /// The state file restores a view on startup, and that view belongs to the
    /// active source. It has to be seeded into the per-source memory, or the
    /// first switch away and back after a restart would find nothing and drop
    /// the reader back at the top — losing the place the state file had just
    /// gone to the trouble of keeping.
    #[test]
    fn a_view_restored_at_startup_is_already_remembered() {
        // What `App::new` does with the view it loaded: put it under the active
        // source before the first switch.
        let restored = SourceViewState {
            mode:           ViewMode::Albums,
            artist_state:   PanelState { selected: 412, scroll: 405 },
            current_artist: Some(Artist { id: "nd-1".into(), name: "Fugees".into() }),
            ..Default::default()
        };
        let mut views: HashMap<MusicSource, SourceViewState> = HashMap::new();
        views.insert(MusicSource::Navidrome, restored);

        // Startup put us on Navidrome in an album, so Bandcamp is the first
        // visit and lands on the artist list...
        let plan = plan_source_switch(views.get(&MusicSource::Bandcamp));
        assert!(!plan.returning);
        assert_eq!(plan.restore.mode, ViewMode::Artists);

        // ...and coming back finds the seeded view rather than an empty one.
        let plan = plan_source_switch(views.get(&MusicSource::Navidrome));
        assert!(plan.returning, "the seeded view is there to be found");
        assert_eq!(plan.restore.mode, ViewMode::Albums);
        assert_eq!(plan.restore.artist_state.selected, 412);
    }

    /// An index means a different thing on the other source, so it has to be
    /// checked against the list that actually came back.
    #[test]
    fn a_saved_index_past_the_end_of_the_new_list_is_pulled_back() {        let mut artist_state = PanelState { selected: 412, scroll: 405 };

        // Bandcamp has 30 artists, so index 412 points at nothing.
        artist_state.clamp(30);
        assert_eq!(artist_state.selected, 29, "the last one that exists");
        assert_eq!(artist_state.scroll, 29, "and scrolled to it, not past it");

        // An empty list has no last one, and the index still has to be legal.
        artist_state.clamp(0);
        assert_eq!(artist_state.selected, 0);
        assert_eq!(artist_state.scroll, 0);
    }

    /// A scroll offset below the selection is fine; one above it would leave the
    /// highlighted line off the top of the panel.
    #[test]
    fn clamping_never_leaves_the_selection_above_the_scroll() {
        let mut p = PanelState { selected: 5, scroll: 9 };
        p.clamp(100);
        assert_eq!(p.scroll, 5, "scroll follows the selection down");
        assert!(p.scroll <= p.selected);
    }

    /// Modes that stand on something not in the snapshot cannot be restored.
    #[test]
    fn modes_that_need_a_queue_fall_back_to_the_artist_list() {
        let jukebox = SourceViewState {
            mode:         ViewMode::Jukebox,
            artist_state: PanelState { selected: 9, scroll: 4 },
            ..Default::default()
        };
        assert_eq!(jukebox.restorable_mode(), ViewMode::Artists, "the queue is not remembered");

        let visualizer = SourceViewState { mode: ViewMode::Visualizer, ..Default::default() };
        assert_eq!(visualizer.restorable_mode(), ViewMode::Artists);

        let queue = SourceViewState { mode: ViewMode::Queue, ..Default::default() };
        assert_eq!(queue.restorable_mode(), ViewMode::Artists, "the queue is not remembered either");

        // The rest are all backed by a list the source can be asked for again.
        for mode in [ViewMode::Artists, ViewMode::Albums, ViewMode::Songs, ViewMode::Playlists, ViewMode::PlaylistSongs] {
            let s = SourceViewState { mode, ..Default::default() };
            assert_eq!(s.restorable_mode(), mode);
        }
    }

    /// Regressionstest: ein Album oder eine Playlist zu oeffnen hat die
    /// Wiedergabe frueher immer neu gestartet — mpv wurde neu aufgebaut und
    /// die Queue, die gerade lief, war damit weg. Das Oeffnen einer Liste
    /// entscheidet jetzt allein, ob es ueberhaupt eine Queue zu verlieren
    /// gibt.
    #[test]
    fn opening_a_list_does_not_take_a_running_queue_away() {
        // Nothing is playing: there is no queue to lose, so the list that was
        // opened is the thing to play.
        assert!(browse_starts_playback(0), "ohne Queue wird das geoeffnete Album gespielt");

        // Something is playing and was lined up with `q`: browsing into
        // another album must leave both the queue and the track running.
        assert!(!browse_starts_playback(1), "eine Queue besteht aus mindestens einem Titel");
        assert!(!browse_starts_playback(17), "und je groesser, desto weniger darf sie beim Blaettern verloren gehen");
    }

    /// Regressionstest: der Scrobble-Punkt lag bei zehn Sekunden. Wer ein
    /// Album durchzappt, hat damit jeden Track als gehoert gemeldet. Gezaehlt
    /// wird jetzt nach der Last.fm-Regel, die auch Navidrome selbst anwendet.
    #[test]
    fn a_play_counts_at_half_the_track_or_four_minutes() {
        assert_eq!(scrobble_point(60), Some(30), "halbe Laenge bei kurzen Tracks");
        assert_eq!(scrobble_point(360), Some(180));
        assert_eq!(scrobble_point(1000), Some(240), "nie spaeter als vier Minuten");
        assert_eq!(scrobble_point(0), Some(240), "unbekannte Laenge faellt auf die Obergrenze zurueck");
        assert_eq!(scrobble_point(29), None, "unter 30 Sekunden ist kein Listen");
        assert_eq!(scrobble_point(30), Some(15));
    }

    fn song(title: &str, artist: Option<&str>) -> Song {
        Song {
            id:        "1".to_string(),
            title:     title.to_string(),
            artist:    artist.map(|a| a.to_string()),
            album:     Some("Album".to_string()),
            cover_art: None,
            duration:  100,
            track:     Some(1),
            starred:   None,
        }
    }

    #[test]
    fn media_title_combines_artist_and_title() {
        assert_eq!(
            media_title(&song("Transmission", Some("Joy Division"))).as_deref(),
            Some("Joy Division - Transmission")
        );
    }

    #[test]
    fn media_title_falls_back_to_title_without_artist() {
        assert_eq!(media_title(&song("Transmission", None)).as_deref(), Some("Transmission"));
        // An artist that is present but blank should not produce a leading dash.
        assert_eq!(media_title(&song("Transmission", Some("   "))).as_deref(), Some("Transmission"));
    }

    #[test]
    fn media_title_is_none_for_an_empty_title() {
        // Without a title there is nothing better to show than mpv's own
        // fallback, so let it keep that.
        assert_eq!(media_title(&song("", Some("Joy Division"))), None);
        assert_eq!(media_title(&song("   ", None)), None);
    }

    #[test]
    fn loadfile_places_the_title_in_the_options_map() {
        let cmd = loadfile_command("http://x/stream?id=1", "append", Some("A - B"));
        let parsed: Value = serde_json::from_str(&cmd).unwrap();
        let arr = parsed["command"].as_array().unwrap();

        assert_eq!(arr[0].as_str(), Some("loadfile"));
        assert_eq!(arr[1].as_str(), Some("http://x/stream?id=1"));
        assert_eq!(arr[2].as_str(), Some("append"));
        // The 1-based append position has to sit before the options map.
        assert_eq!(arr[3].as_u64(), Some(1));

        assert_eq!(arr[4]["force-media-title"].as_str(), Some("A - B"));
    }

    #[test]
    fn loadfile_never_sets_a_global_playback_property() {
        // Regressionstest: eine per-file gesetzte `pause` wird von mpv erneut
        // angewandt, sobald der Eintrag aktiv wird. Dadurch pausierte jeder
        // Folge-Song und die Wiedergabe stoppte nach dem ersten Track. Globale
        // Properties gehoeren per `set_property` in `start_playback`.
        let cmd = loadfile_command("http://x/s", "append", Some("T"));
        let parsed: Value = serde_json::from_str(&cmd).unwrap();
        let options = parsed["command"][4].as_object().unwrap();

        assert!(!options.contains_key("pause"));
        // Grundsätzlich: die Options-Map traegt nur force-media-title.
        assert_eq!(options.len(), 1);
        assert!(options.contains_key("force-media-title"));
    }

    #[test]
    fn loadfile_without_a_title_carries_no_options() {
        let cmd = loadfile_command("http://x/s", "append", None);
        let parsed: Value = serde_json::from_str(&cmd).unwrap();
        assert!(parsed["command"][4].as_object().unwrap().is_empty());
    }

    #[test]
    fn loadfile_escapes_awkward_titles() {
        // These would break mpv's text IPC and the command line; the JSON
        // options map has to carry them intact.
        let title = r#"Zitat "hier" & Backslash \ und Komma, = Zeichen"#;
        let cmd = loadfile_command("http://x/s", "append", Some(title));
        let parsed: Value = serde_json::from_str(&cmd).unwrap();
        assert_eq!(
            parsed["command"][4]["force-media-title"].as_str(),
            Some(title)
        );
    }

    /// "Play next" mirrors mpv's `insert-next`: one slot behind the playing
    /// track, never past the end.
    #[test]
    fn play_next_lands_right_after_the_playing_track() {
        assert_eq!(play_next_position(0, 10), 1);
        assert_eq!(play_next_position(3, 10), 4);
        // The last track has nothing behind it, so it goes on the end.
        assert_eq!(play_next_position(4, 5), 5);
    }

    /// Before mpv has reported a position, "next" still means after the track
    /// that is starting up rather than before it.
    #[test]
    fn play_next_without_a_reported_position_uses_the_second_slot() {
        assert_eq!(play_next_position(usize::MAX, 5), 1);
        assert_eq!(play_next_position(usize::MAX, 0), 0);
    }
}
