//! Quads for openings that only get their fog and were never drawn. Such an opening has no pass
//! of its own to keep one in: a wall of openings past what a frame draws costs a quad each.

use super::*;

#[derive(Default)]
pub(super) struct Seals {
    /// By frame in flight, taken in order each frame.
    buffers: Vec<Vec<BufferId>>,
    taken: usize,
}

impl Seals {
    /// The most openings a frame closes this way.
    const MOST: usize = 512;

    pub(super) fn begin(&mut self) {
        self.taken = 0;
    }

    /// A quad buffer for one more opening closed without a pass this frame, while there are any.
    pub(super) fn take(&mut self, gpu: &mut dyn Backend, frame: &FrameInfo) -> Option<BufferId> {
        self.buffers.resize_with(gpu.frames_in_flight(), Vec::new);
        let buffers = &mut self.buffers[frame.slot];
        if self.taken == buffers.len() {
            if buffers.len() == Self::MOST {
                return None;
            }
            buffers.push(gpu.create_buffer(size_of::<Quad>() as u64, usage::STORAGE | usage::HOST, "surface seal"));
        }
        self.taken += 1;
        Some(buffers[self.taken - 1])
    }

    pub(super) fn destroy(&mut self, gpu: &mut dyn Backend) {
        for buffer in self.buffers.drain(..).flatten() {
            gpu.destroy_buffer(buffer);
        }
    }
}
