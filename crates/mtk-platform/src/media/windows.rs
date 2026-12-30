//! The media panel of Windows, on its lock screen and by its volume, and the
//! media keys: "system media transport controls".

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use windows::{
    Foundation::TypedEventHandler,
    Media::{
        AutoRepeatModeChangeRequestedEventArgs, MediaPlaybackAutoRepeatMode, MediaPlaybackStatus,
        MediaPlaybackType, Playback::MediaPlayer, PlaybackPositionChangeRequestedEventArgs,
        PlaybackRateChangeRequestedEventArgs, ShuffleEnabledChangeRequestedEventArgs,
        SystemMediaTransportControls, SystemMediaTransportControlsButton,
        SystemMediaTransportControlsButtonPressedEventArgs,
        SystemMediaTransportControlsTimelineProperties,
    },
    Storage::{StorageFile, Streams::RandomAccessStreamReference},
    Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
    core::{HSTRING, Result},
};
use windows_time::TimeSpan;

use super::{
    Command, Controls, Event, Kind, Listener, Playback, Repeat, State, Track, timeline::Timeline,
};
use crate::App;

/// How often the position is told while a track plays without a jump: Windows
/// asks for no more than it needs to draw it.
const TIMELINE_EVERY: Duration = Duration::from_secs(4);

pub type Sender = mpsc::Sender<Command>;
pub type Receiver = mpsc::Receiver<Command>;

pub fn channel() -> (Sender, Receiver) {
    mpsc::channel()
}

// Windows finds the app's name by itself: see `App::register`.
pub fn run(_: App, commands: Receiver, listener: Arc<Listener>) -> Result<()> {
    // SAFETY: nothing to uphold; it fails if the thread already has another
    // model, and COM works all the same.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut panel = Panel::new(listener.clone())?;

    while let Ok(command) = commands.recv() {
        let told = match command {
            Command::Track(track) => panel.show_track(track.map(|track| *track)),
            Command::State(state) => {
                *listener.state() = state;
                panel.show_state(state)
            }
            Command::Position(position) => panel.show_position(position, panel.timeline.speed()),
        };
        if let Err(e) = told {
            log::warn!("cannot update the media controls: {e}");
        }
    }
    Ok(())
}

struct Panel {
    // Never plays anything: it is what gives a thread without a window its
    // controls, and they last as long as it.
    _player: MediaPlayer,
    controls: SystemMediaTransportControls,
    track: Option<Track>,
    state: State,
    timeline: Timeline,
}

impl Panel {
    fn new(listener: Arc<Listener>) -> Result<Self> {
        let player = MediaPlayer::new()?;
        // It would drive the controls by its own playback.
        player.CommandManager()?.SetIsEnabled(false)?;
        let controls = player.SystemMediaTransportControls()?;

        controls.SetIsEnabled(false)?;
        listen(&controls, listener)?;

        Ok(Self {
            _player: player,
            controls,
            track: None,
            state: State::default(),
            timeline: Timeline::new(Duration::ZERO, 0.0, Instant::now()),
        })
    }

