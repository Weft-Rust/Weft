//! A way through a surface, said once: the opening's rectangle, the place on the other side, the
//! turn between them and what goes through. From that one description come the components the
//! engine reads on the holder, the camera that looks through the opening, and the transfer of
//! what crosses it, predicted on the client of a player who does.
//!
//! ```ignore
//! static WAYS: Passages = Passages::named("mymod:passage", "mymod:trip");
//! fn init(r: &mut Registry) {
//!     r.passages(&WAYS);
//!     r.block(&GATE).passage(&WAYS);
//! }
//! // When the way opens, and again whenever it changes:
//! let way =
//!     Passage { opening, target, rotation: Passage::quarter_turns(2), through: through::ALL, reach: SceneInterest::REACH, horizon: 0. };
//! WAYS.set(&w, Holder::block_id(id), &way);
//! // When it closes:
//! WAYS.close(&w, Holder::block_id(id));
//! ```
//!
//! Which holders lead where, and when a way is open, is the mod's own. The rest is here.

use crate::{
    Client, ClientView, Component, EntityTransfer, Holder, PLAYER, Place, Registry, SCENE_INTEREST, SURFACE_CROSSED, SURFACE_LINK,
    SURFACE_VIEW, SceneInterest, SurfaceCrossed, SurfaceLink, SurfaceOutput, SurfaceView, ViewPose, World, abi, component_flags, through,
};

/// One way through a surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Passage {
    /// The opening, in the grid of its holder: the world's, or that of the structure a block is
    /// part of.
    pub opening: SurfaceView,
    /// Where the opening's center is on the other side.
    pub target: Place,
    /// Unit quaternion xyzw turning vectors before the opening into vectors beyond it.
    pub rotation: [f64; 4],
    /// What goes through (`through`). With `through::SENSOR` what crosses is sent on.
    pub through: u32,
    /// How far the scene beyond stands open, in blocks from a player's eye to the middle of the
    /// opening (`SceneInterest::reach`; `SceneInterest::REACH` is the usual).
    pub reach: f64,
    /// How far the opening stays open past that, showing the land beyond without what stands on
    /// it (`SceneInterest::horizon`). 0 for an opening that closes at `reach`.
    pub horizon: f64,
}

/// The passages a mod keeps: two components of its own, by which it knows its holders and counts
/// its players' crossings. A mod is asked about every block's surface and told of every
/// crossing, and answers for its own.
pub struct Passages {
    /// On a holder: 1 while a way is open there. Shared with the clients that see the holder,
    /// whose camera and prediction go by it.
    kept: Component<u32>,
    /// On a player: how many times it went through a passage of this mod, as its client counts
    /// too. The two name the same crossing by it (`transfer_token`).
    trip: Component<u64>,
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn next_trip(last: u64) -> u64 {
    last.wrapping_add(1).max(1)
}

fn put<T: crate::Value + PartialEq>(w: &World, holder: Holder, component: &Component<T>, value: T) {
    if w.component(holder, component).as_ref() != Some(&value) {
        w.set_component(holder, component, value);
    }
}

impl Passage {
    /// A turn about the vertical by quarter turns, counted as `Dir` counts them.
    pub fn quarter_turns(turns: u32) -> [f64; 4] {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        match turns & 3 {
            0 => [0., 0., 0., 1.],
            1 => [0., half, 0., half],
            2 => [0., 1., 0., 0.],
            _ => [0., half, 0., -half],
        }
    }

    /// The images of the three axes. A turn that keeps to the grid is exact: its matrix is of
    /// zeros and ones, whatever is left of them in the quaternion's last digits.
    fn axes(&self) -> [[f64; 3]; 3] {
        let [x, y, z, w] = self.rotation;
        let exact = |v: f64| {
            let r = v.round();
            if (v - r).abs() < 1e-12 { r } else { v }
        };
        [
            [1. - 2. * (y * y + z * z), 2. * (x * y + z * w), 2. * (x * z - y * w)],
            [2. * (x * y - z * w), 1. - 2. * (x * x + z * z), 2. * (y * z + x * w)],
            [2. * (x * z + y * w), 2. * (y * z - x * w), 1. - 2. * (x * x + y * y)],
        ]
        .map(|axis| axis.map(exact))
    }

