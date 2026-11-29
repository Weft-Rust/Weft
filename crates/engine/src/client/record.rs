//! A world as one camera sees it, recorded and then played into the camera's target.

use glam::Mat4;
use rustc_hash::FxHashMap;
use weft_render::{Backend, Cmd, CommandList, FrameInfo, Target, TextureId};

use super::entity_render::{ActorView, Crack, Hand};
use super::remote_scene::RemoteScene;
use super::sun_shadow::SunFit;
use super::surface_plan::VisibleSurface;
use super::view_state::ViewState;
use super::world::ClientWorld;
use super::world_render::{Camera, Occlusion, TerrainView};
use super::{ClientBlock, ClientEntity};
use crate::gpu_layout::{GpuBox, Scene};
use crate::physics::{Hit, Transform};
use crate::world::placement::Part;

/// The parts of recording a world from a camera (`Client::record_world`). A camera names the
/// ones it has: what it lacks is a stage left out, not a call that happens to be missing.
#[derive(Clone, Copy)]
pub struct Stages(u16);

impl Stages {
    /// Cubes and distant terrain, what is opaque of them and what is translucent.
    pub const TERRAIN: Self = Self(1 << 0);
    /// The moving structures among the terrain.
    pub const STRUCTURES: Self = Self(1 << 1);
    /// What the terrain and the actors cast on the sun's maps. It goes by what `TERRAIN` left.
    pub const SUN_CAST: Self = Self(1 << 2);
    /// Wire on the blocks of the dimension the player is in, and on the structures drawn.
    pub const WIRES: Self = Self(1 << 3);
    /// The sky and the clouds.
    pub const SKY: Self = Self(1 << 4);
    pub const WAKE: Self = Self(1 << 5);
    pub const ACTORS: Self = Self(1 << 6);
    pub const PARTICLES: Self = Self(1 << 7);
    pub const PRECIPITATION: Self = Self(1 << 8);
    /// What the environment lays over the screen. Its entries are made with the sky's.
    pub const OVERLAY: Self = Self(1 << 9);
    /// What shows through the surfaces the camera sees: each a world recorded in its turn, into
    /// the solid part of this one or into a picture put there (`Client::draw_surfaces`).
    pub const VIEWS: Self = Self(1 << 10);
    /// The halves of a body an opening cuts, drawn where each of them is.
    pub const BODY_SECTIONS: Self = Self(1 << 11);
    /// The sun's maps another camera cast this frame, read where they reach. For a camera
    /// that casts none: the one that has `SUN_CAST` reads its own.
    pub const SUN_LENT: Self = Self(1 << 12);
    /// The air between the camera and the solid world, laid over that once it is drawn: it
    /// reads the depth the solid world left, and so needs the two passes of a picture of the
    /// camera's own (`Picture::Own`). With `SKY`.
    pub const AIR: Self = Self(1 << 13);

    /// All of them: the camera the player looks through.
    pub const MAIN: Self = Self(
        Self::TERRAIN.0
            | Self::STRUCTURES.0
            | Self::SUN_CAST.0
            | Self::WIRES.0
            | Self::SKY.0
            | Self::AIR.0
            | Self::WAKE.0
            | Self::ACTORS.0
            | Self::PARTICLES.0
            | Self::PRECIPITATION.0
            | Self::OVERLAY.0
            | Self::VIEWS.0
            | Self::BODY_SECTIONS.0,
    );

    /// These and `more`.
    pub const fn with(self, more: Self) -> Self {
        Self(self.0 | more.0)
    }

    /// These but `less`.
    pub const fn without(self, less: Self) -> Self {
        Self(self.0 & !less.0)
    }

    /// Whether any of `stage` is among these.
    pub fn has(self, stage: Self) -> bool {
        self.0 & stage.0 != 0
    }
}

/// The dimension a camera's world is of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shown {
    /// The one the player is in: the client simulates it.
    Here,
    /// A scene elsewhere, by its dimension: the server sends its cubes and actors, and no more.
    Scene(u32),
}

