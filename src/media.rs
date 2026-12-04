//! Desktop media integration.
//!
//! TerminalDrome plays through mpv, but mpv is an implementation detail: the
//! desktop's media controls should say TerminalDrome. On Linux this module
//! publishes the standard MPRIS interfaces on the session bus, so the Omarchy
//! bar, `playerctl`, media keys and every other MPRIS client see the current
//! track and can control playback. On macOS it feeds the MediaPlayer framework
//! through the same souvlaki calls.
//!
//! macOS caveat: MediaPlayer only publishes for AppKit app processes with a
//! running main run loop (in practice, a window). A TUI started from Terminal
//! is not such a process, so these calls are harmless there but may not show
//! up in Control Center. A small `.app` agent with a hidden window is the
//! missing piece; the Linux and macOS code paths below are otherwise identical.
//!
//! On other targets [`MediaService`] is a no-op.

/// A control request from a desktop media client.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaEvent {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    /// `Seek` without an amount, or `SeekBy`. `seconds` is positive; `forward`
    /// says which way to move.
    SeekBy { forward: bool, seconds: f64 },
    /// `SetPosition` with an absolute position in seconds.
    SetPosition(f64),
    /// `SetVolume` with a value from 0.0 to 1.0.
    SetVolume(f64),
    Quit,
}