    /// A direction before the opening, as it is beyond it: the same turn sends the eye, the feet
    /// and the momentum through.
    pub fn direction(&self, v: [f64; 3]) -> [f64; 3] {
        let [a, b, c] = self.axes();
        std::array::from_fn(|i| a[i] * v[0] + b[i] * v[1] + c[i] * v[2])
    }

    /// A point before the opening, where it is beyond it.
    pub fn point(&self, p: [f64; 3]) -> [f64; 3] {
        let offset = self.direction(std::array::from_fn(|i| p[i] - self.opening.center[i]));
        std::array::from_fn(|i| self.target.position[i] + offset[i])
    }

    /// The front of the opening: the side `half_right x half_up` points to.
    fn front(&self) -> [f64; 3] {
        let n = cross(self.opening.half_right, self.opening.half_up);
        let length = dot(n, n).sqrt();
        n.map(|v| v / length)
    }

    /// The plane of the far side, positive on the part an eye before the opening sees through
    /// it: what is drawn of the other side is cut there.
    pub fn clip(&self, eye: [f64; 3]) -> [f64; 4] {
        let front = self.front();
        let before = dot(front, std::array::from_fn(|i| eye[i] - self.opening.center[i]));
        let side = if before < 0. { 1. } else { -1. };
        let n = self.direction(front).map(|v| v * side);
        [n[0], n[1], n[2], -dot(n, self.target.position)]
    }

    /// What the opening shows a viewer: the other side from where the viewer would stand there.
    /// The viewer is in the grid of the holder, as a surface camera is asked.
    pub fn camera(&self, viewer: &ViewPose) -> SurfaceOutput {
        SurfaceOutput {
            pose: ViewPose {
                eye: self.point(viewer.eye),
                forward: self.direction(viewer.forward),
                up: self.direction(viewer.up),
                fov_y: viewer.fov_y,
            },
            dimension: self.target.dimension,
            frame: self.target.frame,
            clip_plane: self.clip(viewer.eye),
            mapping: SurfaceOutput::PROJECTIVE,
            mirror_x: 0,
        }
    }

    /// Whether a body of `size` whose middle went through the opening at `crossed` fits it whole.
    pub fn admits(&self, crossed: &SurfaceCrossed, size: abi::EntitySize) -> bool {
        let (half_width, half_height) = (f64::from(size.width) * 0.5, f64::from(size.height) * 0.5);
        let fits = |half: [f64; 3], at: f64| {
            let length = dot(half, half).sqrt();
            // How far the box reaches from its middle along this edge of the opening.
            let reach = (half[0].abs() * half_width + half[1].abs() * half_height + half[2].abs() * half_width) / length;
            // A body against a wall that is also the opening's edge fits to the last digit, or a
            // hair less.
            at.abs() * length + reach <= length + 0.001
        };
        fits(self.opening.half_right, crossed.uv[0]) && fits(self.opening.half_up, crossed.uv[1])
    }

    /// The transfer of what `crossed` through the opening: where it stands, how it moves and
    /// where it looks, all turned as the way turns. The engine told of the body in the grid of
    /// the holder, and is told where it goes in the grid of the target: on either side a
    /// structure's own place, turn and motion are the engine's to take off and to add, so a way
    /// from or onto a moving structure is the same few lines. `None` for a target that is no
    /// dimension now.
    pub fn transfer(&self, crossed: &SurfaceCrossed, token: u64) -> Option<EntityTransfer> {
        let look = self.direction(crate::look_dir(crossed.yaw, 0.).to_array());
        Some(EntityTransfer {
            position: self.point(crossed.position).into(),
            velocity: self.direction(crossed.velocity).into(),
            yaw: (-look[0]).atan2(-look[2]) as f32,
            pitch: crossed.pitch,
            dimension: crate::dimension_from_key(self.target.dimension)?,
            frame: self.target.frame,
            token,
        })
    }

