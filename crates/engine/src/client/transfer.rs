//! Speculative local movement continues in the destination while the server still owns the source.
//! The ordered transfer message marks exactly where the network stream changes dimensions.

use super::{scene_transition::SceneTransition, *};
use crate::net::Scope;
use std::{
    f32::consts::FRAC_PI_2,
    time::{Duration, Instant},
};
use weft_abi::EntityTransfer;

const TIMEOUT: Duration = Duration::from_secs(3);

pub(super) struct Pending {
    started: Instant,
    player: LocalPlayer,
    scene: SceneTransition,
    /// Where the player was put, in the world.
    target: EntityTransfer,
    /// The transfer as it was asked: in the grid of a structure, when it leads onto one.
    asked: EntityTransfer,
    deferred: Vec<ToClient>,
}

/// Rebase only motion after the crossed plane. A different target is an authoritative relocation.
fn reconciled_position(predicted: DVec3, current: DVec3, confirmed: DVec3) -> DVec3 {
    if predicted.distance_squared(confirmed) <= 4.0 { confirmed + (current - predicted) } else { confirmed }
}

/// A duplicate acknowledges the serial again. Only a newly applied pose carries movement.
struct TransferReply {
    serial: u64,
    movement: Option<ToServer>,
}

impl TransferReply {
    fn after(last: Option<u64>, serial: u64, target: EntityTransfer, apply: impl FnOnce(EntityTransfer) -> ToServer) -> Self {
        let fresh = last.is_none_or(|previous| (serial.wrapping_sub(previous) as i64) > 0);
        Self { serial, movement: fresh.then(|| apply(target)) }
    }

    fn send(self, last: &mut Option<u64>, conn: &mut ClientConn) {
        conn.send(ToServer::TransferAck { serial: self.serial });
        if let Some(movement) = self.movement {
            *last = Some(self.serial);
            conn.send(movement);
        }
    }
}

impl LocalPlayer {
    fn place_transfer(&mut self, position: DVec3, frame: Option<(u64, DVec3)>, target: &EntityTransfer) {
        self.relocation = self.relocation.wrapping_add(1);
        self.pos = position;
        self.prev = position;
        self.support = frame.map(|(id, _)| id);
        self.riding = frame.map(|(id, rel)| (id, rel, rel));
        self.vel = crate::world::dvec(target.velocity) / crate::world::TPS as f64;
        self.yaw = target.yaw;
        self.pitch = target.pitch;
        self.on_ground = false;
        self.landed = false;
        self.jumped = false;
    }
}

impl Client {
    /// A transfer said in the grid of a structure, in the world: where the client has the
    /// structure at this physics step, turned with it and moving as it moves, as the server
    /// places the same transfer by where it has the structure. `None` for a structure the
    /// client does not have.
    fn transfer_placed(&self, asked: &EntityTransfer) -> Option<EntityTransfer> {
        if asked.frame == 0 {
            return Some(*asked);
        }
        let entities = if asked.dimension == self.here.world.dim {
            &self.here.entities
        } else {
            &self.surfaces.scenes.get(&asked.dimension)?.entities
        };
        let structure = entities.get(&asked.frame)?;
        let at = self.body_tick(self.body_clock);
        let (now, was) = (structure.known(at), structure.known(at - STEP * self.tick_rate));
        let (pos, velocity) = (crate::world::dvec(asked.position), crate::world::dvec(asked.velocity));
        let placed = now.to_world(pos);
        let carried = (placed - was.to_world(pos)) * f64::from(crate::world::TPS);
        let (yaw, pitch) = crate::opening::look_from(now, asked.yaw, asked.pitch);
        Some(EntityTransfer {
            position: placed.to_array().into(),
            velocity: (now.vector_to_world(velocity) + carried).to_array().into(),
            yaw,
            pitch,
            frame: 0,
            ..*asked
        })
    }

    pub fn predict_transfer(&mut self, asked: &EntityTransfer) -> bool {
        if !self.joined || self.dead || self.me.vehicle.is_some() || !asked.valid() || asked.token == 0 {
            return false;
        }
        let Some(target) = self.transfer_placed(asked) else { return false };
        let target = &target;
        // One crossing at a time. Until the server has answered the last, the step that would
        // cross is not taken: gone on, the player would be past the opening in the wrong world,
        // and fast enough along a short way between two openings that is every time.
        if self.prediction.is_some() {
            self.player.pos = self.player.prev;
            return false;
        }
        let source = self.here.world.dim;
        let pos = crate::world::dvec(target.position);
        let target_world = if target.dimension == source {
            Some(&self.here.world)
        } else {
            self.surfaces
                .scenes
                .get(&target.dimension)
                .map(|s| &s.world)
        };
        let bounds = self.player.dims();
        if target_world.is_none_or(|world| {
            [-bounds.half_width, bounds.half_width]
                .into_iter()
                .any(|dx| {
                    [0., bounds.height].into_iter().any(|dy| {
                        [-bounds.half_width, bounds.half_width]
                            .into_iter()
                            .any(|dz| !world.cube_shown(crate::world::cube_of((pos + DVec3::new(dx, dy, dz)).floor().as_ivec3())))
                    })
                })
        }) {
            return false;
        }
        // Even if a frame missed the normal 20 Hz send, the server must see the segment crossing the plane.
        self.conn.send(
            self.player
                .move_message(self.player.landed, self.player.jumped),
        );
        // If nothing on the server makes that crossing a transfer, it says so and this is undone
        // at once rather than when the wait runs out.
        self.conn
            .send(ToServer::TransferExpected { token: target.token });
        let player = self.player.clone();
        let scene = SceneTransition::begin(self, target.dimension, pos, target.yaw, target.pitch);
        self.place_transfer(target, None);
        self.prediction =
            Some(Box::new(Pending { started: Instant::now(), player, scene, target: *target, asked: *asked, deferred: Vec::new() }));
        log::trace!(target: "surface_trace", "frame={} event=predict token={} dim={} pos={pos:?}", self.surfaces.frame, target.token, target.dimension);
        true
    }

