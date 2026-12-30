//! MPRIS: the session is an object on the session bus, which the panels and
//! the media keys of the desktop find by its name.

use std::{
    collections::HashMap,
    fmt::Write,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::mpsc;
use zbus::{
    ObjectPath, OwnedVariant, Variant, fdo, interface, names::InterfaceName,
    object_server::SignalEmitter,
};

use super::{
    Command, Controls, Event, Listener, Playback, Repeat, State, Track, timeline::Timeline,
};
use crate::App;

const PATH: &str = "/org/mpris/MediaPlayer2";

pub type Sender = mpsc::UnboundedSender<Command>;
pub type Receiver = mpsc::UnboundedReceiver<Command>;

pub fn channel() -> (Sender, Receiver) {
    mpsc::unbounded_channel()
}

pub fn run(
    app: App,
    commands: Receiver,
    listener: Arc<Listener>,
) -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(serve(app, commands, listener))?;
    Ok(())
}

async fn serve(app: App, mut commands: Receiver, listener: Arc<Listener>) -> zbus::Result<()> {
    let conn = zbus::conn::Builder::session()
        .name(format!("org.mpris.MediaPlayer2.{}", app.desktop_entry))
        .serve_at(
            PATH,
            Root {
                app,
                listener: listener.clone(),
            },
        )
        .serve_at(PATH, Player::new(listener.clone()))
        .build()
        .await?;
    let root = conn.object_server().interface::<_, Root>(PATH).await?;
    let player = conn.object_server().interface::<_, Player>(PATH).await?;

    while let Some(command) = commands.recv().await {
        let mut iface = player.get_mut().await;
        let emitter = player.signal_emitter();
        let told = match command {
            Command::Track(track) => iface.show_track(track.map(|track| *track), emitter).await,
            Command::State(state) => {
                let old = std::mem::replace(&mut *listener.state(), state);
                let changed = old.controls ^ state.controls;
                if changed.contains(Controls::RAISE) {
                    let _ = root.get().await.can_raise_changed(emitter).await;
                }
                if changed.contains(Controls::QUIT) {
                    let _ = root.get().await.can_quit_changed(emitter).await;
                }
                iface.show_state(state, emitter).await
            }
            Command::Position(position) => {
                let speed = iface.timeline.speed();
                iface.show_position(position, speed, emitter).await
            }
        };
        if let Err(e) = told {
            log::warn!("cannot update the media controls: {e}");
        }
    }
    Ok(())
}

struct Root {
    app: App,
    listener: Arc<Listener>,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {
        self.listener.tell(Event::Raise);
    }

    fn quit(&self) {
        self.listener.tell(Event::Quit);
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        self.listener.state().allows(Event::Quit)
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        self.listener.state().allows(Event::Raise)
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> &str {
        self.app.name
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        self.app.desktop_entry
    }

    // Nothing can be opened through the session.
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec![]
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}

struct Player {
    listener: Arc<Listener>,
    track: Option<Track>,
    metadata: HashMap<String, OwnedVariant>,
    state: State,
    timeline: Timeline,
}

impl Player {
    fn new(listener: Arc<Listener>) -> Self {
        Self {
            listener,
            track: None,
            metadata: metadata(None),
            state: State::default(),
            timeline: Timeline::new(Duration::ZERO, 0.0, Instant::now()),
        }
    }

    async fn show_track(
        &mut self,
        track: Option<Track>,
        emitter: &SignalEmitter<'_>,
    ) -> zbus::Result<()> {
        if self.track == track {
            return Ok(());
        }
        let id = |track: &Option<Track>| track.as_ref().map(|track| track.id.clone());
        if id(&self.track) != id(&track) {
            let speed = self.timeline.speed();
            self.timeline = Timeline::new(Duration::ZERO, speed, Instant::now());
        }
        self.metadata = metadata(track.as_ref());
        self.track = track;
        self.metadata_changed(emitter).await
    }

    async fn show_state(&mut self, state: State, emitter: &SignalEmitter<'_>) -> zbus::Result<()> {
        let old = std::mem::replace(&mut self.state, state);
        let toggled = old.controls ^ state.controls;

        if old.playback != state.playback {
            self.playback_status_changed(emitter).await?;
        }
        if old.rate != state.rate {
            self.rate_changed(emitter).await?;
        }
        if old.min_rate != state.min_rate {
            self.minimum_rate_changed(emitter).await?;
        }
        if old.max_rate != state.max_rate {
            self.maximum_rate_changed(emitter).await?;
        }

        if can_control(&old) != can_control(&state) {
            self.can_control_changed(emitter).await?;
        }
        if toggled.contains(Controls::PLAY) {
            self.can_play_changed(emitter).await?;
        }
        if toggled.contains(Controls::PAUSE) {
            self.can_pause_changed(emitter).await?;
        }
        if toggled.contains(Controls::NEXT) {
            self.can_go_next_changed(emitter).await?;
        }
        if toggled.contains(Controls::PREVIOUS) {
            self.can_go_previous_changed(emitter).await?;
        }
        if toggled.contains(Controls::SEEK) {
            self.can_seek_changed(emitter).await?;
        }

        // These are there only with their control.
        if !state.controls.contains(Controls::SHUFFLE) {
            if toggled.contains(Controls::SHUFFLE) {
                withdraw("Shuffle", emitter).await?;
            }
        } else if toggled.contains(Controls::SHUFFLE) || old.shuffle != state.shuffle {
            self.shuffle_changed(emitter).await?;
        }
        if !state.controls.contains(Controls::REPEAT) {
            if toggled.contains(Controls::REPEAT) {
                withdraw("LoopStatus", emitter).await?;
            }
        } else if toggled.contains(Controls::REPEAT) || old.repeat != state.repeat {
            self.loop_status_changed(emitter).await?;
        }
        if !state.controls.contains(Controls::VOLUME) {
            if toggled.contains(Controls::VOLUME) {
                withdraw("Volume", emitter).await?;
            }
        } else if toggled.contains(Controls::VOLUME) || old.volume != state.volume {
            self.volume_changed(emitter).await?;
        }

        self.show_position(state.position, state.speed(), emitter)
            .await
    }

