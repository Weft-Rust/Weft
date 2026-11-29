//! Authoritative relocation across regions and dimensions. Players and server-controlled
//! entities share entry checks, relationship handling and destination motion.
use super::*;

#[derive(Clone, Copy)]
struct Motion {
    velocity: DVec3,
    yaw: f32,
    pitch: f32,
}

#[derive(Clone, Copy)]
struct Destination {
    dim: u32,
    pos: DVec3,
    transfer: Option<(Motion, u64)>,
}

impl Destination {
    fn teleport(dim: u32, pos: DVec3) -> Self {
        Self { dim, pos, transfer: None }
    }
}

fn place_entity(entity: &mut Entity, pos: DVec3, motion: Option<Motion>) {
    entity.relocation = entity.relocation.wrapping_add(1);
    entity.pos = pos;
    if let Some(m) = motion {
        entity.vel = m.velocity;
        entity.yaw = m.yaw;
        entity.pitch = m.pitch;
        entity.body_yaw = m.yaw;
        entity.body_from = pos;
    }
}

impl Server {
    /// Moves a player (with inventory and components) to a position, possibly in another
    /// dimension or region, without reloading anything.
    pub fn change_dim(&mut self, c: &'static Content, pi: usize, to: u32, pos: DVec3) {
        self.relocate_player(c, pi, Destination::teleport(to, pos));
    }

    fn relocate_player(&mut self, c: &'static Content, pi: usize, dest: Destination) {
        let Server { players, dims, .. } = self;
        let p = &mut players[pi];
        p.opening_mining = None;
        let from = p.dim as usize;
        let Destination { dim: to, pos, transfer } = dest;
        let Some(r) = dims[from].entity_region(p.entity) else { return };
        if let Some(m) = p.menu.take() {
            menu::close(m, r, c, p.entity);
            p.conn.send(ToClient::CloseMenu);
        }
        let Some((mut e, inv, mut comps)) = r.entities.take(p.entity) else { return };
        r.clean_observations();
        extend::rebase_clock(c, &mut e, &mut comps, dims[to as usize].time as i64 - dims[from].time as i64);
        place_entity(&mut e, pos, transfer.map(|(motion, _)| motion));
        let id = e.id;
        let r = dims[to as usize].ensure_region(c, pos);
        let hw = e.dims(c).half_width;
        let frame = r
            .body_under(c, pos, hw)
            .map(|(b, at)| (b, at.to_local(pos)));
        e.frame = frame.map(|f| f.0);
        r.entities.insert_with(c, e, inv, comps);
        // The client hears its inventory again (component changes are found by comparing).
        r.entities.dirty_inv.insert(id);
        self.notify_player_arrival(c, pi, dest, frame);
    }

    fn notify_player_arrival(&mut self, c: &'static Content, pi: usize, dest: Destination, frame: Option<(u64, DVec3)>) {
        let Destination { dim: to, pos, transfer } = dest;
        let p = &mut self.players[pi];
        let from = p.dim;
        if p.dim != to {
            p.dim = to;
            p.glow_sent = false;
            if transfer.is_some() {
                // The client has both dimensions and shows the other one from here on: it keeps
                // the cubes of both and what it was told is in them, and so does this. Which
                // area is the player's own changes, and the next sync tells what that changes.
                let incoming = p.remote_sent.remove(&to).unwrap_or_default();
                p.remote_sent
                    .insert(from, std::mem::replace(&mut p.sent, incoming));
            } else {
                // The client drops everything for a teleport to another dimension.
                p.sent.clear();
                p.remote_sent.clear();
                p.known.clear();
                p.known_blocks.clear();
                p.sent_cracks.clear();
            }
            p.scene_centers.clear();
            p.announced.clear();
            p.to_send_far.clear();
            p.gen_done = None;
            p.unsent.clear();
            p.sync_range = None;
            p.surface_views.clear();
            p.scene_horizons.clear();
            p.surface_terrain.reset();
            p.vis = None;
        }
        p.last_place = (None, pos);
        p.teleported = Some(pos);
        if let Some((m, token)) = transfer {
            if p.expected_transfer
                .is_some_and(|(expected, _)| expected == token)
            {
                p.expected_transfer = None;
            }
            p.transfer_serial = p.transfer_serial.wrapping_add(1);
            p.pending_transfer = Some(p.transfer_serial);
            p.transfer_told = self.tick;
            p.conn.send(ToClient::Transferred {
                serial: p.transfer_serial,
                token,
                dim: to,
                pos,
                frame,
                yaw: m.yaw,
                pitch: m.pitch,
                velocity: m.velocity,
            });
        } else {
            p.pending_transfer = None;
            p.conn.send(ToClient::Teleport { dim: to, pos, frame });
        }
        if from != to {
            self.send_lod_columns(pi, to);
        }
        let p = &mut self.players[pi];
        let dims = &self.dims;
        p.conn
            .send(ToClient::Edits { dim: to, specs: dims[to as usize].edits.iter().map(|e| e.spec(c)).collect(), all: true });
        let d = &dims[to as usize];
        p.conn
            .send(ToClient::Clock { dim: to, time: d.day_time(), ticks: d.time, weather: d.weather_wire(), rate: p.sent_rate });
        if to == c.void_dim && from != to {
            p.conn
                .send(ToClient::Show(crate::net::Shown::chat(void_note(c))));
        }
    }

