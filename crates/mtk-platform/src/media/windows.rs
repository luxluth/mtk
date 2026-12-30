//! The media panel of Windows, on its lock screen and by its volume, and the
//! media keys: "system media transport controls".

use std::{
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use windows::{
    Foundation::TypedEventHandler,
    Media::{
        AutoRepeatModeChangeRequestedEventArgs, MediaPlaybackAutoRepeatMode, MediaPlaybackStatus,
        MediaPlaybackType, Playback::MediaPlayer, PlaybackPositionChangeRequestedEventArgs,
        ShuffleEnabledChangeRequestedEventArgs, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
        SystemMediaTransportControlsTimelineProperties,
    },
    Storage::{StorageFile, Streams::RandomAccessStreamReference},
    Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
    core::{HSTRING, Result},
};
use windows_time::TimeSpan;

use super::{Command, Event, Listener, Playback, Repeat, State, Track, timeline::Timeline};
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
pub fn run(_: App, commands: Receiver, listener: Listener) -> Result<()> {
    // SAFETY: nothing to uphold; it fails if the thread already has another
    // model, and COM works all the same.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut controls = Controls::new(listener)?;

    while let Ok(command) = commands.recv() {
        let told = match command {
            Command::Track(track) => controls.show_track(track.map(|track| *track)),
            Command::State(state) => controls.show_state(state),
            Command::Position(position) => {
                let playing = controls.timeline.is_playing();
                controls.show_position(position, playing)
            }
        };
        if let Err(e) = told {
            log::warn!("cannot update the media controls: {e}");
        }
    }
    Ok(())
}

struct Controls {
    // Never plays anything: it is what gives a thread without a window its
    // controls, and they last as long as it.
    _player: MediaPlayer,
    controls: SystemMediaTransportControls,
    track: Option<Track>,
    playback: Playback,
    timeline: Timeline,
}

impl Controls {
    fn new(listener: Listener) -> Result<Self> {
        let player = MediaPlayer::new()?;
        // It would drive the controls by its own playback.
        player.CommandManager()?.SetIsEnabled(false)?;
        let controls = player.SystemMediaTransportControls()?;

        controls.SetIsEnabled(false)?;
        controls.SetIsPlayEnabled(true)?;
        controls.SetIsPauseEnabled(true)?;
        controls.SetIsNextEnabled(true)?;
        controls.SetIsPreviousEnabled(true)?;
        listen(&controls, listener)?;

        Ok(Self {
            _player: player,
            controls,
            track: None,
            playback: Playback::Stopped,
            timeline: Timeline::new(Duration::ZERO, false, Instant::now()),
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
            updater.SetType(MediaPlaybackType::Music)?;
            let music = updater.MusicProperties()?;
            music.SetTitle(&HSTRING::from(&track.title))?;
            music.SetArtist(&HSTRING::from(track.artists.join(", ")))?;
            music.SetAlbumTitle(&HSTRING::from(&track.album))?;
            music.SetAlbumArtist(&HSTRING::from(&track.album_artist))?;
            music.SetTrackNumber(track.number)?;
            if let Some(cover) = &track.cover {
                // The rest is worth telling without it.
                match picture(cover) {
                    Ok(picture) => updater.SetThumbnail(&picture)?,
                    Err(e) => log::warn!("cannot show {}: {e}", cover.display()),
                }
            }
        }
        updater.Update()?;
        self.write_position(position, self.timeline.is_playing(), now)
    }

    fn show_state(&mut self, state: State) -> Result<()> {
        self.playback = state.playback;
        self.show_playback()?;
        self.controls.SetShuffleEnabled(state.shuffle)?;
        self.controls
            .SetAutoRepeatMode(auto_repeat_mode(state.repeat))?;
        self.show_position(state.position, state.playback == Playback::Playing)
    }

    fn show_playback(&self) -> Result<()> {
        self.controls.SetPlaybackStatus(match self.playback {
            _ if self.track.is_none() => MediaPlaybackStatus::Closed,
            Playback::Stopped => MediaPlaybackStatus::Stopped,
            Playback::Paused => MediaPlaybackStatus::Paused,
            Playback::Playing => MediaPlaybackStatus::Playing,
        })
    }

    fn show_position(&mut self, position: Duration, playing: bool) -> Result<()> {
        let now = Instant::now();
        if self.timeline.is_playing() != playing
            || self.timeline.is_jump(position, now)
            || self.timeline.played_on(now) >= TIMELINE_EVERY
        {
            self.write_position(position, playing, now)?;
        }
        Ok(())
    }

    fn write_position(&mut self, position: Duration, playing: bool, now: Instant) -> Result<()> {
        let duration = self.track.as_ref().map_or(Duration::ZERO, |t| t.duration);
        let position = position.min(duration);
        self.timeline = Timeline::new(position, playing, now);

        let timeline = SystemMediaTransportControlsTimelineProperties::new()?;
        timeline.SetStartTime(time_span(Duration::ZERO))?;
        timeline.SetMinSeekTime(time_span(Duration::ZERO))?;
        timeline.SetPosition(time_span(position))?;
        timeline.SetMaxSeekTime(time_span(duration))?;
        timeline.SetEndTime(time_span(duration))?;
        self.controls.UpdateTimelineProperties(&timeline)
    }
}

/// Tells the app what is asked of it on the controls.
fn listen(controls: &SystemMediaTransportControls, listener: Listener) -> Result<()> {
    type Controls = SystemMediaTransportControls;

    let tell = listener.clone();
    controls.ButtonPressed(&TypedEventHandler::<
        Controls,
        SystemMediaTransportControlsButtonPressedEventArgs,
    >::new(move |_, args| {
        match args.ok()?.Button()? {
            SystemMediaTransportControlsButton::Play => tell(Event::Play),
            SystemMediaTransportControlsButton::Pause => tell(Event::Pause),
            SystemMediaTransportControlsButton::Next => tell(Event::Next),
            SystemMediaTransportControlsButton::Previous => tell(Event::Previous),
            _ => {}
        }
        Ok(())
    }))?;

    let tell = listener.clone();
    controls.PlaybackPositionChangeRequested(&TypedEventHandler::<
        Controls,
        PlaybackPositionChangeRequestedEventArgs,
    >::new(move |_, args| {
        let position = args.ok()?.RequestedPlaybackPosition()?;
        tell(Event::Seek(duration(position)));
        Ok(())
    }))?;

    let tell = listener.clone();
    controls.ShuffleEnabledChangeRequested(&TypedEventHandler::<
        Controls,
        ShuffleEnabledChangeRequestedEventArgs,
    >::new(move |_, args| {
        tell(Event::SetShuffle(args.ok()?.RequestedShuffleEnabled()?));
        Ok(())
    }))?;

    controls.AutoRepeatModeChangeRequested(&TypedEventHandler::<
        Controls,
        AutoRepeatModeChangeRequestedEventArgs,
    >::new(move |_, args| {
        let mode = args.ok()?.RequestedAutoRepeatMode()?;
        listener(Event::SetRepeat(repeat(mode)));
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
