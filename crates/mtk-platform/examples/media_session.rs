//! Shows a track that plays nothing on the system's media controls, and does
//! what they ask.

use std::{
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};

use mtk_platform::{
    App,
    media::{self, Controls, Event, Playback, State, Track},
};

const APP: App = App {
    name: "MTK media session",
    desktop_entry: "mtk-media-session",
    windows_id: "luxluth.MtkMediaSession",
};

const TICK: Duration = Duration::from_millis(500);

fn main() {
    APP.register();
    let (session, events) = media::session(APP);
    let (sender, receiver) = mpsc::channel();
    events.listen(move |event| {
        let _ = sender.send(event);
    });

    let mut number = 1;
    let mut state = State {
        controls: Controls::all() - Controls::RAISE - Controls::PREVIOUS,
        min_rate: 0.5,
        max_rate: 2.0,
        playback: Playback::Playing,
        ..Default::default()
    };
    session.set_track(Some(track(number)));
    session.set_state(state);

    let mut last = Instant::now();
    loop {
        let event = match receiver.recv_timeout(TICK) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                eprintln!("no media session: see the log of `mtk_platform`");
                return;
            }
        };
        if state.playback == Playback::Playing {
            state.position += last.elapsed().mul_f64(state.rate);
        }
        last = Instant::now();

        let Some(event) = event else {
            session.set_position(state.position);
            continue;
        };
        println!("{event:?}");
        match event {
            Event::Play => state.playback = Playback::Playing,
            Event::Pause => state.playback = Playback::Paused,
            Event::PlayPause => {
                state.playback = match state.playback {
                    Playback::Playing => Playback::Paused,
                    _ => Playback::Playing,
                }
            }
            Event::Next | Event::Previous => {
                number = match event {
                    Event::Next => number + 1,
                    _ => (number - 1).max(1),
                };
                // There is nothing before the first one.
                state.controls.set(Controls::PREVIOUS, number > 1);
                state.position = Duration::ZERO;
                session.set_track(Some(track(number)));
            }
            Event::Stop => {
                state.playback = Playback::Stopped;
                state.position = Duration::ZERO;
            }
            Event::Seek(position) => state.position = position,
            Event::SetShuffle(shuffle) => state.shuffle = shuffle,
            Event::SetRepeat(repeat) => state.repeat = repeat,
            Event::SetVolume(volume) => state.volume = volume,
            Event::SetRate(rate) => state.rate = rate,
            Event::Raise => {}
            Event::Quit => return,
        }
        session.set_state(state);
    }
}

fn track(number: u32) -> Track {
    Track {
        id: number.to_string(),
        title: format!("Song {number}"),
        artists: vec!["First artist".into(), "Second artist".into()],
        album: "Album".into(),
        number,
        duration: Duration::from_secs(180),
        ..Default::default()
    }
}