    pub(super) fn foreign_prediction(&self) -> bool {
        self.prediction_source().is_some()
    }

    pub(super) fn prediction_source(&self) -> Option<u32> {
        self.prediction
            .as_ref()
            .map(|p| p.scene.source)
            .filter(|dim| *dim != self.here.world.dim)
    }

    fn place_transfer(&mut self, target: &EntityTransfer, frame: Option<(u64, DVec3)>) {
        let (pos, frame) = self.arrival_at_frame(crate::world::dvec(target.position), frame);
        self.player.place_transfer(pos, frame, target);
        self.refresh_transfer_camera();
    }

    fn refresh_transfer_camera(&mut self) {
        self.view.terrain.forget_depth();
        let p = &self.player;
        self.hand_view = (p.pitch, p.yaw);
        self.last_frame = None;
        self.last_smooth = p.pos;
        (self.me.pos, self.me.target) = (p.pos, p.pos);
        self.me.surface_pos = p.pos;
        (self.me.body_yaw, self.me.body_target) = (p.yaw, p.yaw);
        self.target = None;
        self.target_entity = None;
        self.surfaces.target = None;
        self.surfaces.actor = None;
        self.sync_me();
        self.cameras.transferred(self.camera());
        self.update_camera(&Input::default(), 0.0);
    }

    pub(super) fn expire_prediction(&mut self, fwd: &mut Vec<terrain::In>) {
        if self
            .prediction
            .as_ref()
            .is_some_and(|p| p.started.elapsed() >= TIMEOUT || p.deferred.len() >= 8192)
        {
            self.rollback_transfer(fwd);
        }
    }

    fn rollback_transfer(&mut self, fwd: &mut Vec<terrain::In>) {
        let Some(p) = self.prediction.take() else { return };
        let source = p.scene.source;
        self.flush_terrain(fwd);
        p.scene.rollback(self);
        let yaw_delta = angle_diff(self.player.yaw, p.target.yaw);
        let pitch_delta = self.player.pitch - p.target.pitch;
        let relocation = self.player.relocation.wrapping_add(1);
        self.player = p.player;
        self.player.relocation = relocation;
        self.player.yaw += yaw_delta;
        self.player.pitch = (self.player.pitch + pitch_delta).clamp(-FRAC_PI_2, FRAC_PI_2);
        self.refresh_transfer_camera();
        log::trace!(target: "surface_trace", "frame={} event=rollback token={} dim={}", self.surfaces.frame, p.target.token, source);
        for msg in p.deferred {
            self.receive_message(msg, fwd);
        }
    }