    /// The position is read when it is needed: only a jump is signalled.
    async fn show_position(
        &mut self,
        position: Duration,
        speed: f64,
        emitter: &SignalEmitter<'_>,
    ) -> zbus::Result<()> {
        let now = Instant::now();
        let jump = self.timeline.is_jump(position, now);
        self.timeline = Timeline::new(position, speed, now);
        if jump {
            Self::seeked(emitter, position.as_micros() as i64).await?;
        }
        Ok(())
    }

    fn tell(&self, event: Event) {
        self.listener.tell(event);
    }

    /// Fails without `control`, which leaves the property out.
    fn with(&self, control: Controls) -> fdo::Result<&State> {
        if self.state.controls.contains(control) {
            Ok(&self.state)
        } else {
            Err(fdo::Error::NotSupported(
                "the app does not offer it".to_string(),
            ))
        }
    }
}

fn can_control(state: &State) -> bool {
    !state.controls.is_empty() || state.has_rates()
}

/// Tells that a property of the player is there no more.
async fn withdraw(property: &str, emitter: &SignalEmitter<'_>) -> zbus::Result<()> {
    fdo::Properties::properties_changed(
        emitter,
        InterfaceName::from_static_str_unchecked("org.mpris.MediaPlayer2.Player"),
        HashMap::new(),
        vec![property].into(),
    )
    .await
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn play(&self) {
        self.tell(Event::Play);
    }

    fn pause(&self) {
        self.tell(Event::Pause);
    }

    fn play_pause(&self) {
        self.tell(Event::PlayPause);
    }

    fn stop(&self) {
        self.tell(Event::Stop);
    }

    fn next(&self) {
        self.tell(Event::Next);
    }

    fn previous(&self) {
        self.tell(Event::Previous);
    }

    fn seek(&self, offset: i64) {
        let position = self.position().saturating_add(offset).max(0) as u64;
        self.tell(Event::Seek(Duration::from_micros(position)));
    }

    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        // As the specification has it, it may come late, for a track that is
        // no longer the current one.
        if track_id.as_str() != track_path(self.track.as_ref()) {
            return;
        }
        if let Ok(position) = u64::try_from(position) {
            self.tell(Event::Seek(Duration::from_micros(position)));
        }
    }

    #[zbus(property)]
    fn set_volume(&mut self, volume: f64) -> fdo::Result<()> {
        self.with(Controls::VOLUME)?;
        self.state.volume = volume.clamp(0.0, 1.0) as f32;
        self.tell(Event::SetVolume(self.state.volume));
        Ok(())
    }

    #[zbus(property)]
    fn set_shuffle(&mut self, shuffle: bool) -> fdo::Result<()> {
        self.with(Controls::SHUFFLE)?;
        self.state.shuffle = shuffle;
        self.tell(Event::SetShuffle(shuffle));
        Ok(())
    }

    #[zbus(property)]
    fn set_loop_status(&mut self, status: &str) -> fdo::Result<()> {
        self.with(Controls::REPEAT)?;
        self.state.repeat = match status {
            "None" => Repeat::Off,
            "Track" => Repeat::Track,
            "Playlist" => Repeat::Queue,
            _ => return Err(fdo::Error::InvalidArgs(format!("no such loop: {status}"))),
        };
        self.tell(Event::SetRepeat(self.state.repeat));
        Ok(())
    }

