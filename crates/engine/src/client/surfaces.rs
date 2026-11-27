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
    pub(super) seams: FxHashMap<crate::world::seam::Grid, std::sync::Arc<crate::world::seam::Seams>>,
    /// The rectangles of the dimension shown as their holders say them: each in the grid of its
    /// holder (the world's, or of the structure a block is part of).
    pub(super) views: FxHashMap<u64, weft_abi::SurfaceView>,
    /// The same in the world, where the structures are drawn this frame (`Client::place_surfaces`).
    pub(super) placed: FxHashMap<u64, weft_abi::SurfaceView>,
    /// Of those held on a structure: its frame, and where it is drawn this frame.
    pub(super) framed: FxHashMap<u64, (u64, physics::Transform)>,
}

impl Client {
    /// Puts the surfaces of the dimension shown where their holders are drawn this frame: once
    /// before anything looks at them in the world (the aim, the cameras, the cut models), all
    /// with the pose the structures themselves are drawn at (`frame_place`).
    pub(super) fn place_surfaces(&mut self) {
        let mut placed = std::mem::take(&mut self.surfaces.placed);
        let mut framed = std::mem::take(&mut self.surfaces.framed);
        placed.clear();
        framed.clear();
        for (&id, &view) in &self.surfaces.views {
            let frame = self
                .here
                .showing_blocks
                .get(&id)
                .map_or(0, |block| block.view.frame);
            if frame == 0 {
                placed.insert(id, view);
            } else if self.here.entities.contains_key(&frame) {
                let place = self.frame_place(frame);
                placed.insert(id, crate::opening::placed(view, place));
                framed.insert(id, (frame, place));
            }
        }
        self.surfaces.placed = placed;
        self.surfaces.framed = framed;
    }

    /// Where the grid of `frame` in dimension `dim` is drawn this frame, when the client has it:
    /// a scene elsewhere is sent no structures.
    pub(super) fn frame_drawn(&self, dim: u32, frame: u64) -> Option<physics::Transform> {
        if frame == 0 {
            return Some(physics::Transform::default());
        }
        (dim == self.here.world.dim && self.here.entities.contains_key(&frame)).then(|| self.frame_place(frame))
    }

    /// The surface `holder` of dimension `dim` holds as an opening for a reader of `through`, in
    /// the world as it is drawn this frame.
    pub(super) fn opening(&self, dim: u32, holder: u64, through: u32) -> Option<crate::opening::Opening> {
        let c = content();
        let key = c.ids.surface_link?;
        let (view, here, components) = if dim == self.here.world.dim {
            self.surfaces.placed.get(&holder)?;
            let here = self
                .surfaces
                .framed
                .get(&holder)
                .map_or_else(Default::default, |f| f.1);
            (*self.surfaces.views.get(&holder)?, here, &self.here.entity_components)
        } else {
            let scene = self.surfaces.scenes.get(&dim)?;
            (*scene.surfaces.get(&holder)?, Default::default(), &scene.entity_components)
        };
        crate::opening::Opening::new(c, view, components.get(&(holder, key))?, through, here, |dim, frame| self.frame_drawn(dim, frame))
    }
}