    pub(super) fn transfer_message(&mut self, msg: ToClient, fwd: &mut Vec<terrain::In>) -> Option<ToClient> {
        match msg {
            ToClient::Transferred { serial, token, dim, pos, yaw, pitch, velocity, frame } => {
                let authoritative = EntityTransfer {
                    token,
                    dimension: dim,
                    position: pos.to_array().into(),
                    velocity: velocity.to_array().into(),
                    frame: 0,
                    yaw,
                    pitch,
                };
                if (dim as usize) >= content().dims.len() || !authoritative.valid() {
                    return None;
                }
                let reply = TransferReply::after(self.last_transfer_serial, serial, authoritative, |arrival| {
                    if self
                        .prediction
                        .as_ref()
                        .is_some_and(|p| p.target.token != token || p.target.dimension != dim)
                    {
                        self.rollback_transfer(fwd);
                    }
                    if let Some(p) = self.prediction.take() {
                        let expected = crate::world::dvec(p.target.position);
                        // Sent onto a structure and landed on it, the two places are compared on
                        // the structure, where the client has it now: it has it a little behind
                        // the server, and that is no miss, nor is how far it has carried the
                        // player since.
                        let on_deck = frame
                            .filter(|f| f.0 == p.asked.frame)
                            .and_then(|(id, rel)| {
                                let place = self
                                    .here
                                    .entities
                                    .get(&id)?
                                    .known(self.body_tick(self.body_clock));
                                Some((place.to_world(crate::world::dvec(p.asked.position)), place.to_world(rel)))
                            });
                        let (expected, pos) = on_deck.unwrap_or((expected, pos));
                        let now = reconciled_position(expected, self.player.pos, pos);
                        let prev = reconciled_position(expected, self.player.prev, pos);
                        let continued = expected.distance_squared(pos) <= 4.0;
                        if continued {
                            self.last_smooth += pos - expected;
                            self.player.pos = now;
                            self.player.prev = prev;
                            self.player.yaw += angle_diff(yaw, p.target.yaw);
                            self.player.pitch = (self.player.pitch + pitch - p.target.pitch).clamp(-FRAC_PI_2, FRAC_PI_2);
                            self.player.vel += (velocity - crate::world::dvec(p.target.velocity)) / crate::world::TPS as f64;
                        } else {
                            self.place_transfer(&arrival, frame);
                        }
                        for packet in p.deferred {
                            if replayed_after_transfer(&packet) {
                                self.receive_message(packet, fwd);
                            }
                        }
                        p.scene.commit(self, fwd);
                    } else {
                        self.flush_terrain(fwd);
                        let scene = SceneTransition::begin(self, dim, pos, yaw, pitch);
                        self.place_transfer(&arrival, frame);
                        scene.commit(self, fwd);
                    }
                    log::trace!(target: "surface_trace", "frame={} event=ack serial={serial} token={token} dim={dim} pos={pos:?}", self.surfaces.frame);
                    self.player
                        .move_message(self.player.landed, self.player.jumped)
                });
                reply.send(&mut self.last_transfer_serial, &mut self.conn);
                None
            }
            ToClient::TransferDenied { token } => {
                if self
                    .prediction
                    .as_ref()
                    .is_some_and(|p| p.target.token == token)
                {
                    self.rollback_transfer(fwd);
                }
                None
            }
            // Whatever else says where the player is altogether ends a crossing still waited for.
            packet if packet.scope() == Scope::Session => {
                if self.prediction.is_some() {
                    self.rollback_transfer(fwd);
                }
                Some(packet)
            }
            // The visual destination can receive its remote LOD data before the transfer verdict.
            // Packets for the authoritative source stay in wire order for a possible rollback.
            msg @ (ToClient::Edits { dim, .. } | ToClient::LodColumns { dim, .. }) if dim == self.here.world.dim => Some(msg),
            msg => match &mut self.prediction {
                Some(p) if held_by_prediction(&msg, p.scene.source != self.here.world.dim) => {
                    p.deferred.push(msg);
                    None
                }
                _ => Some(msg),
            },
        }
    }
}

/// Whether a crossing still waited for keeps `msg` until the server's verdict; `foreign`: the
/// crossing shows another dimension than the one the server still has the player in. Decided by
/// what the message is about (`Scope`), which every message declares: a new one is held or not by
/// its declaration, and a new scope does not compile until it is decided here.
fn held_by_prediction(msg: &ToClient, foreign: bool) -> bool {
    match msg.scope() {
        // The world the server meant is not the one shown. The dimensions it names are kept in
        // step with it, in the order of the wire, for the way back.
        Scope::World | Scope::Dim => foreign || demand_snapshot(msg),
        // The body is ahead of the server's: what the server does to it is done to the one the
        // verdict leaves.
        Scope::Body => true,
        // Ends the wait (`Client::transfer_message`).
        Scope::Session => false,
        Scope::Global => false,
    }
}

/// Whether a message held is taken once the server has confirmed the crossing. A rollback takes
/// them all.
fn replayed_after_transfer(msg: &ToClient) -> bool {
    match msg.scope() {
        // Right for the dimension it names whenever it comes: the client has both dimensions,
        // each with the entities the server told of it, and the server goes on from there.
        Scope::Dim => !demand_snapshot(msg),
        // Was about the world left.
        Scope::World => false,
        Scope::Body => !stated_by_transfer(msg),
        // Never held.
        Scope::Session | Scope::Global => false,
    }
}

/// What the server asks to be generated around the views it knew: of the place the player was
/// seen from when it was sent, though it names dimensions. Held by a crossing within one
/// dimension too, and not taken after the verdict: the server follows that with the whole demand
/// of the arrival.
fn demand_snapshot(msg: &ToClient) -> bool {
    matches!(msg, ToClient::SurfaceTerrain { .. })
}

/// Pushes and turns the server gave the body before it moved it: the transfer's own velocity and
/// look come after them and stand for them.
fn stated_by_transfer(msg: &ToClient) -> bool {
    matches!(msg, ToClient::Knock { .. } | ToClient::Velocity { .. } | ToClient::SetVelocity(_) | ToClient::Look(_))
}

#[cfg(test)]
#[path = "../../tests/support/transfer_serial.rs"]
mod tests;
