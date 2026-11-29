//! What the server tells of the entities and blocks of a dimension, applied to the dimension it
//! names: the one shown or one seen through a surface, by the same code (`ClientDim::tell`).

use super::*;
use crate::net::codec::Wire;

/// What is kept beside a dimension wherever it is held, and changes with what the server tells
/// of it.
pub struct Beside<'a> {
    /// The views its surfaces show: `Surfaces::views` of the dimension shown, the scene's own
    /// (`RemoteScene::surfaces`) of one seen through a surface.
    pub views: &'a mut FxHashMap<u64, weft_abi::SurfaceView>,
    /// The entities whose items are drawn anew (`EntityRenderer::changed_items`): one renderer
    /// draws those of every dimension.
    pub items: &'a mut FxHashSet<u64>,
    /// What is asked of the dimension's terrain thread, sent to it after what the server sent
    /// before.
    pub ask: &'a mut Vec<terrain::In>,
}

/// When what the server tells is shown, by the client's count of the server's ticks, and what of
/// the local player decides how others are shown.
#[derive(Clone, Copy)]
pub struct Timeline {
    /// The server's tick of what arrives now (`Client::arriving_tick`).
    pub arriving: f64,
    /// The server's tick entities are drawn at now (`Client::anim_tick`).
    pub drawn: f64,
    /// How many of a solid body's positions are kept.
    pub keep: usize,
    /// The mount the local player steers: it goes where its client moves it.
    pub driving: Option<u64>,
    /// The local player while it is dying: what is stuck in it goes down with it.
    pub dying: Option<u64>,
}

impl Default for Timeline {
    fn default() -> Self {
        Timeline { arriving: 0.0, drawn: 0.0, keep: 8, driving: None, dying: None }
    }
}

pub(super) struct Landing {
    destination: u64,
    cubes: Vec<IVec3>,
    ready: bool,
    despawned: bool,
    started: Instant,
}

fn entity_rotation(rotation: Option<[f32; 4]>) -> glam::DQuat {
    rotation.map_or(glam::DQuat::IDENTITY, |q| glam::Quat::from_array(q).as_dquat().normalize())
}

/// The dimension a message about entities or the blocks that show something is of: what
/// `ClientDim::tell` takes.
pub fn told_of(msg: &ToClient) -> Option<u32> {
    match msg {
        ToClient::Spawn { dim, .. }
        | ToClient::Moves { dim, .. }
        | ToClient::Despawn { dim, .. }
        | ToClient::Taken { dim, .. }
        | ToClient::SharedComponents { dim, .. }
        | ToClient::BlockViews { dim, .. }
        | ToClient::BodyLight { dim, .. }
        | ToClient::BodyAir { dim, .. }
        | ToClient::EntitySwing { dim, .. }
        | ToClient::Cracks { dim, .. }
        | ToClient::PlayAction { dim, .. }
        | ToClient::SpaceLanded { dim, .. } => Some(*dim),
        ToClient::Cube { dim, frame, .. } | ToClient::Blocks { dim, frame, .. } if *frame != 0 => Some(*dim),
        _ => None,
    }
}

