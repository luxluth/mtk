//! For the systems without a backend yet.

use std::{
    convert::Infallible,
    sync::{Arc, mpsc},
};

use super::{Command, Listener};
use crate::App;

pub type Sender = mpsc::Sender<Command>;
pub type Receiver = mpsc::Receiver<Command>;

pub fn channel() -> (Sender, Receiver) {
    mpsc::channel()
}

pub fn run(_: App, _: Receiver, _: Arc<Listener>) -> Result<(), Infallible> {
    log::info!("there are no media controls on this system yet");
    Ok(())
}
