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
    /// The surface the player's last physics step went through, and the player as that step
    /// began, until the mods that asked are told (`Client::tell_crossing`).
    pub(super) crossing: Option<(weft_abi::SurfaceCrossed, Box<LocalPlayer>)>,
    /// The player's last step ended on the plane of a surface that tells of crossings: where
    /// the middle of its box was when that step began, and its `relocation` then.
    pub(super) rested: Option<(u64, DVec3)>,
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

    /// The surfaces of the dimension shown whose link asks to be told of crossings, for the
    /// physics step that ends at server tick `at` and took `step_ticks` of them: each with where
    /// its grid stood before the step and after, as the player's own collisions have the bodies.
    fn sensors(&self, at: f64, step_ticks: f64) -> impl Iterator<Item = crate::opening::Sensor> + '_ {
        let key = content().ids.surface_link;
        self.surfaces
            .views
            .iter()
            .filter_map(move |(&holder, &view)| {
                crate::opening::linked(self.here.entity_components.get(&(holder, key?))?, weft_abi::through::SENSOR)?;
                let frame = self
                    .here
                    .showing_blocks
                    .get(&holder)
                    .map_or(0, |block| block.view.frame);
                let (before, now) = if frame == 0 {
                    Default::default()
                } else {
                    let structure = self.here.entities.get(&frame)?;
                    (structure.known(at - step_ticks), structure.known(at))
                };
                Some(crate::opening::Sensor { holder, frame, view, before, now, was: before })
            })
    }

    /// Whether any surface here tells of crossings: the steps are then looked at one by one.
    pub(super) fn senses(&self) -> bool {
        self.sensors(0., 0.).next().is_some()
    }

    /// What the player's physics step from `prev` to where it is went through: the same question
    /// the server asks of the move it is sent, by the same middle of the box. Also where that
    /// step began, when it ended on a plane, to measure the next from.
    pub(super) fn sense_step(&self, at: f64, step_ticks: f64) -> (Option<weft_abi::SurfaceCrossed>, Option<(u64, DVec3)>) {
        let p = &self.player;
        let height = p.dims().height;
        let rested = self
            .surfaces
            .rested
            .filter(|r| r.0 == p.relocation)
            .map(|r| r.1);
        let from = rested.unwrap_or_else(|| crate::opening::middle(p.prev, height));
        let new = crate::opening::middle(p.pos, height);
        let body = crate::opening::Moved { feet: p.pos, velocity: p.vel * f64::from(crate::world::TPS), yaw: p.yaw, pitch: p.pitch };
        let (crossed, rests) = crate::opening::sense(self.sensors(at, step_ticks), self.player_id, |_| from, new, body);
        (crossed, (rests && crossed.is_none()).then_some((p.relocation, from)))
    }

    /// Tells the mods that asked (`Host::reg_client_surface_crossed`) of the surface the last
    /// step went through. One that answers "hold" has the step taken back: the player stands
    /// where the step began, and its next step goes through again.
    pub(super) fn tell_crossing(&mut self) {
        let Some((crossing, start)) = self.surfaces.crossing.take() else { return };
        let relocation = self.player.relocation;
        let mut hold = false;
        for &(owner, callback) in &content().game.client_crossings {
            let mut view = modui::ClientView::movement(self);
            let mut args = weft_abi::ClientCrossingArgs { client: view.raw(), crossing, hold: 0 };
            crate::host::invoke(owner, callback, &mut args);
            hold |= args.hold != 0;
        }
        // Not where a mod put the player elsewhere meanwhile: that is the crossing made.
        if hold && self.player.relocation == relocation {
            let look = (self.player.yaw, self.player.pitch);
            self.player = *start;
            (self.player.yaw, self.player.pitch) = look;
        }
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