    fn show_track(&mut self, track: Option<Track>) -> Result<()> {
        if self.track == track {
            return Ok(());
        }
        let now = Instant::now();
        let id = |track: &Option<Track>| track.as_ref().map(|track| track.id.clone());
        let position = if id(&self.track) == id(&track) {
            self.timeline.position(now)
        } else {
            Duration::ZERO
        };
        self.track = track;

        let updater = self.controls.DisplayUpdater()?;
        updater.ClearAll()?;
        // Without a track there is no panel, and the media keys are left to
        // the other apps.
        self.controls.SetIsEnabled(self.track.is_some())?;
        self.show_playback()?;
        if let Some(track) = &self.track {
            let title = HSTRING::from(&track.title);
            let artists = HSTRING::from(track.artists.join(", "));
            match track.kind {
                Kind::Music => {
                    updater.SetType(MediaPlaybackType::Music)?;
                    let music = updater.MusicProperties()?;
                    music.SetTitle(&title)?;
                    music.SetArtist(&artists)?;
                    music.SetAlbumTitle(&HSTRING::from(&track.album))?;
                    music.SetAlbumArtist(&HSTRING::from(&track.album_artist))?;
                    music.SetTrackNumber(track.number)?;
                }
                Kind::Video => {
                    updater.SetType(MediaPlaybackType::Video)?;
                    let video = updater.VideoProperties()?;
                    video.SetTitle(&title)?;
                    video.SetSubtitle(&artists)?;
                }
            }
            if let Some(cover) = &track.cover {
                // The rest is worth telling without it.
                match picture(cover) {
                    Ok(picture) => updater.SetThumbnail(&picture)?,
                    Err(e) => log::warn!("cannot show {}: {e}", cover.display()),
                }
            }
        }
        updater.Update()?;
        self.write_position(position, self.timeline.speed(), now)
    }

    fn show_state(&mut self, state: State) -> Result<()> {
        let old = std::mem::replace(&mut self.state, state);
        let has = |control| state.controls.contains(control);
        self.controls.SetIsPlayEnabled(has(Controls::PLAY))?;
        self.controls.SetIsPauseEnabled(has(Controls::PAUSE))?;
        self.controls.SetIsStopEnabled(has(Controls::STOP))?;
        self.controls.SetIsNextEnabled(has(Controls::NEXT))?;
        self.controls
            .SetIsPreviousEnabled(has(Controls::PREVIOUS))?;

        self.show_playback()?;
        self.controls
            .SetShuffleEnabled(state.shuffle && has(Controls::SHUFFLE))?;
        self.controls
            .SetAutoRepeatMode(auto_repeat_mode(if has(Controls::REPEAT) {
                state.repeat
            } else {
                Repeat::Off
            }))?;
        self.controls.SetPlaybackRate(state.rate)?;

        if (old.controls ^ state.controls).contains(Controls::SEEK) {
            self.write_position(state.position, state.speed(), Instant::now())
        } else {
            self.show_position(state.position, state.speed())
        }
    }

    fn show_playback(&self) -> Result<()> {
        self.controls.SetPlaybackStatus(match self.state.playback {
            _ if self.track.is_none() => MediaPlaybackStatus::Closed,
            Playback::Stopped => MediaPlaybackStatus::Stopped,
            Playback::Paused => MediaPlaybackStatus::Paused,
            Playback::Playing => MediaPlaybackStatus::Playing,
        })
    }

    fn show_position(&mut self, position: Duration, speed: f64) -> Result<()> {
        let now = Instant::now();
        if self.timeline.speed() != speed
            || self.timeline.is_jump(position, now)
            || self.timeline.played_on(now) >= TIMELINE_EVERY
        {
            self.write_position(position, speed, now)?;
        }
        Ok(())
    }

    fn write_position(&mut self, position: Duration, speed: f64, now: Instant) -> Result<()> {
        let duration = self.track.as_ref().map_or(Duration::ZERO, |t| t.duration);
        let position = position.min(duration);
        self.timeline = Timeline::new(position, speed, now);

        // Where it can be asked to go: nowhere else, without the control.
        let (from, to) = if self.state.controls.contains(Controls::SEEK) {
            (Duration::ZERO, duration)
        } else {
            (position, position)
        };

        let timeline = SystemMediaTransportControlsTimelineProperties::new()?;
        timeline.SetStartTime(time_span(Duration::ZERO))?;
        timeline.SetMinSeekTime(time_span(from))?;
        timeline.SetPosition(time_span(position))?;
        timeline.SetMaxSeekTime(time_span(to))?;
        timeline.SetEndTime(time_span(duration))?;
        self.controls.UpdateTimelineProperties(&timeline)
    }
}

