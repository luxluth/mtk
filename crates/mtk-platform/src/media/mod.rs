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
//!     // Only what is named here is asked of the app.
//!     controls: media::Controls::PLAY | media::Controls::PAUSE,
//!     playback: media::Playback::Playing,
//!     ..Default::default()
//! });
//! ```

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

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
    pub kind: Kind,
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

/// What a track is. Only Windows shows it: a video has its title and artists
/// there, and nothing of an album.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Music,
    Video,
}

bitflags::bitflags! {
    /// What the app lets the system ask of it, each for the [`Event`] of the
    /// same name. None by default. It may change at any time, as when the last
    /// track of a queue has no next one.
    ///
    /// What is left out is shown as unavailable where the system can show
    /// that, and never reaches the app.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Controls: u16 {
        const PLAY = 1 << 0;
        /// With [`Self::PLAY`], also allows [`Event::PlayPause`].
        const PAUSE = 1 << 1;
        const STOP = 1 << 2;
        const NEXT = 1 << 3;
        const PREVIOUS = 1 << 4;
        const SEEK = 1 << 5;
        const SHUFFLE = 1 << 6;
        const REPEAT = 1 << 7;
        /// Only Linux has it.
        const VOLUME = 1 << 8;
        /// Only Linux has it.
        const RAISE = 1 << 9;
        /// Only Linux has it.
        const QUIT = 1 << 10;
    }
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

/// How the current track plays, and what can be done about it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct State {
    pub controls: Controls,
    pub playback: Playback,
    pub position: Duration,
    /// Shown with [`Controls::SHUFFLE`].
    pub shuffle: bool,
    /// Shown with [`Controls::REPEAT`].
    pub repeat: Repeat,
    /// From 0 to 1. Shown with [`Controls::VOLUME`].
    pub volume: f32,
    /// How fast it plays, 1 being its normal speed. The position moves on by
    /// it between two updates.
    pub rate: f64,
    /// The slowest and the fastest it can be asked to play, which must have 1
    /// between them. Both are 1 by default: the rate is the app's alone.
    pub min_rate: f64,
    pub max_rate: f64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            controls: Controls::empty(),
            playback: Playback::default(),
            position: Duration::ZERO,
            shuffle: false,
            repeat: Repeat::default(),
            volume: 1.0,
            rate: 1.0,
            min_rate: 1.0,
            max_rate: 1.0,
        }
    }
}

/// What is asked of the app. It answers with [`Session::set_state`], once done.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    /// Play from there in the current track.
    Seek(Duration),
    SetShuffle(bool),
    SetRepeat(Repeat),
    /// From 0 to 1.
    SetVolume(f32),
    /// From [`State::min_rate`] to [`State::max_rate`].
    SetRate(f64),
    /// Show the app's window.
    Raise,
    Quit,
}

#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
impl State {
    fn has_rates(&self) -> bool {
        self.min_rate < self.max_rate
    }

    /// Whether the app lets `event` be asked of it.
    fn allows(&self, event: Event) -> bool {
        self.controls.contains(match event {
            Event::Play => Controls::PLAY,
            Event::Pause => Controls::PAUSE,
            Event::PlayPause => Controls::PLAY | Controls::PAUSE,
            Event::Stop => Controls::STOP,
            Event::Next => Controls::NEXT,
            Event::Previous => Controls::PREVIOUS,
            Event::Seek(_) => Controls::SEEK,
            Event::SetShuffle(_) => Controls::SHUFFLE,
            Event::SetRepeat(_) => Controls::REPEAT,
            Event::SetVolume(_) => Controls::VOLUME,
            Event::Raise => Controls::RAISE,
            Event::Quit => Controls::QUIT,
            Event::SetRate(rate) => {
                return self.has_rates() && (self.min_rate..=self.max_rate).contains(&rate);
            }
        })
    }

    /// How fast the position moves by itself.
    fn speed(&self) -> f64 {
        match self.playback {
            Playback::Playing => self.rate,
            _ => 0.0,
        }
    }
}

#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
enum Command {
    Track(Option<Box<Track>>),
    State(State),
    Position(Duration),
}

/// Hands events to the app, but for those it does not allow.
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
struct Listener {
    on_event: Box<dyn Fn(Event) + Send + Sync>,
    state: Mutex<State>,
}

#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
impl Listener {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, event: Event) {
        // The lock is not held while the app is called.
        let allowed = self.state().allows(event);
        if allowed {
            (self.on_event)(event);
        }
    }
}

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
                let listener = Arc::new(Listener {
                    on_event: Box::new(on_event),
                    state: Mutex::default(),
                });
                if let Err(e) = backend::run(self.app, self.commands, listener) {
                    log::error!("the media session ended: {e}");
                }
            });
        if let Err(e) = spawned {
            log::error!("cannot start the media session: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_hears_only_what_it_allows() {
        let state = State {
            controls: Controls::PLAY | Controls::NEXT,
            ..Default::default()
        };
        assert!(state.allows(Event::Play));
        assert!(state.allows(Event::Next));
        assert!(!state.allows(Event::Pause));
        assert!(!state.allows(Event::Seek(Duration::ZERO)));
        // It may turn out to be either.
        assert!(!state.allows(Event::PlayPause));

        let none = State::default();
        for event in [Event::Play, Event::SetVolume(1.0), Event::Quit] {
            assert!(!none.allows(event), "{event:?}");
        }
    }

    #[test]
    fn a_rate_is_asked_within_its_bounds() {
        // Not even the one it has, when it cannot change.
        assert!(!State::default().allows(Event::SetRate(1.0)));

        let state = State {
            min_rate: 0.5,
            max_rate: 2.0,
            ..Default::default()
        };
        for (rate, allowed) in [(0.5, true), (2.0, true), (0.4, false), (f64::NAN, false)] {
            assert_eq!(state.allows(Event::SetRate(rate)), allowed, "{rate}");
        }
    }
}