/// The name this process publishes. On Linux it is the MPRIS D-Bus name; the
/// `.instance<pid>` suffix is the convention the MPRIS spec suggests for
/// several instances of one player, and Omarchy strips it again when it labels
/// the player. macOS ignores the name (MediaPlayer identifies by process).
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn dbus_name() -> String {
    format!(
        "org.mpris.MediaPlayer2.terminaldrome.instance{}",
        std::process::id()
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use super::{dbus_name, MediaEvent};
    use souvlaki::{
        MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
        PlatformConfig, SeekDirection,
    };
    use std::time::Duration;
    use tokio::sync::mpsc::UnboundedReceiver;

    /// The live MPRIS player. Keeping this value alive is what keeps the
    /// D-Bus name owned; dropping it detaches from the bus.
    pub struct MediaService {
        controls: MediaControls,
    }

    impl MediaService {
        /// Create the service and an event receiver for control requests.
        ///
        /// Returns `None` when there is no session bus (headless shell, SSH
        /// session) or the D-Bus setup fails. Playback must keep working in
        /// that case, so this is deliberately best effort.
        pub fn new() -> Option<(Self, UnboundedReceiver<MediaEvent>)> {
            // Without a session bus there is nothing to own on Linux. macOS
            // needs no such check; MediaPlayer is always present.
            #[cfg(target_os = "linux")]
            if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
                return None;
            }

            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let full_name = dbus_name();
            let short_name = full_name
                .strip_prefix("org.mpris.MediaPlayer2.")
                .unwrap_or(&full_name);
            let config = PlatformConfig {
                display_name: "TerminalDrome",
                dbus_name: short_name,
                hwnd: None,
            };
            let mut controls = MediaControls::new(config).ok()?;
            controls
                .attach(move |event| {
                    if let Some(event) = map_event(event) {
                        // The receiver lives in the app loop. A closed
                        // receiver only means the app is shutting down.
                        let _ = tx.send(event);
                    }
                })
                .ok()?;

            Some((Self { controls }, rx))
        }

        pub fn set_track(
            &mut self,
            title: &str,
            artist: Option<&str>,
            album: Option<&str>,
            art_url: Option<&str>,
            duration_secs: u64,
        ) {
            let metadata = MediaMetadata {
                title: Some(title),
                artist,
                album,
                cover_url: art_url,
                duration: (duration_secs > 0).then(|| Duration::from_secs(duration_secs)),
            };
            let _ = self.controls.set_metadata(metadata);
        }

        pub fn set_playing(&mut self, playing: bool, position_secs: f64) {
            let progress = Some(MediaPosition(Duration::from_secs_f64(
                position_secs.max(0.0),
            )));
            let playback = if playing {
                MediaPlayback::Playing { progress }
            } else {
                MediaPlayback::Paused { progress }
            };
            let _ = self.controls.set_playback(playback);
        }

        pub fn clear(&mut self) {
            let _ = self.controls.set_metadata(MediaMetadata::default());
            let _ = self.controls.set_playback(MediaPlayback::Stopped);
        }

        pub fn set_volume(&mut self, volume: f64) {
            // MediaPlayer has no volume property for remote controls; the
            // system volume keys stay with macOS.
            #[cfg(target_os = "linux")]
            let _ = self.controls.set_volume(volume.clamp(0.0, 1.0));
            #[cfg(not(target_os = "linux"))]
            let _ = volume;
        }
    }

    fn map_event(event: MediaControlEvent) -> Option<MediaEvent> {
        Some(match event {
            MediaControlEvent::Play => MediaEvent::Play,
            MediaControlEvent::Pause => MediaEvent::Pause,
            MediaControlEvent::Toggle => MediaEvent::Toggle,
            MediaControlEvent::Next => MediaEvent::Next,
            MediaControlEvent::Previous => MediaEvent::Previous,
            MediaControlEvent::Stop => MediaEvent::Stop,
            // A bare Seek has no amount attached; step ten seconds.
            MediaControlEvent::Seek(direction) => MediaEvent::SeekBy {
                forward: direction == SeekDirection::Forward,
                seconds: 10.0,
            },
            MediaControlEvent::SeekBy(direction, amount) => MediaEvent::SeekBy {
                forward: direction == SeekDirection::Forward,
                seconds: amount.as_secs_f64(),
            },
            MediaControlEvent::SetPosition(position) => {
                MediaEvent::SetPosition(position.0.as_secs_f64())
            }
            MediaControlEvent::SetVolume(volume) => MediaEvent::SetVolume(volume),
            MediaControlEvent::Quit => MediaEvent::Quit,
            _ => return None,
        })
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    use super::MediaEvent;
    use tokio::sync::mpsc::UnboundedReceiver;

    /// No-op stand-in so the rest of the app compiles unchanged on Windows.
    pub struct MediaService;

    impl MediaService {
        pub fn new() -> Option<(Self, UnboundedReceiver<MediaEvent>)> {
            None
        }

        pub fn set_track(
            &mut self,
            _title: &str,
            _artist: Option<&str>,
            _album: Option<&str>,
            _art_url: Option<&str>,
            _duration_secs: u64,
        ) {
        }

        pub fn set_playing(&mut self, _playing: bool, _position_secs: f64) {}

        pub fn clear(&mut self) {}

        pub fn set_volume(&mut self, _volume: f64) {}
    }
}

pub use platform::MediaService;

/// Build a `file://` URL for the track's cover, downloading and caching it in
/// the temp directory on first use.
///
/// MPRIS expects a URL rather than raw image data. A local file keeps the
/// Subsonic credentials out of the D-Bus metadata.
pub async fn art_url_for(
    song: &crate::api::models::Song,
    source: crate::api::endpoints::MusicSource,
    config: &crate::config::Config,
) -> Option<String> {
    let cover_id = song.cover_art.as_deref()?;
    let safe: String = cover_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();

    for ext in ["jpg", "png", "gif", "webp", "img"] {
        let path = std::env::temp_dir().join(format!("terminaldrome-cover-{safe}.{ext}"));
        if path.exists() {
            return Some(format!("file://{}", path.display()));
        }
    }

    let bytes = crate::cover::fetch_cover_art(cover_id, source, config)
        .await
        .ok()?;
    let ext = image_ext(&bytes);
    let path = std::env::temp_dir().join(format!("terminaldrome-cover-{safe}.{ext}"));
    std::fs::write(&path, bytes).ok()?;
    Some(format!("file://{}", path.display()))
}

fn image_ext(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "jpg"
    } else if bytes.starts_with(b"GIF8") {
        "gif"
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        "img"
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Duration;

    /// The service runs on its own thread, so give it a moment to claim the
    /// name before asking the bus. The name carries our pid, so no other
    /// process can collide with this test.
    #[test]
    fn publishes_metadata_and_playback_status() {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            return;
        }

        let Some((mut media, _events)) = MediaService::new() else {
            return;
        };
        media.set_track(
            "Test Title",
            Some("Test Artist"),
            Some("Test Album"),
            None,
            123,
        );
        media.set_playing(true, 0.0);
        std::thread::sleep(Duration::from_millis(500));

        let name = dbus_name();
        let metadata = get_property(&name, "Metadata");
        assert!(
            metadata.contains("Test Title"),
            "metadata is missing the title: {metadata}"
        );
        assert!(
            metadata.contains("Test Artist"),
            "metadata is missing the artist: {metadata}"
        );

        let status = get_property(&name, "PlaybackStatus");
        assert!(
            status.contains("Playing"),
            "unexpected playback status: {status}"
        );
    }

    fn get_property(name: &str, property: &str) -> String {
        let output = Command::new("busctl")
            .args([
                "--user",
                "get-property",
                name,
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
                property,
            ])
            .output()
            .expect("run busctl");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}
