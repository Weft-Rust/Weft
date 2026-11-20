//! A surface as a passage: its rectangle with the link to the other side, read the same way by
//! everything that goes through it.
use crate::content::Content;
use glam::{DQuat, DVec3};
use weft_abi::{SurfaceLink, SurfaceView};

/// A surface with its link, in world coordinates on both sides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Opening {
    pub view: SurfaceView,
    /// Where the center of the rectangle is on the other side, and how directions turn there.
    pub target: DVec3,
    pub rotation: DQuat,
    pub dimension: u32,
}

/// The link a holder's component bytes hold, when it lets all of `through` (`weft_abi::through`)
/// pass. Every reader of a link asks through this, each for what it carries across.
pub(crate) fn linked(bytes: &[u8], through: u32) -> Option<SurfaceLink> {
    SurfaceLink::from_bytes(bytes).filter(|link| link.lets(through))
}

impl Opening {
    /// The opening of a holder's rectangle and the bytes of its link, for a reader of `through`.
    pub fn new(c: &Content, view: SurfaceView, link: &[u8], through: u32) -> Option<Self> {
        let link = linked(link, through).filter(|link| link.target.frame == 0)?;
        let dimension = c.dim_by_key(link.target.dimension)?;
        Some(Self { view, target: link.target.position.into(), rotation: DQuat::from_array(link.rotation).normalize(), dimension })
    }
}

#[cfg(test)]
#[path = "../tests/support/opening.rs"]
mod tests;