    fn link(&self) -> SurfaceLink {
        SurfaceLink { target: self.target, rotation: self.rotation, through: self.through, reserved: 0 }
    }

    fn of(opening: Option<SurfaceView>, link: Option<SurfaceLink>, interest: Option<SceneInterest>, kept: Option<u32>) -> Option<Self> {
        let (opening, link) = (opening?, link?);
        let flat = cross(opening.half_right, opening.half_up) == [0.; 3];
        (kept == Some(1) && link.target.dimension != 0 && !flat).then_some(Self {
            opening,
            target: link.target,
            rotation: link.rotation,
            through: link.through,
            reach: interest.map_or(SceneInterest::REACH, |interest| interest.reach),
            horizon: interest.map_or(0., |interest| interest.horizon),
        })
    }
}

impl Passages {
    /// With the names of the two components, in the mod's namespace: `"mymod:passage"`,
    /// `"mymod:trip"`.
    pub const fn named(kept: &'static str, trip: &'static str) -> Self {
        Self { kept: Component::named(kept), trip: Component::named(trip) }
    }

    /// Puts `passage` on `holder`: every component the engine reads of it, at once, and each
    /// only when it changes. The holder's kind attaches them with `.passage(..)`. None of them
    /// outlives the holder's unloading but the opening: set it again when the holder loads.
    pub fn set(&self, w: &World, holder: impl Into<Holder>, passage: &Passage) {
        let holder = holder.into();
        // The scene asked for is around where the way leads: on a structure, wherever that goes.
        let interest = SceneInterest {
            target: passage.target.position,
            dimension: passage.target.dimension,
            reach: passage.reach,
            frame: passage.target.frame,
            horizon: passage.horizon,
        };
        put(w, holder, &SURFACE_VIEW, passage.opening);
        put(w, holder, &SURFACE_LINK, passage.link());
        put(w, holder, &SCENE_INTEREST, interest);
        put(w, holder, &self.kept, 1);
    }

    /// Takes the passage off `holder`: nothing shows, links or is sent on there.
    pub fn close(&self, w: &World, holder: impl Into<Holder>) {
        let holder = holder.into();
        put(w, holder, &SURFACE_VIEW, SurfaceView::default());
        put(w, holder, &SURFACE_LINK, SurfaceLink::default());
        put(w, holder, &SCENE_INTEREST, SceneInterest::default());
        put(w, holder, &self.kept, 0);
    }

    /// The passage kept on `holder`, if a way is open there.
    pub fn on(&self, w: &World, holder: impl Into<Holder>) -> Option<Passage> {
        let holder = holder.into();
        Passage::of(
            w.component(holder, &SURFACE_VIEW),
            w.component(holder, &SURFACE_LINK),
            w.component(holder, &SCENE_INTEREST),
            w.component(holder, &self.kept),
        )
    }

    /// The same on a client, of a holder it sees.
    pub fn seen(&self, client: &ClientView, holder: u64) -> Option<Passage> {
        Passage::of(
            client.component_of(holder, &SURFACE_VIEW),
            client.component_of(holder, &SURFACE_LINK),
            client.component_of(holder, &SCENE_INTEREST),
            client.component_of(holder, &self.kept),
        )
    }

    /// The standard surface camera: what `.passage(..)` gives a kind.
    pub fn camera(&self, client: &ClientView, holder: u64, viewer: &ViewPose) -> Option<SurfaceOutput> {
        self.seen(client, holder)
            .map(|passage| passage.camera(viewer))
    }

