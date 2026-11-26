//! Apply authoritative transfers from the ordered server stream.
use super::{scene_transition::SceneTransition, *};
use weft_abi::EntityTransfer;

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
    fn place_transfer(&mut self, target: &EntityTransfer, frame: Option<(u64, DVec3)>) {
        let (pos, frame) = self.arrival_at_frame(crate::world::dvec(target.position), frame);
        self.player.place_transfer(pos, frame, target);
        self.refresh_transfer_camera();
    }

    fn refresh_transfer_camera(&mut self) {
        let p = &self.player;
        self.hand_view = (p.pitch, p.yaw);
        self.last_frame = None;
        self.last_smooth = p.pos;
        (self.me.pos, self.me.target) = (p.pos, p.pos);
        self.me.surface_pos = p.pos;
        (self.me.body_yaw, self.me.body_target) = (p.yaw, p.yaw);
        self.target = None;
        self.target_entity = None;
        self.sync_me();
        self.cameras.transferred(self.camera());
        self.update_camera(&Input::default(), 0.0);
    }

    pub(super) fn transfer_message(&mut self, msg: ToClient, fwd: &mut Vec<terrain::In>) -> Option<ToClient> {
        match msg {
            ToClient::Transferred { serial, token, dim, pos, yaw, pitch, velocity, frame } => {
                let authoritative = EntityTransfer {
                    token,
                    dimension: dim,
                    position: pos.to_array().into(),
                    velocity: velocity.to_array().into(),
                    yaw,
                    pitch,
                };
                if (dim as usize) >= content().dims.len() || !authoritative.valid() {
                    return None;
                }
                let reply = TransferReply::after(self.last_transfer_serial, serial, authoritative, |arrival| {
                    self.flush_terrain(fwd);
                    let scene = SceneTransition::begin(self, dim, pos, yaw, pitch);
                    self.place_transfer(&arrival, frame);
                    scene.commit(self, fwd);
                    log::trace!(target: "surface_trace", "frame={} event=ack serial={serial} token={token} dim={dim} pos={pos:?}", self.surfaces.frame);
                    self.player
                        .move_message(self.player.landed, self.player.jumped)
                });
                reply.send(&mut self.last_transfer_serial, &mut self.conn);
                None
            }
            msg => Some(msg),
        }
    }
}

#[cfg(test)]
#[path = "../../tests/support/transfer_serial.rs"]
mod tests;
