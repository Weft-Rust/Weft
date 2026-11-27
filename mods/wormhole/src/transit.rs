//! Which frames are linked, and when the way between them is open, is this mod's own. What goes
//! through an open way and how (the view, the reach, the light, the transfer of what crosses
//! and its prediction) is `weft_sdk::Passages`, from the one description `Frame::passage` gives.
use weft_sdk::*;

use crate::geometry::{Endpoint, Frame};

/// The mark of a controller with an open way, and each player's count of crossings.
pub(crate) static WAYS: Passages = Passages::named("wormhole:passage", "wormhole:trip");

pub(crate) fn register(r: &mut Registry) {
    r.passages(&WAYS);
}

/// The way from the controller `id` of `frame` to `exit` is open: as it is, or anew.
pub(crate) fn open(w: &World, id: u64, frame: Frame, exit: Endpoint) {
    WAYS.set(w, Holder::block_id(id), &frame.passage(exit));
}

/// No way leads on from the controller `id`.
pub(crate) fn shut(w: &World, id: u64) {
    WAYS.close(w, Holder::block_id(id));
}
