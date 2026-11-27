//! What the server said and what the terrain thread finished, taken once a frame.

use super::dim_stream::{Beside, Timeline};
use super::*;
use crate::net::codec::Wire;

impl Client {
    pub(super) fn receive(&mut self) {
        // World messages go to the terrain thread, all of a frame together.
        let mut fwd = Vec::new();
        while let Some(msg) = self.conn.recv() {
            self.receive_message(msg, &mut fwd);
        }
        self.expire_prediction(&mut fwd);
        let paused_source = self.prediction_source();
        for (&dim, scene) in &mut self.surfaces.scenes {
            if Some(dim) != paused_source {
                scene.take_terrain();
            }
        }
        self.flush_terrain(&mut fwd);
        if !self.foreign_prediction() {
            self.take_terrain();
        }
        if self.conn.is_closed() && self.disconnected.is_none() {
            self.disconnected = Some("connection lost".into());
        }
        for pos in std::mem::take(&mut self.here.world.removed) {
            self.render.remove((0, pos));
        }
    }

    pub(super) fn flush_terrain(&self, fwd: &mut Vec<terrain::In>) {
        if !fwd.is_empty() {
            let _ = self
                .here
                .terrain
                .tx
                .send(terrain::In::Many(std::mem::take(fwd)));
        }
    }

