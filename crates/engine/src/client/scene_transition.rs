//! Activation and lifetime of a prepared scene while it serves as the primary view.
use super::*;
use std::time::{Duration, Instant};

/// A scene shown in place of the dimension the player was in, until the transfer is confirmed
/// or rolled back. Both dimensions keep what the server told of them: it goes on telling of
/// each by name, whichever of them is shown.
#[must_use = "the activated scene must be committed or rolled back"]
pub(super) struct SceneTransition {
    pub(super) source: u32,
    destination: u32,
}

impl SceneTransition {
    pub(super) fn begin(client: &mut Client, destination: u32, position: DVec3, yaw: f32, pitch: f32) -> Self {
        let source = client.here.world.dim;
        client.promote_surface_lod(destination, position, yaw, pitch);
        client.exchange_scene(destination, false);
        Self { source, destination }
    }

    pub(super) fn rollback(self, client: &mut Client) {
        client.exchange_scene(self.source, true);
        let generation = client
            .surfaces
            .scenes
            .get(&self.destination)
            .map_or(0, |s| s.generation);
        client
            .surfaces
            .lods
            .rollback(&mut client.lod, &mut client.view.terrain.lod, generation);
    }

    pub(super) fn commit(self, client: &mut Client, fwd: &mut Vec<terrain::In>) {
        let source = client.surfaces.scenes.get_mut(&self.source);
        let generation = source.as_ref().map_or(0, |s| s.generation);
        client.surfaces.lods.commit(self.source, generation);
        if self.source == client.here.world.dim {
            fwd.push(terrain::In::HoldFocus);
            return;
        }
        // What the server sent of either world is with its terrain thread, some of it kept back
        // for the cubes around it: the player is there before those come.
        if let Some(scene) = source {
            let _ = scene.terrain.tx.send(terrain::In::HandOverSent);
        }
        client.here.terrain_view = (IVec3::MAX, 0);
        fwd.push(terrain::In::HandOverSent);
    }
}

impl Client {
    /// Shows the scene of `dim` in place of the dimension shown, which is kept as a scene in
    /// turn: for a transfer there, or `back` from one that was not confirmed. The two
    /// dimensions change places whole, each with the entities and blocks the server told of
    /// it; what follows says what else does, and what becomes of each part of a scene and of a
    /// dimension by it.
    fn exchange_scene(&mut self, dim: u32, back: bool) {
        if dim == self.here.world.dim {
            return;
        }
        let former_dim = self.here.world.dim;
        let mut scene = self
            .surfaces
            .scenes
            .remove(&dim)
            .unwrap_or_else(|| remote_scene::RemoteScene::new(dim, self.seed, &self.here.terrain));
        std::mem::swap(&mut self.here, &mut scene.dim);
        // The scene is the former dimension's from here on.
        let remote_scene::RemoteScene { dim: former, surfaces, placed, framed, wire_power, center, rate, clock_received, generation } =
            &mut scene;
        // The views of surfaces are kept beside the dimension shown, with where they are placed.
        std::mem::swap(surfaces, &mut self.surfaces.views);
        std::mem::swap(placed, &mut self.surfaces.placed);
        std::mem::swap(framed, &mut self.surfaces.framed);
        // Wire keeps the power the server said it has in either world: it says so once. The
        // renderer has it for the world shown, and draws that world's wire from nothing, as it
        // does the particles and the wakes. The wire on bodies stays: those of both dimensions
        // are kept, and drawn on.
        let power = std::mem::replace(wire_power, self.wires.take_power());
        self.particles.clear();
        self.wires.clear_world();
        self.wake_render.clear();
        self.wires.restore_power(power);
        *center = crate::world::cube_of(self.player.pos.floor().as_ivec3());
        // The clock of a scene runs from when the server last said the time, the one of the
        // dimension shown counts ticks since.
        let since = clock_received.elapsed().as_secs_f64() * self.tick_rate;
        let counted = Duration::try_from_secs_f64(former.since_time / self.tick_rate).unwrap_or_default();
        *clock_received = Instant::now()
            .checked_sub(counted)
            .unwrap_or_else(Instant::now);
        *rate = self.tick_rate as u32;
        // The renderer knows the meshes it keeps of a scene by its generation: the former
        // dimension is a scene it has not seen.
        let cache =
            client_dim::SceneCache { render: &mut self.render, former: remote_scene::RemoteScene::next_generation(), shown: *generation };
        *generation = cache.former;
        self.here
            .shown_in_place_of(former, cache, since, self.tick_rate, back);
        self.surfaces.scenes.insert(former_dim, scene);
        // What is the player's or the listener's is let go or found again, as on a teleport.
        self.forget_place();
        self.weather_id = self.weather_at(self.player.pos);
        self.environment_of_here();
    }
}