impl Shown {
    /// What only the dimension the player is in has: wakes and particles are simulated there
    /// alone. The structures that move are told of in a scene as they are there, and drawn
    /// from the same meshes, the wire on them too; the wire on a scene's own blocks is not
    /// drawn (`Wires::draw`).
    const HERE_ONLY: Stages = Stages::WAKE.with(Stages::PARTICLES);

    /// Of `asked`, the stages a world of this dimension can be recorded with.
    pub fn stages(self, asked: Stages) -> Stages {
        match self {
            Shown::Here => asked,
            Shown::Scene(_) => asked.without(Self::HERE_ONLY),
        }
    }

    /// Its world and the entities in it, of the client's own (`here`, `entities`) and the
    /// scenes it holds. None once the scene is gone.
    pub fn world<'a>(
        self,
        here: &'a ClientWorld,
        entities: &'a FxHashMap<u64, ClientEntity>,
        scenes: &'a FxHashMap<u32, RemoteScene>,
    ) -> Option<(&'a ClientWorld, &'a FxHashMap<u64, ClientEntity>)> {
        match self {
            Shown::Here => Some((here, entities)),
            Shown::Scene(dim) => scenes
                .get(&dim)
                .map(|scene| (&scene.world, &scene.entities)),
        }
    }

    /// The blocks of its world the server told of one by one (those with parts that move, those
    /// that hold a surface), of the client's own (`here`) and the scenes it holds.
    pub fn blocks<'a>(
        self,
        here: &'a FxHashMap<u64, ClientBlock>,
        scenes: &'a FxHashMap<u32, RemoteScene>,
    ) -> Option<&'a FxHashMap<u64, ClientBlock>> {
        match self {
            Shown::Here => Some(here),
            Shown::Scene(dim) => scenes.get(&dim).map(|scene| &scene.showing_blocks),
        }
    }
}

/// The structures among `entities` and where each is drawn at tick `at`: what a camera on their
/// dimension draws of them (`Stages::STRUCTURES`).
pub fn structures(entities: &FxHashMap<u64, ClientEntity>, at: f64) -> Vec<(u64, Transform)> {
    entities
        .iter()
        .filter(|(_, e)| e.structure.is_some())
        .map(|(&id, e)| (id, e.place_at(at)))
        .collect()
}

/// What the player's own look at the world adds to it: the hand, what is aimed at, where a block
/// would go, the cracks of mining and the text of signs, laid out for this camera. Gizmos go
/// with them.
#[derive(Default)]
pub(super) struct Marks<'a> {
    pub hand: Option<Hand>,
    pub target: Option<(Hit, Transform)>,
    pub placement: Option<(glam::IVec3, Part)>,
    pub cracks: Vec<Crack>,
    pub signs: &'a [GpuBox],
    pub gizmos: bool,
}

/// What the air is like around a camera: how far one sees, the colors of the fog and the sky,
/// how much of each thing in the sky shows.
pub(super) struct Air {
    pub values: weft_abi::environment::EnvironmentValues,
    pub sky: FxHashMap<String, f32>,
}

/// One camera's look at a world: what `Client::record_world` records.
pub(super) struct WorldView<'a> {
    pub shown: Shown,
    pub lens: &'a Lens,
    /// What the renderers keep for this camera.
    pub state: &'a mut ViewState,
    /// What its passes go by. The fields of the clouds and the air are set recording it.
    pub scene: Scene,
    /// The air around a camera that is not the player's eye. Without one it is the client's
    /// own (`Client::environment`), which goes by where the player is and what they wear.
    pub air: Option<Air>,
    /// The sun's maps: fitted around this camera, which then casts into them (`SUN_CAST`), or
    /// only the samples of another camera's for it to read (`SUN_LENT`).
    pub sun: SunFit,
    pub stages: Stages,
    pub marks: Option<Marks<'a>>,
    /// The player's body as the camera that is their eye posed it this frame, for a camera
    /// that is not: it draws the halves an opening cuts from there (`BODY_SECTIONS`). Without
    /// one the camera is the eye, and what it posed is in its own state.
    pub posed: Option<&'a ActorView>,
    /// The surfaces the camera sees and what each shows, for `Stages::VIEWS`.
    pub views: Vec<VisibleSurface>,
}

