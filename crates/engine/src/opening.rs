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

/// A block looked at through the opening `via` holds: its cell in the grid of `frame` (0: the
/// world's own, else the structure it is part of) in dimension `dim`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub via: u64,
    pub dim: u32,
    pub frame: u64,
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

/// The point of a body that says which side of a surface it is on: the middle of its box. One
/// definition for the halves drawn of a crossing model and for the crossing mods are told of, so
/// a body is never drawn on one side while it is on the other. For an upright surface the feet
/// cross at the same moment; for one lying flat they are half a body early or late.
pub fn middle(feet: DVec3, height: f64) -> DVec3 {
    feet + DVec3::Y * (height * 0.5)
}

/// The plane of a rectangle and the axes that measure across it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub center: DVec3,
    /// Unit, towards the front: the side `half_right x half_up` points to.
    pub normal: DVec3,
    /// The dual of the half axes: a point's offset from the center dotted with each is -1 to 1
    /// inside the rectangle, also where the two are askew.
    pub across: DVec3,
    pub up: DVec3,
}

impl Plane {
    pub fn of(view: &SurfaceView) -> Self {
        let right = DVec3::from_array(view.half_right);
        let up = DVec3::from_array(view.half_up);
        let cross = right.cross(up);
        let area = cross.length_squared();
        Self { center: view.center.into(), normal: cross.normalize(), across: up.cross(cross) / area, up: cross.cross(right) / area }
    }

    /// How far before the plane a point is; below zero behind it.
    pub fn before(&self, point: DVec3) -> f64 {
        self.normal.dot(point - self.center)
    }

    pub fn uv(&self, point: DVec3) -> [f64; 2] {
        let offset = point - self.center;
        [offset.dot(self.across), offset.dot(self.up)]
    }
}

/// A step that went through a rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pass {
    /// 1: from the front, -1: from behind.
    pub side: i32,
    /// How much of the step lay before the plane.
    pub fraction: f64,
    pub point: DVec3,
    pub uv: [f64; 2],
}

/// What a step does at a rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// It stays on one side, or passes the plane outside the rectangle.
    Apart,
    /// It ends on the plane itself, inside the rectangle: neither side yet. The step that leaves
    /// the plane is to be measured from where this one began.
    Rests,
    Through(Pass),
}

/// What the step of a point from `old` to `new` does at a rectangle, all in one grid. Bodies
/// are measured by their `middle`.
pub fn step(view: &SurfaceView, old: DVec3, new: DVec3) -> Step {
    if old == new {
        return Step::Apart;
    }
    let plane = Plane::of(view);
    let (a, b) = (plane.before(old), plane.before(new));
    // Begun on the plane itself (first seen there) it has no side to have come from: whichever
    // way it steps off is where it is, not a way through.
    if a * b > 0. || a == 0. {
        return Step::Apart;
    }
    let fraction = a / (a - b);
    let point = old + (new - old) * fraction;
    let uv = plane.uv(point);
    // A body against a wall that is also the rectangle's edge is on it to the last digit, or a
    // hair past: a thousandth of a block is let by, as for the halves drawn.
    if uv[0].abs() > 1. + 0.001 * plane.across.length() || uv[1].abs() > 1. + 0.001 * plane.up.length() {
        return Step::Apart;
    }
    if b == 0. { Step::Rests } else { Step::Through(Pass { side: if a > 0. { 1 } else { -1 }, fraction, point, uv }) }
}

/// A surface whose link asks to be told of what crosses it (`through::SENSOR`): its rectangle
/// in the grid of its holder, and where that grid stood before the step looked at and stands
/// after it. Something carried along by the grid then does not cross what the grid carries.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sensor {
    pub holder: u64,
    pub frame: u64,
    pub view: SurfaceView,
    pub before: Transform,
    pub now: Transform,
    /// Where the grid stood a tick ago, whatever the step looked at: how fast it moves.
    pub was: Transform,
}

