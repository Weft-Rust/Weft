//! Client/server messages. Both sides only see channel endpoints; a transport (in-process, iroh,
//! later Steam) bridges those channels to wherever the peer is. The in-process transport moves
//! Rust values directly, network transports serialize in their bridge threads.

use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use glam::{DVec3, IVec3};

use weft_abi::ItemStack;

use crate::server::lod_tops::LodColumn;
use crate::world::Cube;
use crate::world::placement::Part;
use codec::Wire;

pub mod codec;
pub mod p2p;
pub mod screens;

impl Wire for weft_abi::ItemMove<u32> {
    fn put(&self, w: &mut codec::W) {
        self.from.put(w);
        self.to.put(w);
        self.count.put(w);
    }

    fn get(r: &mut codec::R) -> Option<Self> {
        Some(Self::new(u32::get(r)?, u32::get(r)?, u32::get(r)?))
    }
}
impl codec::Item for weft_abi::ItemMove<u32> {}

/// An attack press handled by the held item without an entity target.
pub const ITEM_ATTACK: u64 = 0;

/// Ticket others can use to join this host, once hosting is online.
pub fn current_ticket() -> Option<String> {
    p2p::HOSTING.lock().as_ref().and_then(|h| h.ticket.clone())
}

pub fn host(server: &crate::server::ServerHandle, settings: &crate::settings::Settings) {
    server
        .shared
        .hosting
        .store(true, std::sync::atomic::Ordering::Relaxed);
    p2p::host(server.connect.clone(), settings);
}

/// Maximum number of additional scene centers in a terrain subscription.
pub(crate) const MAX_SCENE_VIEWS: usize = 4;

