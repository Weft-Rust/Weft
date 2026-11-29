//! Upright frames with a controller in the middle of their bottom edge.
use weft_sdk::{Passage, Place, SurfaceView, through};

/// How far from a frame its passage stands open, in blocks from a player's eye to the middle
/// of the opening: as far as a world lets a scene open (its rule `core:scene_reach` and its
/// simulation distance, at most this).
pub const REACH: f64 = 512.0;
/// How far a frame shows the land beyond it without what stands there, where it has no scene:
/// likewise as far as a world lets a surface (`core:scene_horizon`). Past the reach where that
/// is farther, and within it for a frame beyond the scenes a player is sent at once. Farther,
/// the frame is closed with fog.
pub const HORIZON: f64 = 512.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub foot: [i32; 3],
    /// South, east, north, west, in quarter turns.
    pub face: u32,
}

/// Where a controller is: its cell in the grid it is part of, the world's own (`body` 0) or
/// that of a moving structure (its entity), in a dimension. A dimension key is stable when mods
/// are added or reordered; a structure keeps its entity while it is one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Address {
    pub world: u64,
    pub body: u64,
    pub foot: [i32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Endpoint {
    pub world: u64,
    pub body: u64,
    pub frame: Frame,
}

impl Endpoint {
    pub fn address(self) -> Address {
        Address { world: self.world, body: self.body, foot: self.frame.foot }
    }
}

pub fn turn([x, y, z]: [f64; 3], turns: u32) -> [f64; 3] {
    match turns & 3 {
        0 => [x, y, z],
        1 => [z, y, -x],
        2 => [-x, y, -z],
        _ => [-z, y, x],
    }
}

impl Frame {
    pub fn center(self) -> [f64; 3] {
        let [x, y, z] = self.foot.map(f64::from);
        [x + 0.5, y + 2.5, z + 0.5]
    }

    pub fn cell(self, across: i32, up: i32) -> [i32; 3] {
        let [x, y, z] = self.foot;
        if self.face.is_multiple_of(2) {
            [x.saturating_add(across), y.saturating_add(up), z]
        } else {
            [x, y.saturating_add(up), z.saturating_add(across)]
        }
    }

    pub fn complete(self, mut matches: impl FnMut([i32; 3], bool) -> bool) -> bool {
        (0..=4).all(|up| {
            (-2i32..=2).all(|across| (across == 0 && up == 0) || matches(self.cell(across, up), across.abs() == 2 || up == 0 || up == 4))
        })
    }

    /// The opening inside the rim: three blocks square, its front the way the controller faces.
    pub fn opening(self) -> SurfaceView {
        SurfaceView { center: self.center(), half_right: turn([1.5, 0.0, 0.0], self.face), half_up: [0.0, 1.5, 0.0] }
    }

    /// The way from this frame to `exit`: what goes in at the front of one comes out at the
    /// front of the other, and so for the backs. The same turn and translation sends the eye,
    /// the feet and the momentum through, and everything is let through. Each frame is said in
    /// the grid it is built in, so the way is the same wherever a structure carries either.
    pub fn passage(self, exit: Endpoint) -> Passage {
        Passage {
            opening: self.opening(),
            target: Place { position: exit.frame.center(), frame: exit.body, dimension: exit.world },
            rotation: Passage::quarter_turns(exit.frame.face.wrapping_sub(self.face).wrapping_add(2)),
            through: through::ALL,
            reach: REACH,
            horizon: HORIZON,
        }
    }
}