    /// What crossed, sent through the passage its holder keeps. The server moves what rides
    /// something with its vehicle, in the vehicle's own transfer.
    fn send(&self, w: &World, crossed: &SurfaceCrossed) {
        let id = crossed.entity;
        let Some(body) = w.entity(id) else { return };
        let holder = if w.entity(crossed.holder).is_some() { Holder::entity(crossed.holder) } else { Holder::block_id(crossed.holder) };
        let Some(passage) = self
            .on(w, holder)
            .filter(|p| p.through & through::SENSOR != 0)
        else {
            return;
        };
        if w.vehicle(id).is_some() || !passage.admits(crossed, body.size) {
            return;
        }
        // A player's client may have gone through ahead of this: the two name the crossing
        // alike, by how many the player has made. What no client predicts has no name.
        let player = body.kind == PLAYER.id();
        let trip = if player { next_trip(w.component(id, &self.trip).unwrap_or_default()) } else { 0 };
        let token = if player { crate::transfer_token(trip) } else { 0 };
        let Some(transfer) = passage.transfer(crossed, token) else { return };
        if w.transfer(id, &transfer) && player {
            w.set_component(id, &self.trip, trip);
        }
    }

    /// The local player went through a surface: through the passage, ahead of the server's
    /// word. True to hold the player before it: the far side is not here yet, or the server has
    /// not answered the last crossing.
    fn predict(&self, client: &Client, crossed: &SurfaceCrossed) -> bool {
        let state = client.state();
        let view = client.view();
        if crossed.entity != state.player {
            return false;
        }
        let Some(passage) = self
            .seen(&view, crossed.holder)
            .filter(|p| p.through & through::SENSOR != 0)
        else {
            return false;
        };
        let Some(body) = client.entity(state.player) else { return false };
        if !passage.admits(crossed, body.size) {
            return false;
        }
        let token = crate::transfer_token(next_trip(view.component(&self.trip).unwrap_or_default()));
        let Some(transfer) = passage.transfer(crossed, token) else { return false };
        !client.predict_transfer(&transfer)
    }
}

impl Registry {
    /// Lets this mod keep passages: declares the two components of `ways`, and has what crosses
    /// a surface they are on sent through it, on the server by `SURFACE_CROSSED` and ahead of it
    /// on the client of a player who crosses.
    pub fn passages(&mut self, ways: &'static Passages) {
        self.entity_component(&ways.kept, 0, component_flags::SYNC_WATCHERS);
        self.entity_component(&ways.trip, 0, component_flags::SYNC_OWNER | component_flags::KEEP_ON_RESPAWN);
        self.edit(&PLAYER).attach(&ways.trip);
        self.on_event(&SURFACE_CROSSED, |crossings| {
            let w = crossings.world();
            for crossed in crossings.iter() {
                ways.send(&w, crossed);
            }
        });
        self.client_surface_crossed(|client, crossed| ways.predict(client, crossed));
    }
}

impl crate::BlockBuilder<'_> {
    /// A block that can hold a passage of `ways`: the components `Passages::set` writes, and
    /// the camera through its opening.
    pub fn passage(self, ways: &'static Passages) -> Self {
        self.attach(&SURFACE_VIEW)
            .attach(&SURFACE_LINK)
            .attach(&SCENE_INTEREST)
            .attach(&ways.kept)
            .surface_camera(|client, holder, _, viewer| ways.camera(client, holder, viewer))
    }
}

impl crate::EntityBuilder<'_> {
    /// An entity kind that can hold a passage, as `BlockBuilder::passage`.
    pub fn passage(self, ways: &'static Passages) -> Self {
        self.attach(&SURFACE_VIEW)
            .attach(&SURFACE_LINK)
            .attach(&SCENE_INTEREST)
            .attach(&ways.kept)
            .surface_camera(|client, holder, _, viewer| ways.camera(client, holder, viewer))
    }
}