/// Tells the app what is asked of it on the controls.
fn listen(controls: &SystemMediaTransportControls, listener: Arc<Listener>) -> Result<()> {
    type Source = SystemMediaTransportControls;

    let app = listener.clone();
    controls.ButtonPressed(&TypedEventHandler::<
        Source,
        SystemMediaTransportControlsButtonPressedEventArgs,
    >::new(move |_, args| {
        match args.ok()?.Button()? {
            SystemMediaTransportControlsButton::Play => app.tell(Event::Play),
            SystemMediaTransportControlsButton::Pause => app.tell(Event::Pause),
            SystemMediaTransportControlsButton::Stop => app.tell(Event::Stop),
            SystemMediaTransportControlsButton::Next => app.tell(Event::Next),
            SystemMediaTransportControlsButton::Previous => app.tell(Event::Previous),
            _ => {}
        }
        Ok(())
    }))?;

    let app = listener.clone();
    controls.PlaybackPositionChangeRequested(&TypedEventHandler::<
        Source,
        PlaybackPositionChangeRequestedEventArgs,
    >::new(move |_, args| {
        let position = args.ok()?.RequestedPlaybackPosition()?;
        app.tell(Event::Seek(duration(position)));
        Ok(())
    }))?;

    let app = listener.clone();
    controls.ShuffleEnabledChangeRequested(&TypedEventHandler::<
        Source,
        ShuffleEnabledChangeRequestedEventArgs,
    >::new(move |_, args| {
        app.tell(Event::SetShuffle(args.ok()?.RequestedShuffleEnabled()?));
        Ok(())
    }))?;

    let app = listener.clone();
    controls.PlaybackRateChangeRequested(&TypedEventHandler::<
        Source,
        PlaybackRateChangeRequestedEventArgs,
    >::new(move |_, args| {
        app.tell(Event::SetRate(args.ok()?.RequestedPlaybackRate()?));
        Ok(())
    }))?;

    controls.AutoRepeatModeChangeRequested(&TypedEventHandler::<
        Source,
        AutoRepeatModeChangeRequestedEventArgs,
    >::new(move |_, args| {
        let mode = args.ok()?.RequestedAutoRepeatMode()?;
        listener.tell(Event::SetRepeat(repeat(mode)));
        Ok(())
    }))?;
    Ok(())
}

// Windows counts in tenths of a microsecond.
fn time_span(duration: Duration) -> TimeSpan {
    TimeSpan {
        duration: (duration.as_nanos() / 100) as i64,
    }
}

fn duration(span: TimeSpan) -> Duration {
    Duration::from_micros(span.duration.max(0) as u64 / 10)
}

fn picture(path: &Path) -> Result<RandomAccessStreamReference> {
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
    RandomAccessStreamReference::CreateFromFile(&file)
}

fn auto_repeat_mode(repeat: Repeat) -> MediaPlaybackAutoRepeatMode {
    match repeat {
        Repeat::Off => MediaPlaybackAutoRepeatMode::None,
        Repeat::Track => MediaPlaybackAutoRepeatMode::Track,
        Repeat::Queue => MediaPlaybackAutoRepeatMode::List,
    }
}

fn repeat(mode: MediaPlaybackAutoRepeatMode) -> Repeat {
    match mode {
        MediaPlaybackAutoRepeatMode::Track => Repeat::Track,
        MediaPlaybackAutoRepeatMode::List => Repeat::Queue,
        _ => Repeat::Off,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duration_comes_back_the_same() {
        let span = time_span(Duration::from_secs(1));
        assert_eq!(span.duration, 10_000_000);
        assert_eq!(duration(span), Duration::from_secs(1));
        // One before the start is the start.
        assert_eq!(duration(TimeSpan { duration: -5 }), Duration::ZERO);
    }

    #[test]
    fn a_repeat_mode_comes_back_the_same() {
        for mode in [Repeat::Off, Repeat::Track, Repeat::Queue] {
            assert_eq!(repeat(auto_repeat_mode(mode)), mode);
        }
    }
}
