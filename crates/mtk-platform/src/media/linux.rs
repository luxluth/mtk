//! MPRIS: the session is an object on the session bus, which the panels and
//! the media keys of the desktop find by its name.

use std::{
    collections::HashMap,
    fmt::Write,
    path::Path,
    time::{Duration, Instant},
};

use tokio::sync::mpsc;
use zbus::{ObjectPath, OwnedVariant, Variant, interface, object_server::SignalEmitter};

use super::{Command, Event, Listener, Playback, Repeat, State, Track, timeline::Timeline};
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
    listener: Listener,
) -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(serve(app, commands, listener))?;
    Ok(())
}

async fn serve(app: App, mut commands: Receiver, listener: Listener) -> zbus::Result<()> {
    let conn = zbus::conn::Builder::session()
        .name(format!("org.mpris.MediaPlayer2.{}", app.desktop_entry))
        .serve_at(PATH, Root { app })
        .serve_at(PATH, Player::new(listener))
        .build()
        .await?;
    let player = conn.object_server().interface::<_, Player>(PATH).await?;

    while let Some(command) = commands.recv().await {
        let mut iface = player.get_mut().await;
        let emitter = player.signal_emitter();
        let told = match command {
            Command::Track(track) => iface.show_track(track.map(|track| *track), emitter).await,
            Command::State(state) => iface.show_state(state, emitter).await,
            Command::Position(position) => {
                let playing = iface.timeline.is_playing();
                iface.show_position(position, playing, emitter).await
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
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}
    fn quit(&self) {}

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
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
    listener: Listener,
    track: Option<Track>,
    metadata: HashMap<String, OwnedVariant>,
    playback: Playback,
    shuffle: bool,
    repeat: Repeat,
    volume: f64,
    timeline: Timeline,
}

impl Player {
    fn new(listener: Listener) -> Self {
        Self {
            listener,
            track: None,
            metadata: metadata(None),
            playback: Playback::Stopped,
            shuffle: false,
            repeat: Repeat::Off,
            volume: 1.0,
            timeline: Timeline::new(Duration::ZERO, false, Instant::now()),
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
            let playing = self.timeline.is_playing();
            self.timeline = Timeline::new(Duration::ZERO, playing, Instant::now());
        }
        self.metadata = metadata(track.as_ref());
        self.track = track;
        self.metadata_changed(emitter).await
    }

    async fn show_state(&mut self, state: State, emitter: &SignalEmitter<'_>) -> zbus::Result<()> {
        if self.playback != state.playback {
            self.playback = state.playback;
            self.playback_status_changed(emitter).await?;
        }
        let volume = f64::from(state.volume);
        if self.volume != volume {
            self.volume = volume;
            self.volume_changed(emitter).await?;
        }
        if self.shuffle != state.shuffle {
            self.shuffle = state.shuffle;
            self.shuffle_changed(emitter).await?;
        }
        if self.repeat != state.repeat {
            self.repeat = state.repeat;
            self.loop_status_changed(emitter).await?;
        }
        let playing = state.playback == Playback::Playing;
        self.show_position(state.position, playing, emitter).await
    }

    /// The position is read when it is needed: only a jump is signalled.
    async fn show_position(
        &mut self,
        position: Duration,
        playing: bool,
        emitter: &SignalEmitter<'_>,
    ) -> zbus::Result<()> {
        let now = Instant::now();
        let jump = self.timeline.is_jump(position, now);
        self.timeline = Timeline::new(position, playing, now);
        if jump {
            Self::seeked(emitter, position.as_micros() as i64).await?;
        }
        Ok(())
    }

    fn tell(&self, event: Event) {
        (self.listener)(event);
    }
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
    fn set_volume(&mut self, volume: f64) {
        self.volume = volume.clamp(0.0, 1.0);
        self.tell(Event::SetVolume(self.volume as f32));
    }

    #[zbus(property)]
    fn set_shuffle(&mut self, shuffle: bool) {
        self.shuffle = shuffle;
        self.tell(Event::SetShuffle(shuffle));
    }

    #[zbus(property)]
    fn set_loop_status(&mut self, status: &str) {
        self.repeat = match status {
            "None" => Repeat::Off,
            "Track" => Repeat::Track,
            "Playlist" => Repeat::Queue,
            _ => return,
        };
        self.tell(Event::SetRepeat(self.repeat));
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> &str {
        match self.playback {
            Playback::Stopped => "Stopped",
            Playback::Paused => "Paused",
            Playback::Playing => "Playing",
        }
    }

    #[zbus(property)]
    fn loop_status(&self) -> &str {
        match self.repeat {
            Repeat::Off => "None",
            Repeat::Track => "Track",
            Repeat::Queue => "Playlist",
        }
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.shuffle
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.volume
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
        1.0
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn can_control(&self) -> bool {
        true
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