/// Copies an engine field component into the entity that shows it. `own`: the local player's
/// maximum health, when the entity is the local player's.
pub(super) fn entity_field(e: &mut ClientEntity, comp: u32, bytes: &[u8], now: u64, arriving: f64, own: Option<f32>) {
    let crate::registry::FieldComps {
        health,
        burning,
        worn,
        shape,
        held,
        off_held,
        using,
        swaps,
        looping,
        effect,
        riding,
        helm,
        stuck,
        shown,
        ground,
        // What the local player's movement and screens go by (`Client::engine_field`).
        forced: _,
        game_mode: _,
        permission: _,
        attributes: _,
        controller: _,
        // Only in its slot.
        trash: _,
    } = content().game.fields;
    if comp == health {
        let Some(hp) = crate::net::HealthField::from_bytes(bytes) else { return };
        // Lower health out of a lower maximum, or on joining, isn't a hit.
        if hp.current < e.health && own.is_none_or(|max| hp.maximum >= max && e.health > 0.0) {
            e.hurt = HURT_FLASH;
        }
        e.health = hp.current;
    } else if comp == helm {
        e.helm = IVec3::from_bytes(bytes);
    } else if comp == riding {
        e.vehicle = crate::net::RidingField::from_bytes(bytes).map(|r| (r.mount, r.seat as u8));
    } else if comp == stuck {
        e.stuck = crate::net::StuckField::from_bytes(bytes).map(|s| Stuck {
            host: s.host,
            at: glam::Vec3::from_array(s.at).as_dvec3(),
            yaw: s.yaw,
            pitch: f32::NAN,
            bone: None,
            looked: false,
            seen_at: arriving,
            placed: None,
            last: None,
            leaving: false,
        });
    } else if comp == burning {
        e.burning = bytes.first().is_some_and(|&b| b != 0);
    } else if comp == worn {
        e.worn = Vec::<ItemStack>::get(&mut crate::net::codec::R(bytes)).unwrap_or_default();
    } else if comp == shown {
        e.shown = Vec::<ItemStack>::get(&mut crate::net::codec::R(bytes)).unwrap_or_default();
    } else if comp == ground {
        e.item = ItemStack::get(&mut crate::net::codec::R(bytes)).unwrap_or_default();
    } else if comp == held {
        e.held = ItemStack::get(&mut crate::net::codec::R(bytes)).unwrap_or_default();
    } else if comp == swaps {
        e.swaps = parse_swaps(bytes);
    } else if comp == looping {
        // For who wasn't around when it started; those who were have it from `PlayAction`.
        let name = String::from_utf8_lossy(bytes);
        if !name.is_empty() && e.action.as_ref().is_none_or(|a| a.0 != name) {
            e.action = Some((name.into_owned(), ((arriving - e.born).max(0.0) / crate::world::TPS as f64) as f32, true));
        }
    } else if comp == off_held {
        e.off_held = ItemStack::get(&mut crate::net::codec::R(bytes)).unwrap_or_default();
    } else if comp == using {
        let v = crate::net::UsingField::from_bytes(bytes).unwrap_or_default();
        let ticks = v.ticks as f32;
        if v.ticks != 0 && (e.using.is_none() || e.use_ticks != ticks) {
            e.use_at = arriving;
        }
        e.use_ticks = ticks;
        e.using = (v.ticks != 0).then(|| (e.using.map_or(0.0, |u| u.0), v.offhand));
    } else if comp == shape {
        if let Some(shaped) = crate::net::ShapeField::from_bytes(bytes) {
            (e.size, e.look) = (shaped.size(), shaped.look());
        }
    } else if comp == effect {
        e.effects = crate::world::effects_on(Some(bytes), now).collect();
    }
}

/// Whether a change of this component changes the items an entity is drawn with.
pub(super) fn shows_items(comp: u32) -> bool {
    let f = &content().game.fields;
    [f.held, f.off_held, f.worn, f.shown, f.ground, f.shape].contains(&comp)
}

impl ClientDim {
    /// The dimension's ticks now, as far as it counts them.
    pub(super) fn ticks(&self) -> u64 {
        self.world.ticks + self.since_time as u64
    }

    pub(super) fn space(&self, frame: u64) -> Option<&ClientWorld> {
        if frame == 0 { Some(&self.world) } else { self.entities.get(&frame)?.structure.as_deref() }
    }

    pub(super) fn space_mut(&mut self, frame: u64) -> Option<&mut ClientWorld> {
        if frame == 0 { Some(&mut self.world) } else { self.entities.get_mut(&frame)?.structure.as_deref_mut() }
    }

