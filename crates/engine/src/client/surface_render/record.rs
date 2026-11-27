//! Records the world one view shows: its terrain, actors and sky.

use super::*;

/// What a view through a surface records, of the stages `Client::record_world` names for the
/// main camera. What a view lacks is a stage left out here, not a call that happens to be
/// missing.
/// The shadows are those of the main camera's maps, where they reach: a view casts none.
pub(super) const SURFACE: Stages = Stages::TERRAIN
    .with(Stages::SKY)
    .with(Stages::ACTORS)
    .with(Stages::BODY_SECTIONS)
    .with(Stages::SUN_LENT)
    .with(Stages::PRECIPITATION);
/// What only `Client::record_world` records, for the main camera: each keeps state for one camera.
const MAIN_ONLY: Stages = Stages::STRUCTURES
    .with(Stages::SUN_CAST)
    .with(Stages::WIRES)
    .with(Stages::WAKE)
    .with(Stages::PARTICLES)
    .with(Stages::OVERLAY)
    .with(Stages::VIEWS);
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

/// One camera's look at a world, and where its commands and buffers go.
pub(super) struct WorldView<'a> {
    /// Its pass, and its place in the frame's plan.
    pub(super) slot: usize,
    pub(super) index: usize,
    pub(super) surface: &'a VisibleSurface,
    pub(super) size: [u32; 2],
    pub(super) scissor: Cmd,
    pub(super) scene_buf: BufferId,
    /// The dimension of a scene elsewhere, or none for the world shown.
    pub(super) foreign: Option<u32>,
    /// When distant terrain stops being made for this frame.
    pub(super) deadline: std::time::Instant,
    pub(super) stages: Stages,
}

