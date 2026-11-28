//! What the renderers keep for one camera between its frames, together for the camera whose it
//! is. A renderer has what is the same whatever the camera (pipelines, models, textures, caches
//! by content) and is handed one of these to draw with: buffers a frame's draws read once the
//! frame is recorded, what goes on from the camera's last frame, caches fitted around it.

use weft_render::{Backend, BufferId};

use super::entity_render::ActorView;
use super::entity_render::body_section::BodyBuffers;
use super::sky::SkyView;
use super::wake::WakeView;
use super::weather::WeatherView;
use super::world_render::TerrainView;
use crate::gpu_layout::Scene;

/// One camera's state in the terrain, entity (and with it the model), sky, weather and wake
/// renderers, and the scene its passes go by. The main camera has one, and so has every view
/// through a surface: `Client::record_world` records the world of either with it.
#[derive(Default)]
pub struct ViewState {
    pub terrain: TerrainView,
    /// The camera's `Scene`, one buffer per frame in flight.
    pub(super) scene_bufs: Vec<BufferId>,
    pub actors: ActorView,
    /// The halves of the player's body an opening cuts, each as this camera shows it.
    pub(super) body: Vec<BodyBuffers>,
    pub sky: SkyView,
    pub weather: WeatherView,
    pub(super) wake: WakeView,
}

impl ViewState {
    /// The state of a camera that stands elsewhere than the one the world is loaded around: its
    /// cubes are picked from the region lists (`TerrainView::regions`).
    pub(super) fn elsewhere() -> Self {
        Self { terrain: TerrainView::regions(), ..Self::default() }
    }

    /// The buffer of the camera's `Scene` in frame slot `slot`.
    pub(super) fn scene_buf(&mut self, gpu: &mut dyn Backend, slot: usize) -> BufferId {
        while self.scene_bufs.len() < gpu.frames_in_flight() {
            self.scene_bufs.push(gpu.create_buffer(
                size_of::<Scene>() as u64,
                weft_render::usage::STORAGE | weft_render::usage::HOST,
                "scene",
            ));
        }
        self.scene_bufs[slot]
    }

    /// `terrain` goes before this: with the renderer that holds its tiles
    /// (`WorldRenderer::release_view`) where it keeps distant terrain, by itself where it has
    /// none.
    pub fn destroy(&mut self, gpu: &mut dyn Backend) {
        for b in self.scene_bufs.drain(..) {
            gpu.destroy_buffer(b);
        }
        self.actors.destroy(gpu);
        for buffers in &mut self.body {
            buffers.destroy(gpu);
        }
        self.body.clear();
        self.sky.destroy(gpu);
        self.weather.destroy(gpu);
        self.wake.destroy(gpu);
    }
}