    pub(super) fn receive_message(&mut self, msg: ToClient, fwd: &mut Vec<terrain::In>) {
        let Some(msg) = self.transfer_message(msg, fwd) else { return };
        if let ToClient::SurfaceTerrain { views, radius } = msg {
            let radius = radius.min(self.view_radius.clamp(0, 64) as u32) as i32;
            let centers = |dim| {
                views
                    .iter()
                    .take(crate::net::MAX_SCENE_VIEWS)
                    .filter_map(move |&(id, center)| {
                        (id == dim
                            && center
                                .to_array()
                                .iter()
                                .all(|v| v.unsigned_abs() < (i32::MAX / 16 - 128) as u32))
                        .then_some(center)
                    })
                    .collect::<Vec<_>>()
            };
            // A confirmed transfer may replay this message before the next camera update.
            // Install its new primary footprint while the previous observers still own their cubes.
            let center = crate::world::cube_of(self.player.pos.floor().as_ivec3());
            self.here.terrain_view = (center, self.view_radius);
            fwd.push(terrain::In::Focus { center, radius: self.view_radius });
            fwd.push(terrain::In::Areas { centers: centers(self.here.world.dim), radius });
            for (&id, scene) in &self.surfaces.scenes {
                scene.observe(centers(id), radius);
            }
            return;
        }
        if let ToClient::LodColumns { dim, all, cols } = msg {
            self.receive_lod_columns(dim, all, &cols);
            return;
        }
        let Some(msg) = self.take_own(msg) else { return };
        let at = self.timeline();
        let Some(msg) = remote_scene::route(
            &mut self.surfaces.scenes,
            self.here.world.dim,
            msg,
            self.seed,
            &self.here.terrain,
            &mut self.entity_render.changed_items,
            &at,
        ) else {
            return;
        };
        let Some(msg) = self.tell_here(msg, &at, fwd) else { return };
        match msg {
            ToClient::BodyGrab(body) => {
                self.grabbed_body = body;
                self.grab_turn = glam::Vec2::ZERO;
            }
            ToClient::ControllerEdit { controller, face, data } => {
                if let Some(settings) = crate::controller::Settings::from_bytes(&data) {
                    self.controller_edit = Some((controller, face, settings));
                    self.events.push(ClientEvent::ControllerEdit);
                }
            }
            ToClient::HelmProfile { mount, controller, data } => {
                self.helm_pilot = match crate::controller::Settings::from_bytes(&data) {
                    Some(crate::controller::Settings::Helm(profile)) => {
                        Some(crate::controller::Pilot { mount, controller, profile, held: u64::MAX, pulses: 0 })
                    }
                    _ => None,
                };
            }
            ToClient::PrepareJoin { dim, pos, seed, look } => {
                self.preparing_since = Some(Instant::now());
                (self.player.yaw, self.player.pitch) = (look[0], look[1]);
                self.player.pos = pos;
                self.player.prev = pos;
                self.seed = seed;
                self.forget_surroundings();
                self.clear_drawn();
                self.here.reset_terrain(dim, seed, fwd);
            }
            ToClient::Welcome { player, vel, selected, flying } => {
                self.player_id = player;
                self.player.vel = vel;
                self.player.flying = flying;
                self.selected = selected as usize;
                self.tick_accum = 0.0;
                self.joined = true;
            }
            // Of a body, `tell_here` took them.
            ToClient::Cube { dim, frame: 0, pos, cube, edit } if dim == self.here.world.dim => {
                fwd.push(terrain::In::Cube { pos, cube, edit });
            }
            ToClient::Unload { dim, pos } if dim == self.here.world.dim => {
                self.wires.cube_gone(0, pos);
                fwd.push(terrain::In::Unload(pos));
            }
            ToClient::Blocks { dim, frame: 0, changes, extras } if dim == self.here.world.dim => {
                fwd.push(terrain::In::Blocks(changes, extras));
            }
            ToClient::Saved { dim, cubes } if dim == self.here.world.dim => fwd.push(terrain::In::Saved(cubes)),
            ToClient::Edits { dim, specs, all } if dim == self.here.world.dim => {
                // During a prediction the worker here is the destination's: it takes them, or
                // cubes it makes after a rollback would never have had them.
                let edits = self.here.world.set_area_edits(all, specs);
                fwd.push(terrain::In::Edits { edits, all });
            }
            // Of the world shown, and of a body in any dimension held: the wire on bodies is
            // kept under their entities.
            ToClient::Signals { dim, frame, changes }
                if dim == self.here.world.dim
                    || frame != 0
                        && self
                            .surfaces
                            .scenes
                            .get(&dim)
                            .is_some_and(|scene| scene.has_structure(frame)) =>
            {
                self.wires.power_changed(frame, &changes)
            }
            ToClient::BodyGlow { dim, cells } if dim == self.here.world.dim => self.here.world.body_glow_changed(cells),
            // Of a dimension seen through a surface, `route` took the rest.
            ToClient::Clock { dim, time, ticks, weather, rate } => {
                let rate = rate.max(1) as f64;
                if dim == self.here.world.dim {
                    self.here.visual_clock.synchronize(dim, time, ticks, rate);
                    self.here.world.time = time;
                    self.here.world.ticks = ticks;
                    self.here.since_time = 0.0;
                    self.here.weather_override = u16::try_from(weather)
                        .ok()
                        .filter(|&id| (id as usize) < content().game.weathers.len());
                }
                self.tick_rate = rate;
            }
            ToClient::Teleport { dim, pos, frame } => self.teleported(dim, pos, frame, fwd),
            ToClient::Swing { used_item, off_hand } => {
                self.swing_arm();
                self.hand_swing_off = off_hand;
                if used_item && !off_hand && !self.held().is_empty() {
                    self.hand_height = 0.0;
                }
            }
            ToClient::Players(entries) => {
                self.players = entries.iter().map(|p| p.name.clone()).collect();
                self.player_list = entries;
                self.player_list_revision = self.player_list_revision.wrapping_add(1);
            }
            ToClient::Inventory(slots) => {
                for (i, s) in slots {
                    if let Some(dst) = self.inventory.get_mut(i as usize) {
                        *dst = s;
                    }
                }
            }
            ToClient::Components(list) => {
                for (k, v) in list {
                    self.engine_field(k, &v);
                    self.components.insert(k, v);
                }
            }
            ToClient::OpenMenu { kind, window, slots, owner, block, name } => {
                self.drag = None;
                self.menu = Some(ClientMenu {
                    kind,
                    window,
                    owner,
                    block,
                    name,
                    slots: vec![ItemStack::EMPTY; slots as usize],
                    cursor: ItemStack::EMPTY,
                    drag_targets: Vec::new(),
                });
                self.events.push(ClientEvent::OpenMenu);
            }
            ToClient::MenuSlots(list) => {
                if let Some(m) = &mut self.menu {
                    for (i, s) in list {
                        if let Some(dst) = m.slots.get_mut(i as usize) {
                            *dst = s;
                        }
                    }
                }
            }
            ToClient::Cursor { stack, targets } => {
                if let Some(m) = &mut self.menu {
                    m.cursor = stack;
                    m.drag_targets = targets;
                }
            }
            ToClient::CloseMenu => {
                self.menu = None;
                self.drag = None;
                self.sweep.clear();
                self.picking.clear();
                self.events.push(ClientEvent::CloseMenu);
            }
            ToClient::BreakRefused { frame, pos } => {
                self.refused_break = Some((frame, pos));
                if self
                    .breaking
                    .is_some_and(|(f, p, _)| (f, p) == (frame, pos))
                {
                    self.breaking = None;
                }
            }
            ToClient::Using(ticks) => {
                self.using = ticks.map(|(t, _)| (0.0, t as f32));
                self.using_off = ticks.is_some_and(|(_, off)| off);
            }
            ToClient::StopSprint => self.sprint_stopped = true,
            ToClient::Camera { mode, locked, transition, easing } => self.camera_from_server(mode, locked, transition, easing),
            ToClient::Knock { push } => {
                let push = Vec3::from_array(push).as_dvec3();
                let resist = self.attribute(crate::registry::attr::KNOCKBACK_RESISTANCE) as f64;
                self.player.vel = physics::knock(self.player.vel, push, self.player.on_ground, resist);
            }
            ToClient::Velocity { add } => self.player.vel += Vec3::from_array(add).as_dvec3(),
            ToClient::SetVelocity(v) => self.player.vel = Vec3::from_array(v).as_dvec3(),
            ToClient::Look([yaw, pitch]) => (self.player.yaw, self.player.pitch) = (yaw, pitch),
            ToClient::Flying(on) => self.player.flying = on,
            ToClient::Selected(slot) => self.selected = (slot as usize).min(content().game.player_layout.hotbar.saturating_sub(1) as usize),
            ToClient::Died => self.dead = true,
            ToClient::Show(s) => {
                let in_chat = s.place == weft_abi::show_place::CHAT;
                if in_chat {
                    log::info!("[chat] {} {:?}", s.msg.key, s.msg.args);
                }
                let hidden = match crate::settings::chat_visibility() {
                    crate::settings::ChatVisibility::All => false,
                    crate::settings::ChatVisibility::System => s.from == crate::net::Shown::PLAYER,
                    crate::settings::ChatVisibility::Hidden => s.from != crate::net::Shown::REPLY,
                };
                if !(in_chat && hidden) {
                    self.show(s);
                }
            }
            ToClient::CommandReply { id, lines } => {
                self.command_replies.insert(id, lines);
            }
            ToClient::Disconnect(reason) => {
                self.disconnected.get_or_insert(reason);
            }
            ToClient::Gizmos(shapes) => self.gizmos.receive(shapes),
            ToClient::Packet { channel, data } => self.packets.push((channel, data)),
            // The same values in one process; a remote server's win while joined.
            ToClient::Configs(list) => {
                for (id, v) in list {
                    crate::config::put_from_server(id, v);
                }
            }
            ToClient::Skin { entity, skin } => {
                self.entity_render.skin_pending.push((entity, skin));
                self.player_list_revision = self.player_list_revision.wrapping_add(1);
            }
            ToClient::Avatar { entity, avatar } => self
                .entity_render
                .avatar_pending
                .push((entity, std::sync::Arc::new(avatar))),
            ToClient::PlayerGone { entity } => self.entity_render.gone_pending.push(entity),
            ToClient::Sounds(list) => {
                self.sounds.extend(
                    list.into_iter()
                        .map(|(sound, pos, volume, pitch)| crate::audio::Play { sound, pos, volume, pitch }),
                );
            }
            ToClient::Lightning(strike) if strike.dim == self.here.world.dim => {
                let late = (self.here.world.ticks.saturating_sub(strike.tick) as f64 / self.tick_rate) as f32;
                let listener = self.render_camera().pos;
                self.here
                    .lightning
                    .receive(strike, late, listener, &mut self.soundscape);
            }
            ToClient::Particles(list) => {
                for b in &list {
                    self.particles.spawn(b, &self.here.world);
                }
            }
            _ => {}
        }
    }

