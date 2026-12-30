//! The media keys, and the system's panel for what plays: MPRIS on Linux, the
//! "system media transport controls" on Windows. Other systems have no backend
//! yet: a session can be made there, and does nothing.
//!
//! ```no_run
//! use mtk_platform::{App, media};
//!
//! const APP: App = App {
//!     name: "Player",
//!     desktop_entry: "player",
//!     windows_id: "Company.Player",
//! };
//!
//! // The session goes in the app's state, before there is a window.
//! let (session, events) = media::session(APP);
//!
//! // Once there is one, `window.handle().send(…)` fits here.
//! events.listen(|event| println!("{event:?}"));
//!
//! session.set_track(Some(media::Track {
//!     id: "1".into(),
//!     title: "Song".into(),
//!     ..Default::default()
//! }));
//! session.set_state(media::State {
//!     playback: media::Playback::Playing,
//!     ..Default::default()
//! });
//! ```

use std::{path::PathBuf, sync::Arc, time::Duration};

use crate::App;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod backend;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod backend;
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
#[path = "none.rs"]
mod backend;

#[cfg(any(target_os = "linux", target_os = "windows"))]
mod timeline;

/// A track, as the system shows it. What is empty, zero or `None` is unknown;
/// a system leaves out what it has no place for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Track {
    /// Tells this track from the others.
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub album_artist: String,
    pub genres: Vec<String>,
    /// The place of the track on its disc, from 1.
    pub number: u32,
    /// The disc of the album it is on, from 1.
    pub disc: u32,
    /// When it came out, in ISO 8601: a year alone will do.
    pub date: String,
    pub duration: Duration,
    /// The file it plays from.
    pub file: Option<PathBuf>,
    /// The file of its cover. An absolute path.
    pub cover: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Playback {
    #[default]
    Stopped,
    Paused,
    Playing,
}

/// What plays again once it ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    Track,
    Queue,
}

/// How the current track plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct State {
    pub playback: Playback,
    pub position: Duration,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// From 0 to 1. Only Linux shows it.
    pub volume: f32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            playback: Playback::default(),
            position: Duration::ZERO,
            shuffle: false,
            repeat: Repeat::default(),
            volume: 1.0,
        }
    }
}

/// What is asked of the app. It answers with [`Session::set_state`], once done.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    Play,
    Pause,
    PlayPause,
    Next,
    Previous,
    /// Play from there in the current track.
    Seek(Duration),
    SetShuffle(bool),
    SetRepeat(Repeat),
    /// From 0 to 1. Only Linux asks for it.
    SetVolume(f32),
}

#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
enum Command {
    Track(Option<Box<Track>>),
    State(State),
    Position(Duration),
}

type Listener = Arc<dyn Fn(Event) + Send + Sync>;

/// Creates a media session: the half that tells the system what plays, and the
/// half that hears from it. Nothing shows until [`Events::listen`]; what is
/// told before waits for it.
pub fn session(app: App) -> (Session, Events) {
    let (sender, receiver) = backend::channel();
    (
        Session { commands: sender },
        Events {
            app,
            commands: receiver,
        },
    )
}

/// Tells the system what plays. The session ends with its last clone.
///
/// None of its methods wait for the system.
#[derive(Clone)]
pub struct Session {
    commands: backend::Sender,
}

impl Session {
    /// Shows `track` as the current one, or nothing. A new track starts from
    /// zero; one with the same id has only its details changed.
    pub fn set_track(&self, track: Option<Track>) {
        self.send(Command::Track(track.map(Box::new)));
    }

    pub fn set_state(&self, state: State) {
        self.send(Command::State(state));
    }

    /// Tells the position alone, which can be done often: the system hears of
    /// it when it has to.
    pub fn set_position(&self, position: Duration) {
        self.send(Command::Position(position));
    }

    fn send(&self, command: Command) {
        // The backend may have failed, and said so then.
        let _ = self.commands.send(command);
    }
}

/// Hears what the system asks of the app.
#[must_use = "the session shows nothing until `listen` is called"]
pub struct Events {
    app: App,
    commands: backend::Receiver,
}

impl Events {
    /// Starts the session on a thread of its own. `on_event` is called from
    /// threads of the system's choosing, and must not block.
    pub fn listen(self, on_event: impl Fn(Event) + Send + Sync + 'static) {
        let spawned = std::thread::Builder::new()
            .name("mtk-media".to_string())
            .spawn(move || {
                if let Err(e) = backend::run(self.app, self.commands, Arc::new(on_event)) {
                    log::error!("the media session ended: {e}");
                }
            });
        if let Err(e) = spawned {
            log::error!("cannot start the media session: {e}");
        }
    }
}