    /// Takes what the server tells of this dimension's entities and of the blocks that show
    /// something (`told_of`); any other message, or one of another dimension, is handed back.
    /// The same for the dimension shown and for one seen through a surface. What is about the
    /// local player, or about what only the dimension shown has, the client does around it
    /// (`Client::receive_message`).
    pub fn tell(&mut self, msg: ToClient, beside: &mut Beside<'_>, at: &Timeline) -> Option<ToClient> {
        if told_of(&msg) != Some(self.world.dim) {
            return Some(msg);
        }
        match msg {
            ToClient::Spawn { list, .. } => self.spawn(list, beside),
            ToClient::Moves { tick, moves, .. } => self.moves(tick, &moves, at),
            ToClient::Despawn { gone, .. } => self.despawn(&gone, beside, at),
            ToClient::Taken { taken, .. } => {
                for (item, by) in taken {
                    if let Some(e) = self.entities.get_mut(&item) {
                        e.pulled = Some((e.pos, by, 0.0));
                    }
                }
            }
            ToClient::SharedComponents { list, .. } => {
                for (id, comp, bytes) in list {
                    self.field(id, comp, &bytes, beside, at);
                    self.entity_components.insert((id, comp), bytes);
                }
            }
            ToClient::BlockViews { changed, removed, .. } => {
                for id in removed {
                    self.showing_blocks.remove(&id);
                    beside.views.remove(&id);
                    self.entity_components.retain(|(owner, _), _| *owner != id);
                }
                for view in changed {
                    self.showing_blocks
                        .entry(view.id)
                        .and_modify(|block| block.view = view)
                        .or_insert_with(|| ClientBlock { view, shown: Vec::new(), animation_target: 0.0, animation_pose: None });
                }
            }
            ToClient::BodyLight { frame, lights, .. } => {
                if let Some(e) = self.entities.get_mut(&frame) {
                    e.world_light = lights.into_iter().collect();
                }
            }
            ToClient::BodyAir { frame, boxes, .. } => {
                if let Some(e) = self.entities.get_mut(&frame) {
                    e.dry_boxes = boxes;
                }
            }
            ToClient::EntitySwing { id, off, .. } => {
                if let Some(e) = self.entities.get_mut(&id) {
                    // Past halfway it starts over, as vanilla's.
                    if e.arm_swing.is_none_or(|p| p >= 0.5) {
                        e.swing_at = Some(at.arriving);
                    }
                    e.swing_off = off;
                }
            }
            ToClient::Cracks { cracks, .. } => self.others_mining = cracks,
            ToClient::PlayAction { list, .. } => {
                for (id, name, looping) in list {
                    if let Some(e) = self.entities.get_mut(&id) {
                        let start = ((at.arriving - e.born).max(0.0) / crate::world::TPS as f64) as f32;
                        e.action = (!name.is_empty()).then(|| (name, start, looping));
                    }
                }
            }
            ToClient::Cube { frame, pos, cube, .. } => {
                if let Some(space) = self.space_mut(frame) {
                    space.apply_update(terrain::Out::Cube { pos, cube, around: Default::default() });
                }
            }
            ToClient::Blocks { frame, changes, extras, .. } => {
                if let Some(space) = self.space_mut(frame) {
                    space.apply_update(terrain::Out::Blocks(changes, extras));
                }
            }
            ToClient::SpaceLanded { frame, destination, cubes, .. } => {
                if self.space(frame).is_some() && !self.landings.contains_key(&frame) {
                    // Its blocks are the world's from here on: the body is shown until the
                    // cubes they went into are drawn with them. The terrain thread says when
                    // it has made those, after everything sent before this.
                    let ready = destination != 0 || cubes.is_empty();
                    self.landings
                        .insert(frame, Landing { destination, cubes, ready, despawned: false, started: Instant::now() });
                    if !ready {
                        beside.ask.push(terrain::In::SpaceLanded(frame));
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn spawn(&mut self, list: Vec<crate::net::EntityView>, beside: &mut Beside<'_>) {
        for e in list {
            if e.kind as usize >= content().game.entities.len() {
                continue;
            }
            beside.items.insert(e.id);
            self.looks += 1;
            let mut shown = ClientEntity::new(e.kind, e.pos, e.yaw, e.pitch);
            shown.hidden_mode = e.hidden_mode;
            if e.has_space {
                self.landings.remove(&e.id);
                self.new_bodies.push(e.id);
                shown.structure = Some(Box::new(ClientWorld::structure(self.world.dim, e.id)));
            }
            shown.target_rotation = entity_rotation(e.rotation);
            (shown.born, shown.body_yaw, shown.body_target) = (e.born as f64, e.body_yaw, e.body_yaw);
            (shown.walk, shown.walk_target, shown.swing, shown.swing_target) = (e.strode, e.strode, e.stride, e.stride);
            self.entities.insert(e.id, shown);
        }
    }

    fn despawn(&mut self, gone: &[(u64, bool)], beside: &mut Beside<'_>, at: &Timeline) {
        self.entity_components
            .retain(|(e, _), _| !gone.iter().any(|g| g.0 == *e));
        for &(id, killed) in gone {
            beside.views.remove(&id);
            if let Some(landing) = self.landings.get_mut(&id) {
                landing.despawned = true;
                continue;
            }
            // What is stuck in one that died goes down with it.
            let host = self.entities.get(&id).and_then(|e| e.stuck).map(|s| s.host);
            let host_dies = host.is_some_and(|h| {
                gone.contains(&(h, true)) || self.entities.get(&h).is_some_and(|h| h.dying.is_some()) || at.dying == Some(h)
            });
            // Killed mobs stay a moment for the death animation, taken items until
            // they reach the taker.
            match self.entities.get_mut(&id) {
                Some(e) if e.pulled.is_some() => {}
                Some(e) if host_dies => {
                    if let Some(s) = &mut e.stuck {
                        s.leaving = true;
                    }
                }
                Some(e) if (killed || e.health <= 0.0) && e.item.is_empty() && e.dying.is_none() => {
                    (e.dying, e.died_at) = (Some(0.0), at.arriving);
                }
                _ => {
                    self.entities.remove(&id);
                }
            }
        }
    }

    /// Copies an engine field component into the entity or the block that shows it.
    fn field(&mut self, id: u64, comp: u32, bytes: &[u8], beside: &mut Beside<'_>, at: &Timeline) {
        let c = content();
        if Some(comp) == c.ids.surface_view {
            match weft_abi::SurfaceView::from_bytes(bytes) {
                Some(view) => beside.views.insert(id, view),
                None => beside.views.remove(&id),
            };
            return;
        }
        if let Some(block) = self.showing_blocks.get_mut(&id) {
            if comp == c.game.fields.shown {
                block.shown = Vec::<ItemStack>::from_bytes(bytes).unwrap_or_default();
            } else if Some(comp) == c.components.id(weft_abi::comp::block::ANIMATION_PROGRESS) {
                block.animation_target = f32::from_bytes(bytes)
                    .filter(|v| v.is_finite())
                    .unwrap_or_default()
                    .clamp(0.0, 1.0);
            }
            return;
        }
        if shows_items(comp) {
            beside.items.insert(id);
            self.looks += 1;
        }
        let now = self.ticks();
        if let Some(e) = self.entities.get_mut(&id) {
            entity_field(e, comp, bytes, now, at.arriving, None);
        }
    }

    fn moves(&mut self, tick: u64, list: &[crate::net::Move], at: &Timeline) {
        let solid = |k: u32| content().game.entities[k as usize].is(crate::tag_bits::entity::SOLID);
        use crate::net::move_flags;
        for &crate::net::Move { id, pos, yaw, pitch, body_yaw, strode, stride, pose, flags, frame, rotation, relocation } in list {
            if let Some(e) = self.entities.get_mut(&id) {
                e.hidden_mode = flags & move_flags::HIDDEN_MODE != 0;
                (e.body_target, e.walk_target, e.swing_target) = (body_yaw, strode, stride);
                let crouching = pose == Pose::CROUCH;
                if crouching != e.crouch_at.2 {
                    e.crouch_at = (tick as f64, e.crouched, crouching);
                }
                if Some(id) == at.driving {
                    continue;
                }
                (e.pose, e.sprinting) = (pose, flags & move_flags::SPRINTING != 0);
                let rot = entity_rotation(rotation);
                // Put elsewhere, not gone there: it is shown there at once, with no way between
                // (through an opening that way would be back across the room).
                if e.relocation
                    .replace(relocation)
                    .is_some_and(|was| was != relocation)
                {
                    (e.pos, e.target, e.yaw, e.pitch) = (pos, pos, yaw, pitch);
                    (e.body_yaw, e.target_rotation) = (body_yaw, rot);
                    e.track.clear();
                    e.rel_target = None;
                }
                let was = e.target;
                let was_rotation = std::mem::replace(&mut e.target_rotation, rot);
                e.target = pos;
                e.target_yaw = yaw;
                e.target_pitch = pitch;
                e.frame = frame;
                if solid(e.kind) {
                    // A paused server keeps sending the same tick: one sample per
                    // tick, or two at the same time make an endless speed.
                    let t = tick as f64;
                    // It starts from where it appeared, or its first move is a jump.
                    if e.track.is_empty() {
                        e.track.push_back((t - 1.0, was, was_rotation));
                    }
                    match e.track.back_mut() {
                        Some(last) if last.0 == t => *last = (t, pos, rot),
                        Some(last) if last.0 > t => {
                            e.track.clear();
                            e.track.push_back((t, pos, rot));
                        }
                        _ => e.track.push_back((t, pos, rot)),
                    }
                    while e.track.len() > at.keep {
                        e.track.pop_front();
                    }
                }
            }
        }
        // Riders relative to their body, both where the server had them this tick.
        for &crate::net::Move { id, pos, frame, .. } in list {
            let body = self
                .entities
                .get(&frame)
                .filter(|_| frame != 0)
                .map(|b| (crate::physics::Transform::rotated(b.target, b.target_rotation), b.place_at(at.drawn)));
            let Some(e) = self.entities.get_mut(&id) else { continue };
            match body {
                Some((target, shown)) => {
                    if e.rel_target.is_none() {
                        e.rel = shown.to_local(e.pos);
                    }
                    e.rel_target = Some(target.to_local(pos));
                }
                None => e.rel_target = None,
            }
        }
    }

    /// The terrain thread has made the cubes these bodies landed in.
    pub(super) fn landings_made(&mut self, frames: Vec<u64>) {
        for frame in frames {
            if let Some(landing) = self.landings.get_mut(&frame) {
                landing.ready = true;
            }
        }
    }

    pub(super) fn finish_landings(&mut self) {
        let shown: Vec<_> = self
            .landings
            .iter()
            .filter_map(|(&frame, landing)| {
                let waiting = !landing.ready
                    || landing.cubes.iter().any(|&pos| {
                        self.space(landing.destination)
                            .is_some_and(|space| space.mesh_pending(pos))
                            || landing.destination == 0
                                && self
                                    .meshes
                                    .iter()
                                    .any(|mesh| mesh.pos == pos && self.world.current(mesh))
                    });
                (!waiting || landing.started.elapsed() >= world::HOLD_MAX).then_some(frame)
            })
            .collect();
        for frame in shown {
            let Some(landing) = self.landings.remove(&frame) else { continue };
            if landing.despawned {
                self.entities.remove(&frame);
            } else if let Some(entity) = self.entities.get_mut(&frame) {
                entity.structure = None;
            }
        }
    }

    /// A frame's share of the way from where its entities are shown to where the server last
    /// had them, and of what goes by the server's ticks: `at`, the tick shown now. `taker`: the
    /// local player and where it is drawn, for what it picked up. `pulls` and `frames` are
    /// emptied and filled here, kept by the caller between frames.
    pub(super) fn animate(
        &mut self,
        dt: f64,
        at: f64,
        taker: Option<(u64, DVec3)>,
        pulls: &mut Vec<(u64, DVec3)>,
        frames: &mut Vec<(u64, physics::Transform)>,
    ) {
        let c = content();
        let k = (dt * 15.0).min(1.0);
        pulls.clear();
        pulls.extend(self.entities.iter().filter_map(|(&id, e)| {
            let (_, by, _) = e.pulled?;
            let to = match taker {
                Some((player, pos)) if by == player => pos,
                _ => self.entities.get(&by).map_or(e.pos, |t| t.pos),
            };
            Some((id, to))
        }));
        for &(id, to) in pulls.iter() {
            let Some(e) = self.entities.get_mut(&id) else { continue };
            let Some((from, _, t)) = &mut e.pulled else { continue };
            *t += dt as f32;
            e.pos = from.lerp(to, (*t / PULL_SECS).min(1.0) as f64);
            e.target = e.pos;
            if *t >= PULL_SECS {
                self.entities.remove(&id);
            }
        }
        // Bodies first: riders are drawn relative to where their body is drawn.
        frames.clear();
        frames.extend(
            self.entities
                .iter()
                .filter(|(_, e)| c.game.entities[e.kind as usize].is(crate::tag_bits::entity::SOLID))
                .map(|(&id, e)| (id, e.place_at(at))),
        );
        // A crowd's worth on all cores: nothing here depends on another entity.
        let mut moving: Vec<&mut ClientEntity> = self
            .entities
            .values_mut()
            .filter(|e| e.pulled.is_none())
            .collect();
        let frames_ref = &*frames;
        let step = |e: &mut &mut ClientEntity| {
            let frames = frames_ref;
            let before = e.pos;
            let body = e
                .rel_target
                .and_then(|t| frames.iter().find(|f| f.0 == e.frame).map(|f| (f.1, t)));
            let mut walked = None;
            e.pos = if c.game.entities[e.kind as usize].is(crate::tag_bits::entity::SOLID) {
                e.pose(at)
            } else if let Some((at, rel_target)) = body {
                let rel_before = e.rel;
                e.rel = e.rel.lerp(rel_target, k);
                walked = Some(e.rel - rel_before);
                at.to_world(e.rel)
            } else {
                e.pos.lerp(e.target, k)
            };
            let mut dyaw = e.target_yaw - e.yaw;
            if dyaw.abs() > std::f32::consts::PI {
                dyaw = (dyaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            }
            e.yaw += dyaw * k as f32;
            e.pitch += (e.target_pitch - e.pitch) * k as f32;
            // A projectile is all one piece pointing where it flies.
            e.body_yaw = if c.game.entities[e.kind as usize].projectile.is_some() {
                e.yaw
            } else {
                let body = e.body_yaw + angle_diff(e.body_target, e.body_yaw) * k as f32;
                e.yaw - angle_diff(e.yaw, body)
            };
            // Clips go by the server's ticks as shown: every client poses it alike at a tick.
            let since = |t: f64| ((at - t).max(0.0) / crate::world::TPS as f64) as f32;
            e.age = since(e.born);
            e.arm_swing = e.swing_at.map(|t| since(t) / 0.3).filter(|&p| p < 1.0);
            let speed = (walked.unwrap_or(e.pos - before).with_y(0.0).length() / dt.max(1e-4)) as f32;
            e.walked += speed * dt as f32;
            e.walk += (e.walk_target - e.walk) * k as f32;
            e.swing += (e.swing_target - e.swing) * k as f32;
            let (turned, from, crouching) = e.crouch_at;
            e.crouched = (from + if crouching { 1.0 } else { -1.0 } * since(turned) / 0.1).clamp(0.0, 1.0);
            if let Some((p, _)) = &mut e.using {
                let secs = since(e.use_at);
                *p = if endless_use(e.use_ticks) { secs } else { (secs * crate::world::TPS as f32 / e.use_ticks.max(1.0)).min(1.0) };
            }
            e.hurt = (e.hurt - dt as f32).max(0.0);
            if let Some(d) = &mut e.dying {
                *d = since(e.died_at);
                e.hurt = HURT_FLASH;
                e.burning = false;
            }
        };
        if moving.len() >= 512 {
            use rayon::prelude::*;
            moving.par_iter_mut().with_min_len(128).for_each(step);
        } else {
            moving.iter_mut().for_each(step);
        }
        self.seat_riders(at);
    }

    /// Lets go of what stayed for a last look, once that is over: one whose death has played,
    /// and what was stuck in one that is gone. For a dimension not shown. Of the one shown the
    /// first goes after the last call of its effects (`App::entity_ticks`), the second with
    /// the bones it was stuck in (`Client::hold_stuck`).
    pub(super) fn let_go(&mut self) {
        let over = |e: &ClientEntity| {
            e.dying.is_some_and(|d| d >= 1.0)
                || e.stuck
                    .is_some_and(|s| s.leaving && !self.entities.contains_key(&s.host))
        };
        let gone: Vec<u64> = self
            .entities
            .iter()
            .filter(|(_, e)| over(e))
            .map(|(&id, _)| id)
            .collect();
        for id in gone {
            self.entities.remove(&id);
        }
    }

    /// Riders where their seats are on their mounts as drawn this frame, mounts first.
    fn seat_riders(&mut self, tick: f64) {
        let c = content();
        let riders: Vec<u64> = self
            .entities
            .iter()
            .filter(|e| e.1.vehicle.is_some())
            .map(|e| *e.0)
            .collect();
        for _ in 0..4 {
            for &id in &riders {
                let Some((mount, seat)) = self.entities.get(&id).and_then(|e| e.vehicle) else { continue };
                let Some(at) = self
                    .entities
                    .get(&mount)
                    .and_then(|m| physics::seat_at(c, m.kind, m.pos, m.yaw, seat, Some(m.place_at(tick)), m.helm))
                else {
                    continue;
                };
                if let Some(e) = self.entities.get_mut(&id) {
                    e.pos = at;
                }
            }
        }
    }
}