    /// When what the server tells now is shown (`Timeline`).
    fn timeline(&self) -> Timeline {
        // The mount this client steers goes where it moves it.
        let driving = self.me.vehicle.and_then(|(id, seat)| {
            let mount = self.here.entities.get(&id)?;
            content().game.entities[mount.kind as usize]
                .seats
                .get(seat as usize)?
                .steers
                .then_some(id)
        });
        Timeline {
            arriving: self.arriving_tick(),
            drawn: self.anim_tick(),
            // Physics looks a step of its own back, many ticks at a high `/tick rate`.
            keep: ((self.tick_rate * STEP).ceil() as usize * 2 + 4).max(8),
            driving,
            dying: self.me.dying.map(|_| self.player_id),
        }
    }

    /// Takes out of a message about the entities of a dimension what is about the local player,
    /// whichever dimension it names: the player is where the client shows it.
    fn take_own(&mut self, msg: ToClient) -> Option<ToClient> {
        let me = self.player_id;
        match msg {
            ToClient::PlayAction { dim, mut list } => {
                for (_, name, looping) in list.extract_if(.., |(id, ..)| *id == me) {
                    self.me.action = (!name.is_empty()).then(|| (name, self.me.age, looping));
                }
                (!list.is_empty()).then_some(ToClient::PlayAction { dim, list })
            }
            // Of a menu on the player itself.
            ToClient::SharedComponents { dim, mut list } => {
                for (id, comp, bytes) in list.extract_if(.., |(id, ..)| *id == me) {
                    self.engine_field(comp, &bytes);
                    self.here.entity_components.insert((id, comp), bytes);
                }
                (!list.is_empty()).then_some(ToClient::SharedComponents { dim, list })
            }
            ToClient::Despawn { dim, gone } => {
                if self
                    .grabbed_body
                    .is_some_and(|body| gone.iter().any(|(id, _)| *id == body))
                {
                    self.grabbed_body = None;
                    self.grab_turn = glam::Vec2::ZERO;
                }
                Some(ToClient::Despawn { dim, gone })
            }
            msg => Some(msg),
        }
    }