impl Client {
    pub(super) fn record_surface_world(
        &mut self,
        gpu: &mut dyn Backend,
        early: &mut CommandList,
        frame: &FrameInfo,
        textures: &crate::client::GameTextures,
        main: &mut ViewState,
        sections: &crate::client::actor_sections::Sections,
        recorded: WorldView<'_>,
    ) -> Option<([f32; 4], CommandList, CommandList)> {
        let WorldView { slot, index, surface: view, size, scissor, scene_buf, foreign, deadline, stages } = recorded;
        debug_assert!(!stages.has(MAIN_ONLY), "a stage this path cannot record");
        let body_tick = self.anim_tick();
        let (world, entities, time, ticks, weather, generation, me) = if let Some(dim) = foreign {
            let remote = self.surfaces.scenes.get(&dim)?;
            let fraction = remote.clock_received.elapsed().as_secs_f64().min(1.0) * remote.rate as f64;
            (
                &remote.world,
                &remote.entities,
                remote.world.time as f64 + fraction,
                remote.world.ticks,
                remote.weather(),
                remote.generation,
                None,
            )
        } else {
            (&self.here.world, &self.here.entities, self.smooth_time(), self.ticks(), self.weather_id as u32, 0, Some(&self.me))
        };
        log::trace!(target: "surface_trace", "frame={} event=draw path={:?} main_dim={} target_dim={} generation={generation}",
                self.surfaces.frame, view.path, self.here.world.dim, view.dimension);
        let forced = if foreign.is_some() { u16::try_from(weather).ok() } else { self.here.weather_override };
        let weather_field = crate::weather::WeatherField::new(crate::content::content(), world.dim, self.seed, ticks as f64, forced);
        let weather = u32::from(weather_field.at_pos(view.camera.pos));
        let (environment, sky) = self
            .environment
            .surface_values(world, time, weather, &view.camera, self.view_radius);
        let lens = view.lens();
        let mut scene = Self::scene_for(&lens, frame.height, world.dim, time, &environment, &sky, self.brightness);
        scene.guest = self.surfaces.climates;
        // The world shown, seen from elsewhere: the sun's maps of the main camera cover it too.
        let sun = self
            .surfaces
            .sun
            .filter(|_| foreign.is_none() && stages.has(Stages::SUN_LENT));
        if let Some(sun) = &sun {
            sun.lend(&mut scene, view.camera.pos);
        }
        let primary = self.render_camera();
        let optical_eye = DVec3::from_array(primary.view_pose().eye);
        let first_person = self.camera_has(crate::tag_bits::camera::HAND);
        let mut body_halves = Vec::new();
        let mut use_body = |half: crate::client::actor_sections::Half| {
            let matches_eye = first_person
                && half
                    .map_point(self.me.pos, optical_eye)
                    .distance_squared(view.camera.pos)
                    < 1e-8;
            if main.actors.has_crossing_body() {
                body_halves.push((half, matches_eye));
                true
            } else {
                matches_eye
            }
        };
        let me = me.filter(|_| {
            !sections
                .source(world.dim, self.player_id)
                .is_some_and(&mut use_body)
        });
        let mut guests =
            sections.guests(world.dim, self.here.world.dim, self.player_id, &self.me, &self.here.entities, &self.surfaces.scenes);
        guests.retain(|&(id, _, half)| id != self.player_id || !use_body(half));
        let pass = &mut self.surfaces.renderer.passes[slot];
        let mut opaque = CommandList::default();
        opaque.push(scissor);

        let mut translucent = CommandList::default();
        // The view's own distant terrain, or the main camera's while it has none.
        let lod = if stages.has(Stages::TERRAIN) {
            self.surfaces.lods.prepare(
                gpu,
                &mut self.render,
                &self.lod,
                &main.terrain.lod,
                textures,
                world,
                self.seed,
                &view.path,
                generation,
                &view.camera,
                frame,
                early,
                self.gpu_terrain.far_lod_pipeline,
                view.aspect,
                self.view_radius,
                deadline,
            )
        } else {
            None
        };
        if stages.has(Stages::TERRAIN) {
            self.render.draw_surface_terrain(
                gpu,
                &mut opaque,
                &mut translucent,
                &mut pass.terrain,
                &main.terrain,
                lod.unwrap_or(&main.terrain.lod),
                frame.slot,
                scene_buf,
                &view.camera,
                self.view_radius,
                foreign,
                lens.culling,
            );
        }

        let offscreen = FrameInfo { width: size[0], height: size[1], slot: frame.slot };

        // Poses and animation state belong to this scene. Entity IDs and coordinates from a
        // different dimension must never reach the primary pass.
        if pass.source != Some((world.dim, generation)) {
            pass.forget_actors();
            pass.source = Some((world.dim, generation));
        }
        // The blocks that move are the world's own: a scene elsewhere sends none.
        let mut none = rustc_hash::FxHashMap::default();
        let blocks = if foreign.is_some() { &mut none } else { &mut self.here.showing_blocks };
        let selection = self
            .surfaces
            .target
            .filter(|(t, _)| !self.hide_gui && t.dim == world.dim && view.path.as_slice() == [(self.here.world.dim, t.via)])
            .map(|(_, hit)| (hit, crate::physics::Transform::default()));
        if stages.has(Stages::ACTORS)
            && (selection.is_some()
                || !entities.is_empty()
                || !blocks.is_empty()
                || !guests.is_empty()
                || me.is_some_and(|e| e.pos.distance_squared(view.camera.pos) < 160.0 * 160.0))
        {
            pass.actors.next_frame();
            self.entity_render.draw(
                &mut pass.actors,
                gpu,
                &mut opaque,
                &offscreen,
                &lens,
                crate::client::actor_sections::ViewActors {
                    sections,
                    dimension: world.dim,
                    guests: &guests,
                    sun_depth: sun.map(|sun| sun.depth),
                },
                ticks,
                entities,
                blocks,
                body_tick,
                me,
                None,
                textures,
                &|p| world.light_shown_at(p),
                &|p| world.biome_at(p),
                &scene,
                scene_buf,
                selection,
                None,
                &[],
                &[],
                &[],
                // The text of signs is laid out for the main camera alone.
                &[],
                &mut translucent,
                None,
                false,
            );
        }
        if stages.has(Stages::BODY_SECTIONS) {
            // The body is the one the main camera's draw posed: this view's own draws none.
            self.entity_render.draw_section_images(
                &main.actors,
                gpu,
                &mut opaque,
                &mut pass.body,
                frame.slot,
                scene_buf,
                textures.glow_buffer(),
                sections,
                &body_halves,
                self.me.pos,
                primary.pos,
                view.camera.pos,
                &|p| world.light_shown_at(p),
            );
        }
        let sky_frame = FrameInfo { slot: (index + 1) * gpu.frames_in_flight() + frame.slot, ..offscreen };
        let empty_lightning = crate::client::lightning::LightningEffects::default();
        let lightning = if world.dim == self.here.world.dim { &self.here.lightning } else { &empty_lightning };
        (scene.lightning_start, scene.lightning_end) = lightning.lights(view.camera.pos);
        if stages.has(Stages::SKY) {
            // The air's caches and the frame's buffers are the main camera's still: this view
            // draws with them, its buffers at slots of its own (`sky_frame`).
            // The sky's rays are laid out from the near plane, and a plane tilted to the camera's
            // axis bends them: it is drawn by the camera's projection with nothing clipped off.
            scene.cloud = self
                .sky
                .draw(
                    &mut main.sky,
                    gpu,
                    &mut opaque,
                    &sky_frame,
                    &Lens::of(view.camera, &sky_frame),
                    scene_buf,
                    None,
                    world,
                    time,
                    weather_field,
                    false,
                    scene.cloud_lod[1].min(environment.cloud_fog_end),
                    view.camera.pos.y,
                    &environment,
                    lightning,
                    &sky,
                    &[],
                    false,
                )
                .0;
        }
        // Looking up the columns open to the sky costs a few milliseconds each time. Where nothing
        // falls around the camera there is nothing to look them up for.
        let falls = [(0.0, 0.0), (10.0, 10.0), (-10.0, 10.0), (10.0, -10.0), (-10.0, -10.0)]
            .into_iter()
            .any(|(x, z)| {
                let at = glam::DVec2::new(view.camera.pos.x + x, view.camera.pos.z + z);
                let preset = &crate::content::content().game.weathers[weather_field.at(at) as usize];
                preset.falls() && preset.look.falls > 0.0
            });
        if stages.has(Stages::PRECIPITATION) && falls {
            // The view's projection ends at the plane of its opening, and with it what falls
            // between the camera and that plane.
            let (dt, weather_ticks) = (self.frame_dt, time - world.time as f64 + ticks as f64);
            self.weather_render.draw(
                &mut pass.weather,
                gpu,
                &mut translucent,
                &offscreen,
                &view.camera,
                scene_buf,
                world,
                weather_field,
                weather_ticks,
                dt,
            );
        }
        gpu.mapped(scene_buf)[..size_of::<Scene>()].copy_from_slice(bytemuck::bytes_of(&scene));
        Some((scene.fog_color, opaque, translucent))
    }
}

#[cfg(test)]
#[path = "../../../tests/support/main_sun.rs"]
mod tests;