    /// A client that crossed ahead waits for its transfer. The mod that would make it works in
    /// the tick after the move; when none has come by then, nothing took the crossing for one (the
    /// way was closed meanwhile, the move was not taken), and the client is told to go back.
    pub(super) fn answer_expected_transfers(&mut self) {
        const TICKS: u64 = 3;
        /// How long a client may leave a transfer unanswered. Until it answers nothing it does
        /// is taken, so one that never will is in the world to no purpose.
        const UNANSWERED: u64 = 200;
        let now = self.tick;
        for p in &mut self.players {
            if p.pending_transfer.is_some() && now.wrapping_sub(p.transfer_told) >= UNANSWERED && !p.conn.is_closed() {
                p.conn
                    .send(ToClient::Disconnect("no answer to a transfer between places".into()));
                p.conn.close();
                continue;
            }
            if let Some((token, since)) = p.expected_transfer
                && now.wrapping_sub(since) >= TICKS
            {
                p.expected_transfer = None;
                p.conn.send(ToClient::TransferDenied { token });
            }
        }
    }

    /// Moves any entity; players go through `change_dim` so their client follows. Changing
    /// dimension asks `enter_dimension` first.
    pub(super) fn teleport(&mut self, c: &'static Content, dim: u32, id: u64, to_dim: u32, pos: DVec3) {
        self.relocate(c, dim, id, Destination::teleport(to_dim, pos));
    }

    pub(super) fn transfer(&mut self, c: &'static Content, from: u32, origin: DVec3, id: u64, m: abi::EntityTransfer) {
        // Said in the grid of a structure, it is put where the structure is now, moving as the
        // structure moves there. Onto one that is not here nothing is sent.
        let (pos, velocity) = (crate::world::dvec(m.position), crate::world::dvec(m.velocity));
        let placed = self.frame_motion(m.dimension, m.frame).map(|(now, was)| {
            let at = now.to_world(pos);
            let carried = (at - was.to_world(pos)) * f64::from(crate::world::TPS);
            let (yaw, pitch) = crate::opening::look_from(now, m.yaw, m.pitch);
            (at, Motion { velocity: now.vector_to_world(velocity) + carried, yaw, pitch })
        });
        let (at, motion) = placed.unwrap_or((pos, Motion { velocity, yaw: m.yaw, pitch: m.pitch }));
        let dest = Destination { dim: m.dimension, pos: at, transfer: Some((motion, m.token)) };
        let applied = placed.is_some() && self.relocate(c, from, id, dest);
        if !applied && let Some(pi) = self.player_index(id) {
            self.players[pi]
                .conn
                .send(ToClient::TransferDenied { token: m.token });
        }
        // A previous command in this tick can move or remove the entity before its turn.
        let (dim, pos) = if applied { (dest.dim, dest.pos) } else { (from, origin) };
        let result = abi::TransferResult { entity: id, token: m.token, from, to: dest.dim, applied: u32::from(applied), reserved: 0 };
        if let Some(&event) = c.game.event_names.get(abi::action::TRANSFER_RESULT)
            && !c.game.events[event as usize].handlers.is_empty()
        {
            let region = self.dims[dim as usize].ensure_region(c, pos);
            region.deliver_event(0, c, event, &abi::data::bytes_of(&result));
        }
    }

