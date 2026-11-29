//! What a view through a surface hands `Client::record_world`, which records its world as it
//! does the main camera's: the stages a view has, its scene, the air around its camera and the
//! sun's maps lent to it.

use super::*;

/// What a view through a surface records, of the stages `Client::record_world` names. What a
/// view lacks is a stage left out here, not a call that happens to be missing.
/// The shadows are those of the main camera's maps, where they reach: a view casts none.
/// `Stages::AIR` is added for a view drawn into a target of its own, and
/// `Stages::PRECIPITATION` where something falls around its camera.
/// The structures that move are drawn in a view of any dimension, with the wire on them. The
/// wire on a world's own blocks and the wakes on water are drawn in a view of the dimension
/// the player is in; a scene elsewhere has neither (`Shown::stages`, `Wires::draw`).
/// Left out, and what each waits for:
/// - `PARTICLES`: the simulation leaves their places about the camera it ran for
///   (`Particles::simulate`), and their draw has nothing to move them by for another.
/// - `SUN_CAST`: the maps are fitted around one camera a frame.
/// - `OVERLAY`, and the hand and gizmos among the marks: they are of the player's own eye.
/// - `VIEWS`: the views seen inside a view are planned with it (`SurfacePlan`), not recorded
///   from within it.
pub(super) const VIEW: Stages = Stages::TERRAIN
    .with(Stages::STRUCTURES)
    .with(Stages::WIRES)
    .with(Stages::WAKE)
    .with(Stages::SKY)
    .with(Stages::ACTORS)
    .with(Stages::BODY_SECTIONS)
    .with(Stages::SUN_LENT);

/// The sun's maps the main camera made this frame. They are laid out around it in the world's
/// own coordinates, so another camera in the same dimension reads them moved by the way
/// between the two.
#[derive(Clone, Copy)]
pub(in crate::client) struct MainSun {
    eye: DVec3,
    far: Mat4,
    other: Mat4,
    blend: f32,
    strength: f32,
    pub(super) depth: BufferId,
}

impl MainSun {
    pub(in crate::client) fn of(scene: &Scene, eye: DVec3, depth: BufferId) -> Self {
        Self {
            eye,
            far: Mat4::from_cols_array_2d(&scene.sun_far_view),
            other: Mat4::from_cols_array_2d(&scene.sun_far_other_view),
            blend: scene.sun_far_blend[0],
            strength: scene.sun_grid[3],
            depth,
        }
    }

    /// Sets the maps in `scene`, the scene of a camera at `eye`. The detailed map is left out:
    /// it is fitted around the main camera, and what tells its edge is measured from the camera
    /// that reads it.
    fn lend(&self, scene: &mut Scene, eye: DVec3) {
        let moved = Mat4::from_translation((eye - self.eye).as_vec3());
        scene.sun_far_view = (self.far * moved).to_cols_array_2d();
        scene.sun_far_other_view = (self.other * moved).to_cols_array_2d();
        scene.sun_far_blend = [self.blend, 1.0, 0.0, 0.0];
        scene.sun_grid = (eye - eye.floor())
            .as_vec3()
            .extend(self.strength)
            .to_array();
    }
}

/// What a view's world is recorded by, besides its lens and what its pass keeps.
pub(super) struct ViewScene {
    pub(super) scene: Scene,
    pub(super) air: Air,
    /// The samples of the sun's maps lent to it, where it reads any.
    pub(super) sun_depth: Option<BufferId>,
    /// Whether anything falls around its camera.
    pub(super) falls: bool,
}

impl Client {
    /// The scene of the world `view` shows, as `lens` sees it into a picture `height` pixels
    /// high: under the air around the view's own camera, and with the sun's maps of the main
    /// camera where `stages` has them lent. None once a scene elsewhere has closed.
    pub(super) fn view_scene(
        &mut self,
        view: &VisibleSurface,
        lens: &Lens,
        shown: Shown,
        height: u32,
        stages: Stages,
    ) -> Option<ViewScene> {
        let (world, entities, time, ticks, forced) = match shown {
            Shown::Here => (&self.here.world, &self.here.entities, self.smooth_time(), self.ticks(), self.here.weather_override),
            Shown::Scene(dim) => {
                let remote = self.surfaces.scenes.get(&dim)?;
                let fraction = remote.clock_received.elapsed().as_secs_f64().min(1.0) * remote.rate as f64;
                let weather = u16::try_from(remote.weather()).ok();
                (&remote.world, &remote.entities, remote.world.time as f64 + fraction, remote.world.ticks, weather)
            }
        };
        let field = crate::weather::WeatherField::new(crate::content::content(), world.dim, self.seed, ticks as f64, forced);
        let weather = u32::from(field.at_pos(view.camera.pos));
        // The liquid its camera is in is one of the world it shows, or of a structure there:
        // those move by the same ticks in every dimension.
        let liquids = crate::client::world::LiquidSampler { world, entities, tick: self.anim_tick() };
        let (values, sky) = self
            .environment
            .surface_values(&self.sky, &liquids, time, weather, &view.camera, self.view_radius);
        let mut scene = Self::scene_for(lens, height, world.dim, time, &values, &sky, self.brightness);
        scene.guest = self.surfaces.climates;
        if shown == Shown::Here {
            (scene.lightning_start, scene.lightning_end) = self.here.lightning.lights(view.camera.pos);
        }
        // The world shown, seen from elsewhere: the sun's maps of the main camera cover it too.
        let sun = self
            .surfaces
            .sun
            .filter(|_| shown == Shown::Here && stages.has(Stages::SUN_LENT));
        if let Some(sun) = &sun {
            sun.lend(&mut scene, view.camera.pos);
        }
        // Looking up the columns open to the sky costs a few milliseconds each time. Where nothing
        // falls around the camera there is nothing to look them up for.
        let falls = [(0.0, 0.0), (10.0, 10.0), (-10.0, 10.0), (10.0, -10.0), (-10.0, -10.0)]
            .into_iter()
            .any(|(x, z)| {
                let at = glam::DVec2::new(view.camera.pos.x + x, view.camera.pos.z + z);
                let preset = &crate::content::content().game.weathers[field.at(at) as usize];
                preset.falls() && preset.look.falls > 0.0
            });
        Some(ViewScene { scene, air: Air { values, sky }, sun_depth: sun.map(|sun| sun.depth), falls })
    }

    /// Runs `record` with the camera state of the view's pass `slot` apart from the rest of
    /// the client, as `Client::with_main_view` does with the main camera's: only inside is the
    /// pass's state not in place.
    pub(super) fn with_pass_view<R>(&mut self, slot: usize, record: impl FnOnce(&mut Self, &mut ViewState) -> R) -> R {
        let mut view = std::mem::take(&mut self.surfaces.renderer.passes[slot].view);
        let result = record(self, &mut view);
        self.surfaces.renderer.passes[slot].view = view;
        result
    }
}

#[cfg(test)]
#[path = "../../../tests/support/main_sun.rs"]
mod tests;