    // The app may play at another rate than asked: it changes once it says so.
    #[zbus(property)]
    fn set_rate(&mut self, rate: f64) -> fdo::Result<()> {
        // As the specification has it.
        if rate == 0.0 {
            self.tell(Event::Pause);
            return Ok(());
        }
        let event = Event::SetRate(rate);
        if !self.state.allows(event) {
            return Err(fdo::Error::InvalidArgs(format!("cannot play at {rate}")));
        }
        self.tell(event);
        Ok(())
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> &str {
        match self.state.playback {
            Playback::Stopped => "Stopped",
            Playback::Paused => "Paused",
            Playback::Playing => "Playing",
        }
    }

    #[zbus(property)]
    fn loop_status(&self) -> fdo::Result<&str> {
        Ok(match self.with(Controls::REPEAT)?.repeat {
            Repeat::Off => "None",
            Repeat::Track => "Track",
            Repeat::Queue => "Playlist",
        })
    }

    #[zbus(property)]
    fn shuffle(&self) -> fdo::Result<bool> {
        Ok(self.with(Controls::SHUFFLE)?.shuffle)
    }

    #[zbus(property)]
    fn volume(&self) -> fdo::Result<f64> {
        Ok(f64::from(self.with(Controls::VOLUME)?.volume))
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.timeline.position(Instant::now()).as_micros() as i64
    }

    #[zbus(property)]
    fn metadata(&self) -> &HashMap<String, OwnedVariant> {
        &self.metadata
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        self.state.rate
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        self.state.min_rate
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        self.state.max_rate
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.state.controls.contains(Controls::NEXT)
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.state.controls.contains(Controls::PREVIOUS)
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.state.controls.contains(Controls::PLAY)
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.state.controls.contains(Controls::PAUSE)
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.state.controls.contains(Controls::SEEK)
    }

    // The specification has it never change, but an app may have nothing to
    // offer until it has loaded something.
    #[zbus(property)]
    fn can_control(&self) -> bool {
        can_control(&self.state)
    }
}

/// The object path that stands for a track, of letters, digits and `_` alone.
fn track_path(track: Option<&Track>) -> String {
    let Some(track) = track else {
        return "/org/mpris/MediaPlayer2/TrackList/NoTrack".to_string();
    };
    let mut path = String::from("/mtk/track/id");
    for byte in track.id.bytes() {
        if byte.is_ascii_alphanumeric() {
            path.push(byte as char);
        } else {
            let _ = write!(path, "_{byte:02x}");
        }
    }
    path
}

fn file_url(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;

    // Desktop widgets take no other characters as they are.
    let mut url = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                url.push(byte as char);
            }
            _ => {
                let _ = write!(url, "%{byte:02X}");
            }
        }
    }
    url
}

fn metadata(track: Option<&Track>) -> HashMap<String, OwnedVariant> {
    let mut map = HashMap::new();
    let Some(track) = track else {
        return map;
    };
    let mut insert = |key: &str, value: Variant<'_>| {
        if let Ok(value) = OwnedVariant::try_from(value) {
            map.insert(key.to_string(), value);
        }
    };

    if let Ok(path) = ObjectPath::try_from(track_path(Some(track))) {
        insert("mpris:trackid", Variant::from(path));
    }
    if !track.duration.is_zero() {
        let length = track.duration.as_micros() as i64;
        insert("mpris:length", Variant::from(length));
    }
    if let Some(cover) = &track.cover {
        insert("mpris:artUrl", Variant::from(file_url(cover)));
    }
    if let Some(file) = &track.file {
        insert("xesam:url", Variant::from(file_url(file)));
    }
    for (key, text) in [
        ("xesam:title", &track.title),
        ("xesam:album", &track.album),
        ("xesam:contentCreated", &track.date),
    ] {
        if !text.is_empty() {
            insert(key, Variant::from(text.clone()));
        }
    }
    if !track.album_artist.is_empty() {
        let artists = vec![track.album_artist.clone()];
        insert("xesam:albumArtist", Variant::from(artists));
    }
    for (key, names) in [
        ("xesam:artist", &track.artists),
        ("xesam:genre", &track.genres),
    ] {
        if !names.is_empty() {
            insert(key, Variant::from(names.clone()));
        }
    }
    for (key, number) in [
        ("xesam:trackNumber", track.number),
        ("xesam:discNumber", track.disc),
    ] {
        if number > 0 {
            insert(key, Variant::from(number as i32));
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_path_is_one_whatever_the_id() {
        for id in ["", "0123abc", "a b/é", "_"] {
            let path = track_path(Some(&Track {
                id: id.to_string(),
                ..Default::default()
            }));
            assert!(ObjectPath::try_from(path.as_str()).is_ok(), "{path}");
        }
    }

    #[test]
    fn a_file_url_has_its_odd_characters_encoded() {
        let url = file_url(Path::new("/Music/A b/é#1.flac"));
        assert_eq!(url, "file:///Music/A%20b/%C3%A9%231.flac");
    }

    #[test]
    fn the_metadata_leaves_out_what_is_unknown() {
        assert!(metadata(None).is_empty());

        let mut track = Track {
            id: "1".to_string(),
            ..Default::default()
        };
        assert_eq!(metadata(Some(&track)).len(), 1);

        track.title = "Song".to_string();
        track.artists = vec!["A".to_string(), "B".to_string()];
        track.number = 3;
        let map = metadata(Some(&track));
        assert_eq!(map.len(), 4);
        for key in ["mpris:trackid", "xesam:title", "xesam:artist"] {
            assert!(map.contains_key(key), "{key}");
        }
    }
}
