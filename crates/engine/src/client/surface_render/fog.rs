//! Quads for openings that only get their fog and were never drawn. Such an opening has no pass
//! of its own to keep one in: a wall of openings past what a frame draws costs a quad each.

use super::*;

#[derive(Default)]
pub(super) struct Seals {
    /// By frame in flight, taken in order each frame.
    buffers: Vec<Vec<BufferId>>,
    taken: usize,
    /// The views closed this way in this frame and in the one before, by their paths.
    now: rustc_hash::FxHashSet<u64>,
    before: rustc_hash::FxHashSet<u64>,
}

fn key(path: &[(u32, u64)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    path.hash(&mut hasher);
    hasher.finish()
}

impl Seals {
    /// The most openings a frame closes this way.
    const MOST: usize = 512;

    pub(super) fn begin(&mut self) {
        self.taken = 0;
        std::mem::swap(&mut self.now, &mut self.before);
        self.now.clear();
    }

    /// Whether the view along `path` stood closed this way in the frame before.
    pub(super) fn stood(&self, path: &[(u32, u64)]) -> bool {
        self.before.contains(&key(path))
    }

    /// A quad buffer for one more opening closed without a pass this frame, while there are any:
    /// that of the view along `path`.
    pub(super) fn take(&mut self, gpu: &mut dyn Backend, frame: &FrameInfo, path: &[(u32, u64)]) -> Option<BufferId> {
        self.buffers.resize_with(gpu.frames_in_flight(), Vec::new);
        let buffers = &mut self.buffers[frame.slot];
        if self.taken == buffers.len() {
            if buffers.len() == Self::MOST {
                return None;
            }
            buffers.push(gpu.create_buffer(size_of::<Quad>() as u64, usage::STORAGE | usage::HOST, "surface seal"));
        }
        self.taken += 1;
        self.now.insert(key(path));
        Some(buffers[self.taken - 1])
    }

    pub(super) fn destroy(&mut self, gpu: &mut dyn Backend) {
        for buffer in self.buffers.drain(..).flatten() {
            gpu.destroy_buffer(buffer);
        }
    }
}