/// A body as its move ended, in the world: for what is told of it in a holder's grid.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Moved {
    pub feet: DVec3,
    /// Blocks a second.
    pub velocity: DVec3,
    pub yaw: f32,
    pub pitch: f32,
}

/// A look of the world as the grid standing at `place` has it. For a grid that stands square
/// it is the same look.
pub(crate) fn look_in(place: Transform, yaw: f32, pitch: f32) -> (f32, f32) {
    if place.rotation() == DQuat::IDENTITY {
        return (yaw, pitch);
    }
    turned(|v| place.vector_to_local(v), yaw, pitch)
}

/// A look said in the grid standing at `place`, in the world.
pub(crate) fn look_from(place: Transform, yaw: f32, pitch: f32) -> (f32, f32) {
    if place.rotation() == DQuat::IDENTITY {
        return (yaw, pitch);
    }
    turned(|v| place.vector_to_world(v), yaw, pitch)
}

fn turned(turn: impl Fn(DVec3) -> DVec3, yaw: f32, pitch: f32) -> (f32, f32) {
    // By the look itself, there and back the same; straight up or down a look says no facing,
    // and that is taken from where it would look level.
    let look = turn(crate::physics::look_dir(yaw, pitch));
    let facing = if look.x.abs() + look.z.abs() > 1e-6 { look } else { turn(crate::physics::look_dir(yaw, 0.)) };
    let yaw = if facing.x.abs() + facing.z.abs() > 1e-9 { (-facing.x).atan2(-facing.z) as f32 } else { yaw };
    (yaw, look.y.clamp(-1., 1.).asin() as f32)
}

/// How fast the grid of a sensor carries the point `at` of the world along, in blocks a second:
/// by where the grid stood a tick before and stands now.
fn carried(sensor: &Sensor, at: DVec3) -> DVec3 {
    (at - sensor.was.to_world(sensor.now.to_local(at))) * f64::from(crate::world::TPS)
}

/// What the move of `entity`'s middle to `new` (in the world) does at `sensors`: the first of
/// them it goes through, and whether it came to rest on the plane of one. `old`: where the move
/// began as each sensor is to see it, in the world as it was then. `body`: the entity as the
/// move ended, told in the grid of the surface it went through.
pub(crate) fn sense(
    sensors: impl IntoIterator<Item = Sensor>,
    entity: u64,
    old: impl Fn(&Sensor) -> DVec3,
    new: DVec3,
    body: Moved,
) -> (Option<weft_abi::SurfaceCrossed>, bool) {
    let mut first: Option<weft_abi::SurfaceCrossed> = None;
    let mut rests = false;
    for sensor in sensors {
        // Neither its own surface nor one of the grid it is itself.
        if sensor.holder == entity || sensor.frame == entity {
            continue;
        }
        match step(&sensor.view, sensor.before.to_local(old(&sensor)), sensor.now.to_local(new)) {
            Step::Apart => {}
            Step::Rests => rests = true,
            // The first on its way; of two at one place, the same one whatever the order.
            Step::Through(pass) => {
                if first.is_none_or(|f| (pass.fraction, sensor.holder) < (f.fraction, f.holder)) {
                    let (yaw, pitch) = look_in(sensor.now, body.yaw, body.pitch);
                    first = Some(weft_abi::SurfaceCrossed {
                        entity,
                        holder: sensor.holder,
                        point: pass.point.to_array(),
                        uv: pass.uv,
                        fraction: pass.fraction,
                        side: pass.side,
                        reserved: 0,
                        position: sensor.now.to_local(body.feet).to_array(),
                        velocity: sensor
                            .now
                            .vector_to_local(body.velocity - carried(&sensor, body.feet))
                            .to_array(),
                        yaw,
                        pitch,
                    });
                }
            }
        }
    }
    (first, rests)
}

#[cfg(test)]
#[path = "../tests/support/opening.rs"]
mod tests;