    fn relocate(&mut self, c: &'static Content, dim: u32, id: u64, dest: Destination) -> bool {
        let to_dim = dest.dim;
        if dest.transfer.is_some()
            && !self.dims[dim as usize]
                .entity(id)
                .is_some_and(|e| e.in_world())
        {
            return false;
        }
        let id = if let Some(r) = self.dims[dim as usize].entity_region_ref(id)
            && let Some(e) = r.entities.get(id).filter(|e| e.mount.is_some())
        {
            let root = r.entities.follows(e);
            if root.mount.is_some() {
                return false;
            }
            root.id
        } else {
            id
        };
        let Some(r) = self.dims[dim as usize].entity_region(id) else { return false };
        if dim != to_dim {
            let mut q = abi::Query { entity: id, dim: to_dim, ..abi::Query::DEFAULT };
            if !r.ask(0, c, abi::action::ENTER_DIMENSION, &mut q) {
                return false;
            }
            r.emit_engine(0, c, abi::action::ENTER_DIMENSION, &abi::DimensionChange { entity: id, from: dim, to: to_dim });
        }
        // Off what it rides, as in vanilla; what rides it comes along.
        r.leave(c, id);
        let riders = r.riders_of(id);
        self.move_entity(c, dim, id, dest);
        for rider in riders {
            self.move_entity(c, dim, rider, dest);
        }
        true
    }

    /// `id` to `pos` in `to_dim`, a player's client told; riding or carried, it stays so.
    fn move_entity(&mut self, c: &'static Content, dim: u32, id: u64, dest: Destination) {
        let Destination { dim: to_dim, pos, transfer } = dest;
        if let Some(pi) = self.player_index(id) {
            self.relocate_player(c, pi, dest);
            return;
        }
        let Some(from) = self.dims[dim as usize].entity_region(id) else { return };
        let attached = from.entities.structure_tree(&[id]);
        let Some((mut e, inv, mut comps)) = from.entities.take(id) else { return };
        // The blocks of a structure travel with its entity.
        let structure = from.bodies.remove(&id);
        let blocks = from.entities.take_blocks(attached.iter().copied());
        let on_it: Vec<_> = attached
            .into_iter()
            .skip(1)
            .filter_map(|b| Some((from.entities.take(b)?, from.bodies.remove(&b))))
            .collect();
        from.clean_observations();
        let delta = pos - e.pos;
        place_entity(&mut e, pos, transfer.map(|(motion, _)| motion));
        let by = self.dims[to_dim as usize].time as i64 - self.dims[dim as usize].time as i64;
        extend::rebase_clock(c, &mut e, &mut comps, by);
        let r = self.dims[to_dim as usize].ensure_region(c, pos);
        r.entities.insert_with(c, e, inv, comps);
        if let Some(mut s) = structure {
            // It says what it gives all over again, where it is now.
            (s.cell, s.in_touch) = (None, false);
            r.bodies.insert(id, s);
        }
        for (id, block, inv, mut comps) in blocks {
            extend::rebase_component_clock(c, &mut comps, by);
            r.entities.insert_block(c, id, block, inv, comps);
        }
        for ((mut b, inv, mut comps), structure) in on_it {
            let id = b.id;
            b.relocation = b.relocation.wrapping_add(1);
            b.pos += delta;
            extend::rebase_clock(c, &mut b, &mut comps, by);
            r.entities.insert_with(c, b, inv, comps);
            if let Some(mut space) = structure {
                (space.cell, space.in_touch) = (None, false);
                r.bodies.insert(id, space);
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/support/transfer_results.rs"]
mod tests;
