//! A world as one camera sees it, recorded and then played into the camera's target.

use glam::Mat4;
use weft_render::{Backend, Cmd, CommandList, FrameInfo, Target, TextureId};

use super::entity_render::{Crack, Hand};
use super::sun_shadow::SunFit;
use super::surface_plan::VisibleSurface;
use super::view_state::ViewState;
use super::world_render::{Camera, Occlusion, TerrainView};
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
    pub const WIRES: Self = Self(1 << 3);
    /// The sky, the clouds and the air between.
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

    /// All of them: the camera the player looks through.
    pub const MAIN: Self = Self(
        Self::TERRAIN.0
            | Self::STRUCTURES.0
            | Self::SUN_CAST.0
            | Self::WIRES.0
            | Self::SKY.0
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

    pub fn has(self, stage: Self) -> bool {
        self.0 & stage.0 != 0
    }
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
}

/// One camera's look at a world: what `Client::record_world` records.
pub(super) struct WorldView<'a> {
    pub lens: &'a Lens,
    /// What the renderers keep for this camera.
    pub state: &'a mut ViewState,
    /// What its passes go by. The fields of the clouds and the air are set recording it.
    pub scene: Scene,
    pub sun: SunFit,
    pub stages: Stages,
    pub marks: Option<Marks<'a>>,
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

/// Where a camera's world is drawn: the picture, its depth and how big that is.
pub struct ViewTarget {
    pub color: Target,
    pub depth: TextureId,
    pub size: [u32; 2],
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

/// The two passes of a camera's world into `target`, and between them the copy of the depth the
/// first one left. `occlusion` keeps that depth with the camera's state for its next frame's
/// culling; without one (no world is shown) none is taken.
pub fn play(
    list: &mut CommandList,
    gpu: &mut dyn Backend,
    occlusion: Option<(&Occlusion, &mut TerrainView)>,
    target: &ViewTarget,
    recorded: &mut Recorded,
) {
    list.push(Cmd::BeginPass { color: Some((target.color, Some(recorded.clear))), depth: Some((target.depth, Some(0.0))) });
    list.append(&mut recorded.opaque);
    list.push(Cmd::EndPass);
    // Between passes: a tiled GPU (phones) draws a pass all at once, so a mark inside one tells
    // nothing there.
    list.push(Cmd::Mark);
    // The solid world's depth: clouds and the hand would hide chunks behind them in the next frame.
    if let Some((occlusion, state)) = occlusion {
        occlusion.take_depth(state, gpu, list, target.depth, target.size, recorded.wants_depth);
    }
    list.append(&mut recorded.air);
    if !recorded.over.cmds.is_empty() {
        list.push(Cmd::BeginPass { color: Some((target.color, None)), depth: Some((target.depth, None)) });
        list.append(&mut recorded.over);
        list.push(Cmd::EndPass);
    }
}