/// A camera and the projection its world is drawn by. What draws and what culls take the
/// projection from here, so they cannot come to differ.
pub struct Lens {
    pub cam: Camera,
    pub projection: Mat4,
    /// From the world about the camera to the clip, for leaving out actors that are not in the
    /// picture: `projection` after the camera's view, or narrower where the picture shows through
    /// a window (a view through a surface).
    pub culling: Mat4,
}

impl Lens {
    /// The camera's own projection, onto a picture of `frame`'s shape.
    pub fn of(cam: Camera, frame: &FrameInfo) -> Lens {
        let aspect = frame.width as f32 / frame.height.max(1) as f32;
        let projection = cam.proj(aspect);
        Lens { cam, projection, culling: projection * cam.view() }
    }
}

/// What a camera's world is drawn into.
#[derive(Clone, Copy)]
pub enum Picture {
    /// A picture and a depth of the camera's own: the world is drawn in two passes of them.
    Own { color: Target, depth: TextureId },
    /// The pass open around it: the picture of the view this one is seen in, where the stencil
    /// lets it through. No pass begins or ends, and no depth is taken between the two parts.
    Inline,
}

/// Where a camera's world is drawn: the picture and how big that is.
pub struct ViewTarget {
    pub picture: Picture,
    pub size: [u32; 2],
    /// The part of the picture the world is drawn to, where that is not all of it.
    pub scissor: Option<Cmd>,
    /// Whether its passes are told apart in the GPU's times (`Cmd::Mark`): those of the frame.
    pub timed: bool,
}

/// A camera's world as recorded, for `play` to put in its two passes. The lists are emptied
/// there and kept, so a frame's commands go where the last frame's were.
#[derive(Default)]
pub struct Recorded {
    /// What the picture is cleared to.
    pub clear: [f32; 4],
    /// The solid world.
    pub opaque: CommandList,
    /// What fills the caches of the air. It reads the solid world's depth, and so runs between
    /// the passes, once that is copied.
    pub air: CommandList,
    /// What is drawn over the solid world once its depth has been taken: the sky, clouds,
    /// translucent things, particles, weather and the hand, none of which hide what is behind
    /// them for good.
    pub over: CommandList,
    /// The air reads the depth's copy: it is taken even when occlusion culling has no use for it.
    pub wants_depth: bool,
}

/// A camera's world into `target`: the two passes of a picture of its own, and between them
/// the copy of the depth the first one left; or its two parts one after the other into the pass
/// open around it (`Picture::Inline`).
/// `depth`: what copies the depth, and the camera's state that keeps the copy (for the air,
/// and for its next frame's culling where it culls by that); without one (no world is shown)
/// none is taken.
pub fn play(
    list: &mut CommandList,
    gpu: &mut dyn Backend,
    depth: Option<(&Occlusion, &mut TerrainView)>,
    target: &ViewTarget,
    recorded: &mut Recorded,
) {
    let Picture::Own { color, depth: depth_target } = target.picture else {
        list.cmds.extend(target.scissor);
        list.append(&mut recorded.opaque);
        list.append(&mut recorded.over);
        return;
    };
    list.push(Cmd::BeginPass { color: Some((color, Some(recorded.clear))), depth: Some((depth_target, Some(0.0))) });
    list.cmds.extend(target.scissor);
    list.append(&mut recorded.opaque);
    list.push(Cmd::EndPass);
    if target.timed {
        // Between passes: a tiled GPU (phones) draws a pass all at once, so a mark inside one
        // tells nothing there.
        list.push(Cmd::Mark);
    }
    // The solid world's depth: clouds and the hand would hide chunks behind them in the next frame.
    if let Some((occlusion, state)) = depth {
        occlusion.take_depth(state, gpu, list, depth_target, target.size, recorded.wants_depth);
    }
    list.append(&mut recorded.air);
    if !recorded.over.cmds.is_empty() {
        list.push(Cmd::BeginPass { color: Some((color, None)), depth: Some((depth_target, None)) });
        list.cmds.extend(target.scissor);
        list.append(&mut recorded.over);
        list.push(Cmd::EndPass);
    }
}
