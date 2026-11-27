//! What the renderers keep for one camera between its frames, together for the camera whose it
//! is. A renderer has what is the same whatever the camera (pipelines, models, textures, caches
//! by content) and is handed one of these to draw with: buffers a frame's draws read once the
//! frame is recorded, what goes on from the camera's last frame, caches fitted around it.

use weft_render::Backend;

use super::entity_render::ActorView;
use super::sky::SkyView;
use super::wake::WakeView;
use super::weather::WeatherView;

/// One camera's state in the entity (and with it the model), sky, weather and wake renderers.
#[derive(Default)]
pub struct ViewState {
    pub actors: ActorView,
    pub sky: SkyView,
    pub weather: WeatherView,
    pub(super) wake: WakeView,
}

impl ViewState {
    pub fn destroy(&mut self, gpu: &mut dyn Backend) {
        self.actors.destroy(gpu);
        self.sky.destroy(gpu);
        self.weather.destroy(gpu);
        self.wake.destroy(gpu);
    }
}
