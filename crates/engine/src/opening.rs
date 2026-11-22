//! A surface as a passage: its rectangle with the link to the other side, read the same way by
//! everything that goes through it.
use crate::{content::Content, world::placement::Part};
use glam::{DQuat, DVec3, IVec3};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub via: u64,
    pub dim: u32,
    pub pos: IVec3,
    pub part: Part,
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

    pub fn map_ray(self, eye: DVec3, look: DVec3, reach: f64) -> Option<(f64, DVec3, DVec3)> {
        let right = DVec3::from_array(self.view.half_right);
        let up = DVec3::from_array(self.view.half_up);
        let normal = right.cross(up);
        let center = DVec3::from_array(self.view.center);
        let t = normal.dot(center - eye) / normal.dot(look);
        if !(0.0..reach).contains(&t) {
            return None;
        }
        let offset = (eye - center) + look * t;
        let area = normal.length_squared();
        if offset.cross(up).dot(normal).abs() >= area || right.cross(offset).dot(normal).abs() >= area {
            return None;
        }
        Some((t, self.target + self.rotation * offset, self.rotation * look))
    }

    /// Where a point before the opening shows on the other side of it.
    pub fn image_point(self, source: DVec3) -> DVec3 {
        self.target + self.rotation * (source - DVec3::from_array(self.view.center))
    }

    pub fn source_point(self, dest: DVec3) -> DVec3 {
        DVec3::from_array(self.view.center) + self.rotation.conjugate() * (dest - self.target)
    }
}

#[cfg(test)]
#[path = "../tests/support/opening.rs"]
mod tests;
