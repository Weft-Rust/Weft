//! How much of a frame its views may take, from what the last frames cost.

use std::time::Duration;

pub(super) struct Budget {
    /// What recording a view took in each of the last frames that had one: its terrain, actors
    /// and sky. A view is expected to take the least of them, so that slow frames (a scene
    /// drawn for the first time) count only once they are all there is.
    costs: [Duration; 8],
    cost_at: usize,
    /// Seconds the GPU took over each of the last frames; the least of them is what it is
    /// taken to need, for the same reason.
    gpu_seconds: [f64; 8],
    frames: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self { costs: [Duration::from_micros(200); 8], cost_at: 0, gpu_seconds: [0.; 8], frames: 0 }
    }
}

impl Budget {
    /// Takes in the seconds the GPU spent on the last frame. Gives what the views of this one
    /// may take: `most`, or less when the GPU leaves less of the frame.
    pub(super) fn allowance(&mut self, gpu_seconds: f64, most: Duration) -> Duration {
        self.gpu_seconds[self.frames % self.gpu_seconds.len()] = gpu_seconds;
        self.frames = self.frames.wrapping_add(1);
        let needed = self.gpu_seconds.into_iter().fold(f64::INFINITY, f64::min);
        most.min(Duration::from_secs_f64((crate::client::FRAME_TARGET - needed).max(0.)))
    }

    /// What recording one view is expected to take.
    pub(super) fn expected(&self) -> Duration {
        self.costs.into_iter().min().unwrap_or_default()
    }

    /// A frame's views took `cost` each.
    pub(super) fn record(&mut self, cost: Duration) {
        self.costs[self.cost_at % self.costs.len()] = cost;
        self.cost_at = self.cost_at.wrapping_add(1);
    }
}
