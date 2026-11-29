/// A finite planar display. Axes extend from its center to the right and top edges. All three
/// are in the grid of the holder: the world's, or that of the structure a holding block is part
/// of, so that a surface on a structure moves and turns with it.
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

/// A point of one grid: the world's own (`frame` 0) or the one a structure carries (`frame`: the
/// structure's entity), in a dimension. A surface's rectangle is in the grid of its holder.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub position: [f64; 3],
    pub frame: u64,
    /// Stable dimension name hash (SDK `dimension_key`).
    pub dimension: u64,
}

/// What a `SurfaceLink` lets through.
pub mod through {
    /// Models crossing the surface are drawn on both sides of it, each cut at its plane.
    pub const BODIES: u32 = 1;
    /// Block use, mining and attacks reach through, within what is left of the player's reach.
    pub const INTERACTION: u32 = 1 << 1;
    /// Light crosses, and the cells the surface cuts keep the light of both rooms.
    pub const LIGHT: u32 = 1 << 2;
    /// The engine tells of what crosses the surface (`event::SURFACE_CROSSED`).
    pub const SENSOR: u32 = 1 << 3;
    pub const ALL: u32 = BODIES | INTERACTION | LIGHT | SENSOR;
}

/// Where a finite `SurfaceView` leads: the rigid mapping from the grid of its holder to the place
/// on the other side, and what goes through. A point `p` before the surface is at
/// `target.position + rotation * (p - center)` beyond it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceLink {
    /// The image of the surface's center.
    pub target: Place,
    /// Unit quaternion xyzw turning vectors of the holder's grid into vectors of the target's.
    pub rotation: [f64; 4],
    /// `through` bits.
    pub through: u32,
    /// Zero.
    pub reserved: u32,
}
impl crate::Schema for SurfaceLink {
    const SCHEMA: &'static str = "{target:[f64;3],frame:u64,dimension:u64,rotation:[f64;4],through:u32,reserved:u32}";
}
impl SurfaceLink {
    pub const COMPONENT: &'static str = "core:surface_link";

    /// Zeroed or malformed components link nothing.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != size_of::<Self>() {
            return None;
        }
        let link = crate::data::from_bytes::<Self>(bytes)?;
        let norm = link.rotation.iter().map(|v| v * v).sum::<f64>();
        (link.target.dimension != 0 && reachable(link.target.position) && (norm - 1.).abs() < 1e-6).then_some(link)
    }

    pub fn lets(&self, through: u32) -> bool {
        self.through & through == through
    }
}

/// Something crossed a surface whose link has `through::SENSOR` (`event::SURFACE_CROSSED`): the
/// middle of its box went through the rectangle, from one side of its plane to the other.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceCrossed {
    pub entity: u64,
    pub holder: u64,
    /// Where it went through, in the grid of the holder.
    pub point: [f64; 3],
    /// The same across the rectangle: -1 to 1 along `half_right` and along `half_up`.
    pub uv: [f64; 2],
    /// How much of the step lay before the surface, 0 to 1.
    pub fraction: f64,
    /// 1: it came from the side `half_right x half_up` points to. -1: from the other.
    pub side: i32,
    /// Zero.
    pub reserved: u32,
    /// The body as the move ended, in the grid of the holder as that grid stands then: its
    /// feet, and its velocity relative to the grid in blocks per second (on a structure, less
    /// the structure's own motion where the body is).
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    /// Where it looks, in the grid's axes: radians, as `EntityState`.
    pub yaw: f32,
    pub pitch: f32,
}
impl crate::Schema for SurfaceCrossed {
    const SCHEMA: &'static str = "{entity:u64,holder:u64,point:[f64;3],uv:[f64;2],fraction:f64,side:i32,reserved:u32,position:[f64;3],velocity:[f64;3],yaw:f32,pitch:f32}";
}

/// What `Host::reg_client_surface_crossed` callbacks are called with.
#[repr(C)]
pub struct ClientCrossingArgs {
    pub client: *mut crate::ClientCtx,
    pub crossing: SurfaceCrossed,
    /// Set to hold the player before the surface for now: the engine takes the step back, and
    /// the next one crosses again.
    pub hold: u32,
}

/// A bounded scene subscription requested near the owning entity, independent of rendering.
/// `target`, `frame` and `dimension` are a place as a link's target is (`Place`): a position in
/// the world's own grid of the dimension (`frame` 0), or in the grid of a moving structure
/// there. A scene is an area of the world's cubes, around where that place is in the world: the
/// area of an exit on a structure goes with the structure, and there is none while the
/// structure is not there.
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
    /// lets it open farther than its rule `core:scene_reach` and its simulation distance, past
    /// which a client is not told of the holder. `REACH` unless set. `horizon` keeps the surface
    /// open farther, without the scene.
    pub reach: f64,
    /// The grid `target` is in: 0 for the world's own, or the entity of a moving structure.
    pub frame: u64,
    /// How far the surface stays open past `reach`, measured as `reach` is. Between the two the
    /// scene is not sent: the surface shows what a client has of the place without it, its
    /// distant terrain, sky and air, and stands closed while there is none of that terrain to
    /// show. Past it the surface is closed with fog. A distance not past `reach` adds nothing
    /// to how far the surface is open; within `reach` it still shows the place that way to a
    /// player who is sent no scene for it, for being sent as many as a player is. 0 asks for
    /// none of this: the surface closes at `reach`. No world lets it be farther than its rule
    /// `core:scene_horizon` and its simulation distance. 0 unless set.
    pub horizon: f64,
}