    /// What the server tells of the entities of the dimension shown: the dimension takes it as
    /// one seen through a surface does (`ClientDim::tell`), and what only the dimension shown
    /// has is kept in step here: the timeline of the server's ticks, the environment its
    /// entities bring.
    fn tell_here(&mut self, msg: ToClient, at: &Timeline, fwd: &mut Vec<terrain::In>) -> Option<ToClient> {
        if dim_stream::told_of(&msg) != Some(self.here.world.dim) {
            return Some(msg);
        }
        let environment = content().components.id(weft_abi::environment::COMPONENT);
        match &msg {
            ToClient::Spawn { list, .. } => {
                for e in list {
                    if environment.is_some_and(|id| {
                        content()
                            .components
                            .bytes(crate::components::ENTITY, e.kind, id)
                            .is_some()
                    }) {
                        self.environment.static_entities.insert(e.id);
                    }
                }
            }
            ToClient::Moves { tick, .. } => {
                // A long stall (or the first move) starts the timeline over.
                let sample = self.body_clock - STEP + self.accum - *tick as f64 / self.tick_rate;
                match self.tick_offset {
                    Some(o) if (sample - o).abs() < 0.25 => self.offset_target += (sample - self.offset_target) * 0.1,
                    _ => (self.tick_offset, self.offset_target) = (Some(sample), sample),
                }
            }
            ToClient::Despawn { gone, .. } => {
                for (id, _) in gone {
                    self.environment.remote.remove(id);
                    self.environment.static_entities.remove(id);
                }
            }
            ToClient::BlockViews { removed, .. } => {
                for id in removed {
                    self.environment.remote.remove(id);
                }
            }
            ToClient::SharedComponents { list, .. } => {
                for (id, comp, bytes) in list {
                    if Some(*comp) == environment {
                        self.environment_shared(*id, bytes);
                    }
                }
            }
            _ => {}
        }
        // The first move was timed by the timeline it started.
        let at = if matches!(msg, ToClient::Moves { .. }) { self.timeline() } else { *at };
        let mut beside = Beside { views: &mut self.surfaces.views, items: &mut self.entity_render.changed_items, ask: fwd };
        self.here.tell(msg, &mut beside, &at)
    }

    /// The environment an entity or a block of the dimension shown brings with it.
    pub(super) fn environment_shared(&mut self, id: u64, bytes: &[u8]) {
        let layers: Vec<weft_abi::environment::EnvironmentLayer> = weft_abi::data::from_bytes(bytes).unwrap_or_default();
        if layers.is_empty() {
            self.environment.remote.remove(&id);
        } else {
            self.environment.remote.insert(id, layers);
        }
    }