/// A struct that travels in messages, written field by field.
macro_rules! wire_struct {
    (schema; $(#[$m:meta])* pub struct $name:ident { $(pub $f:ident: $t:ty),* $(,)? }) => {
        wire_struct! { $(#[$m])* pub struct $name { $(pub $f: $t),* } }
        impl $name {
            pub fn schema() -> String {
                let fields = [$(format!("{}:{}", stringify!($f), <$t as weft_abi::data::Data>::schema())),*];
                format!("{{{}}}", fields.join(","))
            }
        }
    };
    ($(#[$m:meta])* pub struct $name:ident { $(pub $f:ident: $t:ty),* $(,)? }) => {
        $(#[$m])*
        pub struct $name {
            $(pub $f: $t),*
        }

        impl Wire for $name {
            fn put(&self, w: &mut codec::W) {
                $(self.$f.put(w);)*
            }
            fn get(r: &mut codec::R) -> Option<Self> {
                Some($name { $($f: <$t as Wire>::get(r)?),* })
            }
        }

        impl codec::Item for $name {}
    };
}

wire_struct! {
    /// Capacity for the held item and the first menu slot showing this inventory slot.
    #[derive(Clone)]
    pub struct DragSlot { pub slot: u32, pub room: u32 }
}

wire_struct! {
    #[derive(Clone, PartialEq, Eq)]
    pub struct PlayerListEntry {
        pub entity: u64,
        pub name: String,
        pub operator: bool,
        pub ping_ms: Option<u32>,
        pub display: Option<String>,
    }
}

wire_struct! {
    schema;
    #[derive(Default)]
    pub struct HealthField { pub current: f32, pub maximum: f32 }
}
wire_struct! {
    pub struct ShapeField { pub width: f32, pub height: f32, pub eye: f32, pub look: u32 }
}
impl Default for ShapeField {
    fn default() -> Self {
        Self { width: 0.0, height: 0.0, eye: 0.0, look: u32::MAX }
    }
}
impl ShapeField {
    pub fn size(&self) -> Option<weft_abi::EntitySize> {
        (self.width > 0.0).then_some(weft_abi::EntitySize { width: self.width, height: self.height, eye: self.eye })
    }
    pub fn look(&self) -> Option<u32> {
        (self.look != u32::MAX).then_some(self.look)
    }
}
wire_struct! {
    pub struct RidingField { pub mount: u64, pub seat: u32 }
}
wire_struct! {
    pub struct StuckField { pub host: u64, pub at: [f32; 3], pub yaw: f32 }
}
wire_struct! {
    pub struct ForcedPoseField { pub pose: u32, pub yaw: f32 }
}
wire_struct! {
    #[derive(Default)]
    pub struct UsingField { pub ticks: u32, pub offhand: bool }
}

wire_struct! {
    #[derive(Clone)]
    pub struct Skin { pub png: Vec<u8>, pub slim: bool }
}

/// One variant's fields written or read in order.
macro_rules! wire_variant {
    (put $w:ident $x:ident $m:ident $v:ident) => {{
        let _ = $x;
    }};
    (put $w:ident $x:ident $m:ident $v:ident ($t:ty)) => {
        if let $m::$v(a) = $x {
            a.put($w)
        }
    };
    (put $w:ident $x:ident $m:ident $v:ident { $($f:ident),* }) => {
        if let $m::$v { $($f),* } = $x {
            $($f.put($w);)*
        }
    };
    (get $r:ident $m:ident $v:ident) => {
        $m::$v
    };
    (get $r:ident $m:ident $v:ident ($t:ty)) => {
        $m::$v(<$t as Wire>::get($r)?)
    };
    (get $r:ident $m:ident $v:ident { $($f:ident: $t:ty),* }) => {
        $m::$v { $($f: <$t as Wire>::get($r)?),* }
    };
}

/// Message kinds by name, for traffic counters (`net` log channel).
pub trait Message {
    const TO_SERVER: bool;
    const KINDS: &'static [&'static str];
    fn kind(&self) -> usize;
}

/// What a message is about, for when server and client are not in the same world: the server
/// has moved the player and the client has not heard yet, or the other way round. Written before
/// each variant in `messages!`, in lower case.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// The world of the dimension id in the message: right for that world whenever it arrives.
    Dim,
    /// The world the client shows as the message is sent, which the message does not name.
    World,
    /// The player's own body: how it moves and where it looks.
    Body,
    /// Where the player is altogether: entering the game, a teleport, death.
    Session,
    /// No world: chat, menus, inventories, settings, who is online.
    Global,
}

/// The `Scope` a word before a variant stands for.
macro_rules! scope {
    (dim) => {
        Scope::Dim
    };
    (world) => {
        Scope::World
    };
    (body) => {
        Scope::Body
    };
    (session) => {
        Scope::Session
    };
    (global) => {
        Scope::Global
    };
}

/// A message enum and everything that follows from its variants: the wire tag of each (its
/// position), names in traffic counters, the encoding, what it is about. Variants are a unit, one
/// value or named fields, each after its scope (`scope!`): there is no default.
macro_rules! messages {
    ($(#[$em:meta])* pub enum $msg:ident: $tag:ident, to_server = $to_server:expr; {
        $($(#[$vm:meta])* $s:ident $v:ident $(($t:ty))? $({ $($f:ident: $ft:ty),* $(,)? })?),* $(,)?
    }) => {
        $(#[$em])*
        pub enum $msg {
            $($(#[$vm])* $v $(($t))? $({ $($f: $ft),* })?),*
        }

        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum $tag {
            $($v),*
        }

        impl $tag {
            pub const ALL: &'static [$tag] = &[$($tag::$v),*];

            pub const fn scope(self) -> Scope {
                match self {
                    $($tag::$v => scope!($s),)*
                }
            }
        }

        impl $msg {
            pub fn scope(&self) -> Scope {
                match self {
                    $($msg::$v { .. } => scope!($s),)*
                }
            }
        }

        impl Message for $msg {
            const TO_SERVER: bool = $to_server;
            const KINDS: &'static [&'static str] = &[$(stringify!($v)),*];
            fn kind(&self) -> usize {
                match self {
                    $($msg::$v { .. } => $tag::$v as usize,)*
                }
            }
        }

        impl Wire for $msg {
            fn put(&self, w: &mut codec::W) {
                (self.kind() as u8).put(w);
                match self {
                    $(m @ $msg::$v { .. } => wire_variant!(put w m $msg $v $(($t))? $({ $($f),* })?),)*
                }
            }
            fn get(r: &mut codec::R) -> Option<Self> {
                Some(match *$tag::ALL.get(u8::get(r)? as usize)? {
                    $($tag::$v => wire_variant!(get r $msg $v $(($t))? $({ $($f: $ft),* })?),)*
                })
            }
        }
    };
}

/// How much of a player's own model is sent, all its files together.
pub const AVATAR_BYTES: usize = 512 * 1024;

wire_struct! {
    /// Text for the screen, however it ends up looking (`abi::ShowDesc`). Times below zero or a
    /// scale of 0 are for the client to fill in (`settled`). `from`: what the chat's visibility
    /// setting goes by.
    #[derive(Clone, Debug)]
    pub struct Shown {
        pub place: u32,
        pub msg: crate::ui::text::Msg,
        pub id: String,
        pub times: [f32; 3],
        pub scale: f32,
        pub at: Option<[f32; 2]>,
        pub color: Option<u32>,
        pub from: u8,
    }
}

impl Shown {
    pub const SYSTEM: u8 = 0;
    pub const PLAYER: u8 = 1;
    /// The answer to a command of whoever gets it.
    pub const REPLY: u8 = 2;

    pub fn new(place: u32, msg: crate::ui::text::Msg) -> Shown {
        Shown { place, msg, id: String::new(), times: [-1.0; 3], scale: 0.0, at: None, color: None, from: Shown::SYSTEM }
    }

    /// A chat line.
    pub fn chat(msg: crate::ui::text::Msg) -> Shown {
        Shown::new(weft_abi::show_place::CHAT, msg)
    }

    /// What its place is (`hud::places`).
    pub fn look(&self) -> &'static crate::hud::Place {
        let all = crate::hud::places();
        all.get(self.place as usize).unwrap_or(&all[0])
    }

    /// With what was left open as its place has it.
    pub fn settled(mut self) -> Shown {
        let look = self.look();
        if self.times[1] < 0.0 {
            self.times = look.times;
        }
        if self.scale <= 0.0 {
            self.scale = look.scale;
        }
        self.at = self.at.or(look.own_at);
        self
    }

    /// Asks for what its place and id show to go away.
    pub fn clears(&self) -> bool {
        self.msg.key.is_empty() && self.msg.args.is_empty()
    }

    /// How opaque it is `age` seconds in, 0 once over.
    pub fn alpha(&self, age: f32) -> f32 {
        let [fade_in, stay, fade_out] = self.times;
        if age < fade_in {
            age / fade_in
        } else if age < fade_in + stay {
            1.0
        } else if age < fade_in + stay + fade_out {
            (fade_in + stay + fade_out - age) / fade_out
        } else {
            0.0
        }
    }
}

wire_struct! {
    /// A player's own model: its files, which the server passes on unread.
    #[derive(Clone, Debug, Default)]
    pub struct AvatarData {
        pub geo: Vec<u8>,
        pub animations: Vec<u8>,
        pub bones: Vec<u8>,
        pub png: Vec<u8>,
        pub glow: Vec<u8>,
    }
}

impl AvatarData {
    pub fn size(&self) -> usize {
        self.geo.len() + self.animations.len() + self.bones.len() + self.png.len() + self.glow.len()
    }
}

wire_struct! {
    #[derive(Clone, Debug)]
    pub struct EntityView {
        pub id: u64,
        pub kind: u32,
        pub has_space: bool,
        pub hidden_mode: bool,
        pub pos: DVec3,
        pub yaw: f32,
        pub pitch: f32,
        // The tick it came into the world (`Moves::tick`'s), its clips' clock.
        pub born: u64,
        // Where its body faces (`physics::turn_body`) and its legs are, for those seeing it from now on.
        pub body_yaw: f32,
        pub strode: f32,
        pub stride: f32,
        pub rotation: Option<[f32; 4]>,
    }
}

wire_struct! {
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct BlockView {
        pub id: u64,
        pub frame: u64,
        pub local: DVec3,
        pub animation_state: Option<u32>,
        pub menu_open: bool,
    }
}

wire_struct! {
    /// Bounds of a debug volume, in radians and blocks.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct GizmoVolume {
        pub yaw: f32,
        pub pitch: f32,
        pub horizontal: f64,
        pub vertical: f64,
        pub near: f64,
        pub far: f64,
    }
}

wire_struct! {
    /// A debug shape for a gizmo group (`client::gizmo`): `kind` a `gizmo_kind` from `a` to `b`, or
    /// `GizmoShape::TEXT`, `text` at `a` `size` times as big as menu text. Shown for `ticks`
    /// server ticks.
    #[derive(Clone, Debug, PartialEq)]
    pub struct GizmoShape {
        pub group: String,
        pub kind: u8,
        pub a: DVec3,
        pub b: DVec3,
        pub color: u32,
        pub ticks: u32,
        pub size: f32,
        pub text: crate::ui::text::Msg,
        pub volume: Option<GizmoVolume>,
    }
}

impl GizmoShape {
    pub const ASSEMBLY: &'static str = "core:assembly_preview";
    /// Not a `gizmo_kind`: a label.
    pub const TEXT: u8 = u8::MAX;
    pub const VOLUME: u8 = u8::MAX - 1;

    pub fn shape(group: &str, kind: u8, a: DVec3, b: DVec3, color: u32, ticks: u32) -> GizmoShape {
        GizmoShape { group: group.into(), kind, a, b, color, ticks, size: 0.0, text: crate::ui::text::Msg::default(), volume: None }
    }

    pub fn text(group: &str, at: DVec3, size: f32, color: u32, ticks: u32, text: crate::ui::text::Msg) -> GizmoShape {
        GizmoShape { group: group.into(), kind: GizmoShape::TEXT, a: at, b: at, color, ticks, size, text, volume: None }
    }
}

/// Someone's mining as others see it: who, the cell, which of what is in it, how far along (0..1).
pub type Crack = (u64, IVec3, Part, f32);

wire_struct! {
    #[derive(Clone, Copy, Debug)]
    pub struct Lightning {
        pub dim: u32,
        pub tick: u64,
        pub origin: DVec3,
        pub end: DVec3,
        pub ground: bool,
        pub seed: u64,
        pub strength: f32,
    }
}

pub mod move_flags {
    pub const SPRINTING: u8 = 1;
    pub const HIDDEN_MODE: u8 = 2;
}

wire_struct! {
    #[derive(Clone, Copy, Debug)]
    pub struct Move {
        pub id: u64,
        pub pos: DVec3,
        pub yaw: f32,
        pub pitch: f32,
        pub body_yaw: f32,
        pub strode: f32,
        pub stride: f32,
        pub pose: crate::world::Pose,
        pub flags: u8,
        pub frame: u64,
        pub rotation: Option<[f32; 4]>,
        // Counts the times it was put somewhere else (a teleport, a way through an opening):
        // when it changes the entity is there at once, not on its way there.
        pub relocation: u8,
    }
}

/// The longest message a connection takes.
pub const MAX_MESSAGE: usize = 64 << 20;

messages! {
    #[derive(Clone)]
    pub enum ToClient: ClientTag, to_server = false; {
        /// Where to stream and draw the world while the player is still absent.
        session PrepareJoin { dim: u32, pos: DVec3, seed: u64, look: [f32; 2] },
        /// The player has entered the prepared world and can now act.
        session Welcome { player: u64, vel: DVec3, selected: u32, flying: bool },
        /// `edit`: sent again because blocks in it changed (shown whole, at once), not loading.
        /// `frame`: the body it is a cube of, in that body's coordinates; 0 for the world.
        dim Cube { dim: u32, frame: u64, pos: IVec3, cube: Arc<Cube>, edit: bool },
        dim Unload { dim: u32, pos: IVec3 },
        /// Cubes in view that differ from generation (saved, or changed while loaded): the
        /// client does not generate them and waits for them to be sent.
        dim Saved { dim: u32, cubes: Vec<IVec3> },
        /// Area edits of the dimension (`AreaFill::spec`): `all` replaces what the client has,
        /// otherwise they come after it. Clients make them on what they generate.
        dim Edits { dim: u32, specs: Vec<String>, all: bool },
        /// Columns of dimension `dim` that differ from the terrain, for distant terrain (`top`
        /// `u32::MAX` for one that doesn't any more); `all`: every one there is.
        dim LodColumns { dim: u32, all: bool, cols: Vec<LodColumn> },
        /// Of the world, or of body `frame`.
        /// `extras`: what else is in cells, after `changes` (which take it away).
        dim Blocks { dim: u32, frame: u64, changes: Vec<(IVec3, u32)>, extras: Vec<(IVec3, crate::world::placement::CellLayout)> },
        /// What moving bodies' lights give cells of the world besides what is there, for a client
        /// to work out light as the server would: (cell, its light), none taking it away.
        dim BodyGlow { dim: u32, cells: Vec<(IVec3, [u8; 3])> },
        /// The world's light on body `frame`, by its cubes.
        dim BodyLight { dim: u32, frame: u64, lights: Vec<(IVec3, u32)> },
        /// Dry sections of a body's hull, as local half-open box bounds.
        dim BodyAir { dim: u32, frame: u64, boxes: Vec<(IVec3, IVec3)> },
        /// Power of pieces of wire: (cell, face, level), of the world or of body `frame`.
        dim Signals { dim: u32, frame: u64, changes: Vec<(crate::wire::Site, u8, u8)> },
        /// The dimension's time of day, the ticks it ran (what entity effects end by, unlike the time
        /// `/time set` moves), its weather (`registry::WeatherDef` by id) and the ticks a second the
        /// server runs at. The rate is the server's, the same in every `Clock`: a client takes it
        /// whichever dimension the rest is of, so it is right whenever it comes too.
        dim Clock { dim: u32, time: u64, ticks: u64, weather: u32, rate: u32 },
        /// `frame`: the solid body it was put on and the position relative to that body (clients
        /// draw bodies ahead of the server, so only the relative position is right for them).
        session Teleport { dim: u32, pos: DVec3, frame: Option<(u64, DVec3)> },
        /// Entities that came into one of the player's areas in dimension `dim`: around the player
        /// where it is, around the exits of the surfaces near it there and in the dimensions
        /// seen through them. What follows about an entity names the dimension it was told in.
        dim Spawn { dim: u32, list: Vec<EntityView> },
        /// Moves of one server tick (its number: clients time the moves by it, not by when they
        /// arrive). Of the player's own dimension every tick, of another when something moved.
        dim Moves { dim: u32, tick: u64, moves: Vec<Move> },
        /// Entities out of sight, and whether they were killed (they play the death animation).
        dim Despawn { dim: u32, gone: Vec<(u64, bool)> },
        dim BlockViews { dim: u32, changed: Vec<BlockView>, removed: Vec<u64> },
        dim SpaceLanded { dim: u32, frame: u64, destination: u64, cubes: Vec<IVec3> },
        /// Items picked up: (item entity, who took it). They fly to the taker before going.
        dim Taken { dim: u32, taken: Vec<(u64, u64)> },
        /// A use (right click) did something: the arm swings, and dips if the held item was used.
        global Swing { used_item: bool, off_hand: bool },
        /// Everyone online, sent when someone joins or leaves.
        global Players(Vec<PlayerListEntry>),
        /// Own inventory: (slot, stack) for changed slots.
        global Inventory(Vec<(u32, ItemStack)>),
        /// Own synced components: (component id, bytes).
        global Components(Vec<(u32, Vec<u8>)>),
        /// A hit knocks the player back, `away` being flat and of length 1 (`physics::knock`).
        body Knock { push: [f32; 3] },
        /// Velocity change in blocks per tick (a mod's push, a sprinting hit).
        body Velocity { add: [f32; 3] },
        /// A mod set the player's velocity, in blocks per tick.
        body SetVelocity([f32; 3]),
        /// A mod turned the player: yaw and pitch in radians.
        body Look([f32; 2]),
        /// A mod made the player fly or stop.
        body Flying(bool),
        /// A mod put this hotbar slot in the player's hand.
        global Selected(u32),
        /// Mining that block is not allowed (`action::BREAK_BLOCK`).
        world BreakRefused { frame: u64, pos: IVec3 },
        /// Holding the use button started on an item that takes this many ticks, or it ended.
        /// Ticks it takes, and whether in the other hand.
        global Using(Option<(u32, bool)>),


        /// Someone else's arm swings: a hit, a use, mining.
        /// Who, and whether with the other hand.
        dim EntitySwing { dim: u32, id: u64, off: bool },
        /// Who is mining what in dimension `dim`, besides this player.
        dim Cracks { dim: u32, cracks: Vec<Crack> },
        /// A sprinting hit landed, which ends the sprint.
        body StopSprint,
        /// Camera mode `mode` (`u32::MAX`: the player's own again), `locked` till told; the
        /// change over `transition` seconds (NaN: the mode's).
        global Camera { mode: u32, locked: bool, transition: f32, easing: u32 },
        /// `block`: the state it was opened on (0: none), `name`: what it belongs to is called.
        global OpenMenu { kind: u32, window: u32, slots: u32, owner: u64, block: u32, name: String },
        global MenuSlots(Vec<(u32, ItemStack)>),
        /// The held stack and how many of it can go into each menu slot.
        global Cursor { stack: ItemStack, targets: Vec<DragSlot> },
        global CloseMenu,
        session Died,
        /// Formatted by the client in its own language.
        global Show(Shown),
        /// The answer to `ToServer::Command` `id`, for whoever ran it rather than the chat.
        global CommandReply { id: u32, lines: Vec<crate::ui::text::Msg> },
        global Disconnect(String),
        world Gizmos(Vec<GizmoShape>),
        /// Mod channel message (`Host::reg_packet`).
        global Packet { channel: u32, data: Vec<u8> },
        /// Components of other entities and of blocks in dimension `dim`: (owner, component id,
        /// bytes).
        dim SharedComponents { dim: u32, list: Vec<(u64, u32, Vec<u8>)> },
        world Particles(Vec<weft_abi::ParticleBurst>),
        /// The server's values of `SYNCED` settings: (config id, value).
        global Configs(Vec<(u32, f64)>),
        /// Sound events: (event, position, volume, pitch or 0).
        world Sounds(Vec<(u32, Option<DVec3>, f32, f32)>),
        /// Keyframe animations started on entities: (entity, name, looping); empty name = none.
        dim PlayAction { dim: u32, list: Vec<(u64, String, bool)> },
        /// A player's own skin (PNG), for their entity.
        global Skin { entity: u64, skin: Skin },
        /// A player's own model, for their entity.
        global Avatar { entity: u64, avatar: AvatarData },
        /// That player left: what they brought can go.
        global PlayerGone { entity: u64 },
        world ControllerEdit { controller: u64, face: u8, data: Vec<u8> },
        world HelmProfile { mount: u64, controller: u64, data: Vec<u8> },
        world BodyGrab(Option<u64>),
        dim Lightning(Lightning),
        /// Dimension `dim` is seen through surfaces, around these cubes: sent when that begins and
        /// when the cubes change. No centers end it, and the client lets go of all it had of the
        /// dimension. What is in it comes as of the dimension shown: its cubes, its clock, its
        /// entities and blocks, each message naming the dimension.
        dim SurfaceScene { dim: u32, centers: Vec<IVec3> },
        session Transferred { serial:u64, token: u64, dim: u32, pos: DVec3, yaw: f32, pitch: f32, velocity: DVec3, frame: Option<(u64, DVec3)> },
        session TransferDenied { token: u64 },
        /// Additional block-distance views generated on the client, without simulating these chunks.
        dim SurfaceTerrain { views: Vec<(u32, IVec3)>, radius: u32 },
    }
}

messages! {
    #[derive(Clone)]
    pub enum ToServer: ServerTag, to_server = true; {
        /// `key`: the player's public key, their identity across sessions and addresses.
        global Join { name: String, key: String },
        /// The scene is ready and controls can be given to the player.
        global Ready,
        /// `frame`: the body it rides and its position relative to that body as the client shows it
        /// (the client shows bodies behind the server; only the relative position agrees).
        /// `jumped`: it jumped since the last one.
        world Move { pos: DVec3, vel: DVec3, yaw: f32, pitch: f32, on_ground: bool, pose: crate::world::Pose, sprint: bool, flying: bool, jumped: bool, frame: Option<(u64, DVec3)> },
        /// Where the mount the player steers went this tick (its client moves it).
        world MountMove { pos: DVec3, yaw: f32, vel: DVec3, on_ground: bool },
        /// Off what the player rides (`core:dismount`).
        world Dismount,
        /// May it turn on camera mode `mode` (`camera_flags::ASK`)? Answered with `Camera`.
        global Camera(u32),
        /// Started mining this block (`frame` and `part` like `Break`'s).
        world StartBreak { pos: IVec3, part: Part, frame: u64 },
        /// Stopped mining without finishing.
        world StopBreak,
        /// Actions (key ids) that went down and up since the last. What is held is the player's,
        /// kept with its entity wherever that is: a release not taken would leave the key down
        /// there (a bow drawn for good), so it is taken in any world, and ends the use where the
        /// player now is.
        global Keys { down: Vec<u32>, up: Vec<u32> },
        world HelmHeld { mount: u64, controller: u64, held: u64 },
        world ControllerSave { controller: u64, data: Vec<u8> },
        /// The main hand's item goes to the other hand and back.
        global SwapHands,
        /// `frame`: the structure (entity) the block is part of, its position in the structure's
        /// coordinates; 0 for the world. `face`: of its selection that was hit.
        /// `part`: which of what is in the cell; `hit`: where on it, from its corner (`Use`'s).
        world Break { pos: IVec3, part: Part, face: u8, hit: [f32; 3], frame: u64 },
        /// Right click on a block: the block reacts first (chests), otherwise the held item is used or
        /// placed against the clicked face. `frame` like `Break`'s; `look` in world space.
        /// `hit`: where on the block, from its corner. `placed`: the cell the client already
        /// shows the held block in, sent back as it really is whatever happens.
        world Use { pos: IVec3, part: Part, face: u8, look: [f32; 3], hit: [f32; 3], sneak: bool, by_face: bool, frame: u64, placed: Option<IVec3> },
        world UseItem,
        global Select(u32),
        world Attack(u64),
        /// A swing that spends its charge, whatever it hit, sent after any `Attack` of that swing.
        world Swing,
        world Interact(u64),
        global OpenInventory,
        global Click { slot: u32, button: u8, shift: bool },
        /// Apply one batch of exact-count moves to the menu that was open when it was made.
        global MenuMove { window: u32, moves: Vec<weft_abi::ItemMove<u32>> },
        /// Creative inventory: a full stack of this item onto the menu cursor.
        /// Click on a creative entry: 0 left (stack), 1 right (one), `menu::HOTBAR_SWAP + n` a
        /// number key (a stack into that hotbar slot).
        global CreativeTake { item: u32, button: u8 },
        /// Middle click on a block whose item is not in the hotbar: bring it into the selected slot
        /// from the inventory, or in creative make one.
        global Pick { item: u32 },
        /// The cursor stack spread over these slots by dragging (button 0 evenly, 1 one each).
        global Drag { slots: Vec<u32>, button: u8 },
        global CloseMenu,
        world Drop { all: bool },
        global Respawn,
        global Chat(String),
        /// A command run from code (`client_op::RUN_COMMAND`), answered with `CommandReply`.
        global Command { id: u32, line: String },
        global Leave,
        /// Gizmo groups this player shows; the server only sends shapes of these.
        global Gizmos(Vec<String>),
        global Packet { channel: u32, data: Vec<u8> },
        /// The player's skin (PNG, 64 x 64 or 64 x 32).
        global Skin(Skin),
        /// The player's own model.
        global Avatar(AvatarData),
        /// The client's view distance in cubes: what the server announces edited cubes in.
        global View(u32),
        world GrabBody,
        world ReleaseBody,
        world TurnGrab([f32; 2]),
        global WriteSign { window: u32, lines: Vec<String> },
        /// All earlier moves on this ordered connection belonged to the source world.
        global TransferAck { serial: u64 },
        /// The client crossed ahead of the server on the move just sent and waits for a transfer
        /// with this token: one that does not come is answered with `TransferDenied`.
        world TransferExpected { token: u64 },
        world UseThrough { via: u64, dim: u32, frame: u64, pos: IVec3, part: Part, sneak: bool, by_face: bool },
        world AttackThrough { via: u64, dim: u32, target: u64 },
        world MineThrough { via: u64, dim: u32, frame: u64, pos: IVec3, part: Part },
        /// The farthest the client shows anything through a surface, in blocks (its setting
        /// `core:surface_distance`): the server subscribes it to no scene and no dimension for
        /// a surface farther from it. A client that does not say has no limit of its own.
        global SurfaceDistance(u32),
    }
}

pub struct Conn<S, R> {
    tx: Sender<S>,
    rx: Receiver<R>,
    closed: bool,
    transport: Option<iroh::endpoint::Connection>,
}

impl<S: Message, R> Conn<S, R> {
    pub fn new(tx: Sender<S>, rx: Receiver<R>) -> Self {
        Conn { tx, rx, closed: false, transport: None }
    }

    fn with_transport(mut self, transport: iroh::endpoint::Connection) -> Self {
        self.transport = Some(transport);
        self
    }

    pub(crate) fn ping_ms(&self) -> Option<u32> {
        let Some(conn) = &self.transport else { return Some(0) };
        let paths = conn.paths();
        let path = paths.iter().find(|p| p.is_selected())?;
        Some(path.rtt().as_millis().min(u32::MAX as u128) as u32)
    }

    pub fn send(&mut self, m: S) {
        crate::diag::net_message(S::TO_SERVER, m.kind(), 1, 0);
        if self.tx.send(m).is_err() {
            self.closed = true;
        }
    }

    pub fn recv(&mut self) -> Option<R> {
        match self.rx.try_recv() {
            Ok(m) => Some(m),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.closed = true;
                None
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub(crate) fn close(&mut self) {
        self.closed = true;
    }
}

pub type ClientConn = Conn<ToServer, ToClient>;
pub type ServerConn = Conn<ToClient, ToServer>;

pub fn local_pair() -> (ClientConn, ServerConn) {
    let (to_server_tx, to_server_rx) = unbounded();
    let (to_client_tx, to_client_rx) = unbounded();
    (Conn::new(to_server_tx, to_client_rx), Conn::new(to_client_tx, to_server_rx))
}
