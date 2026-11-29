//! Which frames are linked, and when the way between them is open, is this mod's own. What goes
//! through an open way and how (the view, the reach, the light, the transfer of what crosses
//! and its prediction) is `weft_sdk::Passages`, from the one description `Frame::passage` gives.
use weft_sdk::*;

use crate::geometry::{Endpoint, Frame};

/// The mark of a controller with an open way, and each player's count of crossings.
pub(crate) static WAYS: Passages = Passages::named("wormhole:passage", "wormhole:trip");

/// How an opening looks while the place beyond is not shown: too far to open, not here yet, or
/// one view more than the frame draws. Clouds of light and deep blue rolling some way behind
/// the opening, pale square motes adrift among and far behind them, and ripples over it all as
/// on water; it parts along bright lines when the way clears. Colors are linear.
pub(crate) const VEIL: SurfaceVeil = SurfaceVeil {
    low: [0.01, 0.05, 0.22],
    high: [0.25, 0.55, 0.95],
    edge: [0.85, 0.95, 1.0],
    edge_width: 0.02,
    soft: 0.08,
    scale: 0.8,
    speed: 4.0,
    seconds: 0.9,
    dust: [0.75, 0.9, 1.0],
    dust_size: 0.07,
    dust_share: 0.28,
    dust_depth: 14.0,
    churn: 1.0,
    mist_depth: 2.0,
    ripple: 0.05,
    ripple_length: 0.6,
    ripple_speed: 0.6,
};

pub(crate) fn register(r: &mut Registry) {
    r.passages(&WAYS);
}

/// The way from the controller `id` of `frame` to `exit` is open: as it is, or anew.
pub(crate) fn open(w: &World, id: u64, frame: Frame, exit: Endpoint) {
    let holder = Holder::block_id(id);
    WAYS.set(w, holder, &frame.passage(exit));
    if w.component(holder, &SURFACE_VEIL) != Some(VEIL) {
        w.set_component(holder, &SURFACE_VEIL, VEIL);
    }
}

/// No way leads on from the controller `id`.
pub(crate) fn shut(w: &World, id: u64) {
    WAYS.close(w, Holder::block_id(id));
}
