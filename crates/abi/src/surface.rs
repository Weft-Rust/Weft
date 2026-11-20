/// A finite planar display. Axes extend from its center to the right and top edges.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceView {
    pub center: [f64; 3],
    pub half_right: [f64; 3],
    pub half_up: [f64; 3],
}

impl crate::Schema for SurfaceView {
    const SCHEMA: &'static str = "{center:[f64;3],half_right:[f64;3],half_up:[f64;3]}";
}

fn reachable(v: [f64; 3]) -> bool {
    v.iter().all(|x| x.abs() < i32::MAX as f64 - 1024.0)
}

fn independent([a, b, c]: [f64; 3], [x, y, z]: [f64; 3]) -> bool {
    let cross = [b * z - c * y, c * x - a * z, a * y - b * x];
    let area = cross.into_iter().map(|v| v * v).sum::<f64>();
    area.is_finite() && area > 1e-16
}

impl SurfaceView {
    pub const COMPONENT: &'static str = "core:render_geometry";

    /// Zeroed or malformed components disable the surface.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != size_of::<Self>() {
            return None;
        }
        let view = crate::data::from_bytes::<Self>(bytes)?;
        (reachable(view.center) && reachable(view.half_right) && reachable(view.half_up) && independent(view.half_right, view.half_up))
            .then_some(view)
    }
}

/// A bounded scene subscription requested near the owning entity, independent of rendering.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneInterest {
    pub target: [f64; 3],
    /// Stable dimension name hash (SDK `dimension_key`).
    pub dimension: u64,
    /// How far the scene opens, in blocks from a player's eye to the middle of the holder's
    /// surface (`SurfaceView::center`), or to the holder if it has none. Within it the client
    /// shows the scene through the surface; farther the surface stands closed with fog. The
    /// server sends the scene from a little farther, for it to be there by then, and no world
    /// lets it open farther than its rule `core:scene_reach`. `REACH` unless set.
    pub reach: f64,
}

impl Default for SceneInterest {
    /// No subscription: no dimension. `reach` is `REACH`, for `..Default::default()`.
    fn default() -> Self {
        Self { target: [0.; 3], dimension: 0, reach: Self::REACH }
    }
}

impl crate::Schema for SceneInterest {
    const SCHEMA: &'static str = "{target:[f64;3],dimension:u64,reach:f64}";
}

impl SceneInterest {
    pub const COMPONENT: &'static str = "core:scene_interest";
    /// The `reach` of an interest that does not say: 48 blocks.
    pub const REACH: f64 = 48.0;

    /// Zeroed or malformed components subscribe to nothing.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != size_of::<Self>() {
            return None;
        }
        let interest = crate::data::from_bytes::<Self>(bytes)?;
        (interest.dimension != 0 && reachable(interest.target) && interest.reach.is_finite() && interest.reach > 0.).then_some(interest)
    }
}

/// Camera position, orientation and vertical field of view in degrees.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewPose {
    pub eye: [f64; 3],
    pub forward: [f64; 3],
    pub up: [f64; 3],
    pub fov_y: f32,
}

impl Default for ViewPose {
    fn default() -> Self {
        Self { eye: [0.; 3], forward: [0., 0., -1.], up: [0., 1., 0.], fov_y: 70. }
    }
}

impl ViewPose {
    pub fn valid(&self) -> bool {
        reachable(self.eye)
            && reachable(self.forward)
            && reachable(self.up)
            && independent(self.forward, self.up)
            && self.fov_y > 0.
            && self.fov_y < 180.
    }
}

/// A mod's rendering decision for one display in one frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceOutput {
    pub pose: ViewPose,
    pub dimension: u64,
    /// World-space plane keeping dot(normal, point) + d >= 0. Zero disables clipping.
    pub clip_plane: [f64; 4],
    pub mapping: u32,
    pub mirror_x: u32,
}

impl SurfaceOutput {
    /// Fit the rendered image to the display.
    pub const UV: u32 = 0;
    /// Sample by main-camera screen coordinates.
    pub const PROJECTIVE: u32 = 1;

    pub fn valid(&self) -> bool {
        self.dimension != 0
            && self.pose.valid()
            && self.mapping <= Self::PROJECTIVE
            && self.clip_plane.iter().all(|v| v.is_finite())
            && (self.clip_plane == [0.; 4] || self.clip_plane[..3].iter().any(|v| *v != 0.))
    }
}

#[repr(C)]
pub struct SurfaceCameraArgs {
    pub client: *mut crate::ClientCtx,
    pub holder: u64,
    pub surface: SurfaceView,
    pub viewer: ViewPose,
    pub output: SurfaceOutput,
    pub has_output: u32,
}
