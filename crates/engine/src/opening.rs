//! A surface as a passage: its rectangle with the link to the other side, read the same way by
//! everything that goes through it.
//!
//! A holder says both in the grid it is in: the world's, or that of the structure a block is part
//! of (its frame). So does the link of its target (`weft_abi::Place`). What works in the world
//! (rays, cameras, the models drawn) turns them into world coordinates here, with the pose of
//! each frame at the moment it reads; what works by cells (light) keeps the grids.
use crate::{content::Content, physics::Transform, world::placement::Part};
use glam::{DQuat, DVec3, IVec3};
use weft_abi::{SurfaceLink, SurfaceOutput, SurfaceView, ViewPose};

/// A rectangle given in the grid of its holder, where that grid stands in the world.
pub(crate) fn placed(view: SurfaceView, place: Transform) -> SurfaceView {
    SurfaceView {
        center: place.to_world(view.center.into()).to_array(),
        half_right: place.vector_to_world(view.half_right.into()).to_array(),
        half_up: place.vector_to_world(view.half_up.into()).to_array(),
    }
}

/// A camera of the world as the grid standing at `place` has it: what a mod is asked with about
/// a surface of that grid.
pub(crate) fn pose_in(pose: ViewPose, place: Transform) -> ViewPose {
    ViewPose {
        eye: place.to_local(pose.eye.into()).to_array(),
        forward: place.vector_to_local(pose.forward.into()).to_array(),
        up: place.vector_to_local(pose.up.into()).to_array(),
        fov_y: pose.fov_y,
    }
}

/// What a mod shows in the grid of `output.frame`, standing at `place`, as the world has it.
pub(crate) fn output_from(output: SurfaceOutput, place: Transform) -> SurfaceOutput {
    let [x, y, z, d] = output.clip_plane;
    let normal = place.vector_to_world(DVec3::new(x, y, z));
    SurfaceOutput {
        pose: ViewPose {
            eye: place.to_world(output.pose.eye.into()).to_array(),
            forward: place.vector_to_world(output.pose.forward.into()).to_array(),
            up: place.vector_to_world(output.pose.up.into()).to_array(),
            fov_y: output.pose.fov_y,
        },
        clip_plane: [normal.x, normal.y, normal.z, d - normal.dot(place.origin())],
        frame: 0,
        ..output
    }
}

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
    /// `view` is in the holder's grid, which stands at `here`; `far` gives where the grid of the
    /// target stands, by its dimension and frame, or `None` when that is not known here.
    pub fn new(
        c: &Content,
        view: SurfaceView,
        link: &[u8],
        through: u32,
        here: Transform,
        far: impl FnOnce(u32, u64) -> Option<Transform>,
    ) -> Option<Self> {
        let link = linked(link, through)?;
        let dimension = c.dim_by_key(link.target.dimension)?;
        let there = far(dimension, link.target.frame)?;
        Some(Self::between(view, &link, dimension, here, there))
    }

    /// A link said from the grid standing at `here` to the grid standing at `there`, in the world.
    fn between(view: SurfaceView, link: &SurfaceLink, dimension: u32, here: Transform, there: Transform) -> Self {
        let turn = DQuat::from_array(link.rotation).normalize();
        Self {
            view: placed(view, here),
            target: there.to_world(link.target.position.into()),
            rotation: if here.rotation() == DQuat::IDENTITY && there.rotation() == DQuat::IDENTITY {
                turn
            } else {
                (there.rotation() * turn * here.rotation().conjugate()).normalize()
            },
            dimension,
        }
    }

    pub fn map_ray(self, eye: DVec3, look: DVec3, reach: f64) -> Option<(f64, DVec3, DVec3)> {
        let (t, offset) = ray_through(&self.view, eye, look, reach)?;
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

/// Where a ray meets a rectangle within `reach`: how far along, and from the rectangle's center.
pub(crate) fn ray_through(view: &SurfaceView, eye: DVec3, look: DVec3, reach: f64) -> Option<(f64, DVec3)> {
    let right = DVec3::from_array(view.half_right);
    let up = DVec3::from_array(view.half_up);
    let normal = right.cross(up);
    let center = DVec3::from_array(view.center);
    let t = normal.dot(center - eye) / normal.dot(look);
    if !(0.0..reach).contains(&t) {
        return None;
    }
    let offset = (eye - center) + look * t;
    let area = normal.length_squared();
    if offset.cross(up).dot(normal).abs() >= area || right.cross(offset).dot(normal).abs() >= area {
        return None;
    }
    Some((t, offset))
}

#[cfg(test)]
#[path = "../tests/support/opening.rs"]
mod tests;
