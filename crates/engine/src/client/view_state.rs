//! What the renderers keep for one camera between its frames, together for the camera whose it
//! is. A renderer has what is the same whatever the camera (pipelines, models, textures, caches
//! by content) and is handed one of these to draw with: buffers a frame's draws read once the
//! frame is recorded, what goes on from the camera's last frame, caches fitted around it.

use weft_render::{Backend, BufferId};

use super::entity_render::ActorView;
use super::sky::SkyView;
use super::wake::WakeView;
use super::weather::WeatherView;
use super::world_render::TerrainView;

/// One camera's state in the terrain, entity (and with it the model), sky, weather and wake
/// renderers, and the scene its passes go by.
#[derive(Default)]
pub struct ViewState {
    pub terrain: TerrainView,
    /// The camera's `Scene`, one buffer per frame in flight.
    pub(super) scene_bufs: Vec<BufferId>,
    pub actors: ActorView,
    pub sky: SkyView,
    pub weather: WeatherView,
    pub(super) wake: WakeView,
}

impl ViewState {
    /// `terrain` goes before this, with the renderer that holds its tiles
    /// (`WorldRenderer::release_view`).
    pub fn destroy(&mut self, gpu: &mut dyn Backend) {
        for b in self.scene_bufs.drain(..) {
            gpu.destroy_buffer(b);
        }
        self.actors.destroy(gpu);
        self.sky.destroy(gpu);
        self.weather.destroy(gpu);
        self.wake.destroy(gpu);
    }
}
