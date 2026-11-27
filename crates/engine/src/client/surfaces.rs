//! What the client keeps for the surfaces it shows: the scenes behind them, their views, what is
//! aimed at through them and the light they carry.

use super::*;

pub(crate) struct Surfaces {
    pub(super) scenes: FxHashMap<u32, remote_scene::RemoteScene>,
    pub(crate) frame: u64,
    pub(super) renderer: surface_render::SurfaceRenderer,
    /// The sun's maps of the main camera this frame, for the views that look at its dimension.
    pub(super) sun: Option<surface_render::MainSun>,
    pub(super) target: Option<(crate::opening::Target, Hit)>,
    pub(super) mining: Option<crate::opening::Target>,
    pub(super) actor: Option<(u64, u32, u64)>,
    pub(super) lods: surface_lod::SurfaceLods,
    pub(super) sections: actor_sections::Sections,
    /// Openings that carry light, as last seen, and the seams they make in each dimension.
    pub(super) links: Vec<crate::world::seam::Link>,
    /// Daylight of each dimension shown, for the sky it gives others (Scene::guest), and
    /// what that sky was last worked out for.
    pub(super) climates: [[f32; 4]; surface_light::SKIES],
    pub(super) shown: Vec<(u32, usize)>,
    pub(super) seams: FxHashMap<u32, std::sync::Arc<crate::world::seam::Seams>>,
    pub(super) views: FxHashMap<u64, weft_abi::SurfaceView>,
}