impl Default for SceneInterest {
    /// No subscription: no dimension. `reach` is `REACH` and there is no `horizon`, for
    /// `..Default::default()`.
    fn default() -> Self {
        Self { target: [0.; 3], dimension: 0, reach: Self::REACH, frame: 0, horizon: 0. }
    }
}

impl crate::Schema for SceneInterest {
    const SCHEMA: &'static str = "{target:[f64;3],dimension:u64,reach:f64,frame:u64,horizon:f64}";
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
        let far = interest.reach.is_finite() && interest.reach > 0. && interest.horizon.is_finite() && interest.horizon >= 0.;
        (interest.dimension != 0 && reachable(interest.target) && far).then_some(interest)
    }
}

/// How a surface looks while what it shows is closed off: past the reach of its scene, before the
/// scene is there, or in a frame with no room for its view. A holder that does not say has the
/// engine's own veil, a fog of the color of the air where that is known. The veil is a mist of
/// two colors that drifts over the rectangle; closing and clearing it comes and goes in wisps,
/// the thin places of the mist first, and may have a line along the edge of what is closed. It
/// may billow like clouds, lie some way behind the rectangle with motes in it, and be seen
/// through ripples on the rectangle.
/// Colors are linear RGB, as those of an environment layer are.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceVeil {
    /// The colors of the mist where it is thin and where it is thick.
    pub low: [f32; 3],
    pub high: [f32; 3],
    /// The color of the line along the edge of the veil while it closes or clears.
    pub edge: [f32; 3],
    /// How wide that line is, as a share of the way from the thinnest mist to the thickest.
    /// 0: no line.
    pub edge_width: f32,
    /// Over how much of that way the veil thins out at its edge. `SOFT` is the engine's own
    /// fog; near 0 the edge is sharp.
    pub soft: f32,
    /// How fine the mist is and how fast it drifts, in the engine's own: 1 is three wisps
    /// across the rectangle, passing in a quarter of a minute.
    pub scale: f32,
    pub speed: f32,
    /// Seconds it takes to close or to clear. `SECONDS` is the engine's own.
    pub seconds: f32,
    /// Motes in the mist: sharp squares of this color in a few layers behind the rectangle,
    /// which shift against each other as the eye moves and drift with the mist. The far ones
    /// are smaller by their distance, and fainter.
    pub dust: [f32; 3],
    /// The side of the largest mote, in blocks. 0: no motes.
    pub dust_size: f32,
    /// How many of the places a mote could be in hold one, 0 to 1. 0: no motes.
    pub dust_share: f32,
    /// How far behind the rectangle the farthest layer lies, in blocks. 0: all of them in its
    /// plane, where nothing shifts.
    pub dust_depth: f32,
    /// How much the mist billows. 0: the calm mist of the engine's fog. From about 1 it rolls
    /// like clouds, folding into itself as it drifts, its two colors well apart.
    pub churn: f32,
    /// How far behind the rectangle the mist lies, in blocks, with a second bank of it three
    /// times as far: they shift against each other and against the motes as the eye moves, and
    /// the nearer hides what is behind it. 0: one mist in the plane of the rectangle.
    pub mist_depth: f32,
    /// Ripples on the rectangle, as on water: how far they bend the sight of what lies behind,
    /// in blocks aside for a block of depth at their steepest. Their crests glint in the color
    /// of `edge`. 0: none.
    pub ripple: f32,
    /// The length of the longest ripple, in blocks, and how fast it runs, in blocks a second.
    pub ripple_length: f32,
    pub ripple_speed: f32,
}

impl crate::Schema for SurfaceVeil {
    const SCHEMA: &'static str = "{low:[f32;3],high:[f32;3],edge:[f32;3],edge_width:f32,soft:f32,scale:f32,speed:f32,seconds:f32,dust:[f32;3],dust_size:f32,dust_share:f32,dust_depth:f32,churn:f32,mist_depth:f32,ripple:f32,ripple_length:f32,ripple_speed:f32}";
}

impl SurfaceVeil {
    pub const COMPONENT: &'static str = "core:surface_veil";
    pub const SOFT: f32 = 0.35;
    pub const SECONDS: f32 = 0.35;

    /// Zeroed or malformed components say nothing: the veil is the engine's own.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != size_of::<Self>() {
            return None;
        }
        let veil = crate::data::from_bytes::<Self>(bytes)?;
        let color = |c: [f32; 3]| c.iter().all(|v| v.is_finite() && *v >= 0.);
        let span = |v: f32| v.is_finite() && v >= 0.;
        (color(veil.low)
            && color(veil.high)
            && color(veil.edge)
            && color(veil.dust)
            && span(veil.dust_size)
            && span(veil.dust_share)
            && span(veil.dust_depth)
            && span(veil.churn)
            && span(veil.mist_depth)
            && span(veil.ripple)
            && span(veil.ripple_length)
            && span(veil.ripple_speed)
            && span(veil.edge_width)
            && span(veil.soft)
            && span(veil.speed)
            && veil.scale.is_finite()
            && veil.scale > 0.
            && veil.seconds.is_finite()
            && veil.seconds > 0.)
            .then_some(veil)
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
    /// Asked about a surface, a mod is given the viewer in the grid of the surface's holder, and
    /// answers in the grid of `frame` in `dimension`: as its `SurfaceLink` has the two sides.
    pub pose: ViewPose,
    pub dimension: u64,
    /// The grid `pose` and `clip_plane` are in: the world's own (0), or a structure's.
    pub frame: u64,
    /// Plane keeping dot(normal, point) + d >= 0. Zero disables clipping.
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
    /// The rectangle as the holder has it, and the camera looking at it, in the holder's grid.
    pub surface: SurfaceView,
    pub viewer: ViewPose,
    pub output: SurfaceOutput,
    pub has_output: u32,
}