    /// Finds again what the entities and blocks of the dimension shown bring to the place the
    /// player is in, when another dimension is shown with what it already holds.
    pub(super) fn environment_of_here(&mut self) {
        let c = content();
        self.environment.remote.clear();
        self.environment.static_entities.clear();
        let Some(component) = c.components.id(weft_abi::environment::COMPONENT) else { return };
        for (&id, e) in &self.here.entities {
            if c.components
                .bytes(crate::components::ENTITY, e.kind, component)
                .is_some()
            {
                self.environment.static_entities.insert(id);
            }
        }
        let shared: Vec<(u64, Vec<u8>)> = self
            .here
            .entity_components
            .iter()
            .filter(|((_, comp), _)| *comp == component)
            .map(|((id, _), bytes)| (*id, bytes.clone()))
            .collect();
        for (id, bytes) in shared {
            self.environment_shared(id, &bytes);
        }
        if let Some(bytes) = self.components.get(&component).cloned() {
            self.environment_shared(self.player_id, &bytes);
        }
    }
    /// Lets go of what the player had of the place it was in and has in no other: the body
    /// grabbed, the sounds about to play and how the place sounds. Whenever another dimension is
    /// shown, also one that was ready as a scene (`exchange_scene`).
    pub(super) fn forget_place(&mut self) {
        self.grabbed_body = None;
        self.grab_turn = Vec2::ZERO;
        self.sounds.clear();
        self.soundscape = acoustics::Soundscape::default();
    }

    /// Lets go of what the player had of the place around: what `forget_place` does, the distant
    /// terrain of the camera and of the views through surfaces, and the scenes seen from there.
    /// With the dimension itself (`ClientDim::reset_terrain`).
    fn forget_surroundings(&mut self) {
        self.forget_place();
        self.surfaces.lods.reset();
        self.lod.reload();
        self.surfaces.scenes.clear();
    }

    /// Empties the particles, the wire and the wakes drawn. There is one renderer of each, for
    /// the dimension shown and kept beside it: another dimension shown starts them from nothing.
    pub(super) fn clear_drawn(&mut self) {
        self.particles.clear();
        self.wires.clear();
        self.wake_render.clear();
    }

    fn teleported(&mut self, dim: u32, pos: DVec3, frame: Option<(u64, DVec3)>, fwd: &mut Vec<terrain::In>) {
        if dim != self.here.world.dim {
            self.forget_surroundings();
            self.clear_drawn();
            self.here.leave_for(dim, self.seed, fwd);
            self.surfaces.views.clear();
        }
        let (pos, frame) = self.arrival_at_frame(pos, frame);
        self.player.pos = pos;
        self.player.prev = pos;
        self.player.support = frame.map(|(id, _)| id);
        self.player.riding = None;
        self.me.surface_pos = pos;
        self.player.vel = DVec3::ZERO;
    }

    pub(super) fn arrival_at_frame(&self, pos: DVec3, frame: Option<(u64, DVec3)>) -> (DVec3, Option<(u64, DVec3)>) {
        let at = self.body_tick(self.body_clock);
        frame
            .and_then(|(id, rel)| {
                self.here
                    .entities
                    .get(&id)
                    .map(|body| (body.known(at).to_world(rel), Some((id, rel))))
            })
            .unwrap_or((pos, None))
    }

    /// What the terrain thread finished, a batch at a time (shown together), for a few
    /// milliseconds a frame: taking all that came at once froze frames while flying. A loading
    /// batch may be cut there (a step of the view unloads a slice of the world); one with edits
    /// is taken whole.
    fn take_terrain(&mut self) {
        let start = Instant::now();
        while start.elapsed() < self.budget {
            let batch = match self.here.terrain.left.take() {
                Some(b) => b,
                None => match self.here.terrain.rx.try_recv() {
                    Ok(b) => b,
                    Err(_) => break,
                },
            };
            if batch.resets != self.here.terrain.resets {
                continue;
            }
            let mut batch = batch;
            self.here.world.begin_batch(batch.whole);
            while let Some(update) = batch.out.pop_front() {
                self.here.world.apply_update(update);
                if !batch.whole && start.elapsed() >= self.budget {
                    break;
                }
            }
            self.here.world.end_batch();
            if !batch.out.is_empty() {
                self.here.terrain.left = Some(batch);
                break;
            }
            self.here.landings_made(batch.landings);
        }
    }
}
