//! What the client keeps for the surfaces it shows: the scenes behind them, their views, what is
//! aimed at through them and the light they carry.

use super::*;

pub(crate) struct Surfaces {
    pub(super) scenes: FxHashMap<u32, remote_scene::RemoteScene>,
    pub(crate) frame: u64,
    pub(super) renderer: surface_render::SurfaceRenderer,
    pub(super) target: Option<(crate::opening::Target, Hit)>,
    pub(super) mining: Option<crate::opening::Target>,
    pub(super) actor: Option<(u64, u32, u64)>,
    pub(super) lods: surface_lod::SurfaceLods,
    pub(super) sections: actor_sections::Sections,
    pub(super) views: FxHashMap<u64, weft_abi::SurfaceView>,
}
