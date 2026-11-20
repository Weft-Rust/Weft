//! Puts the recorded views of a frame in the order their commands run.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Masks {
    pub(super) enter: PipelineId,
    pub(super) clear: PipelineId,
    pub(super) leave: PipelineId,
}

pub(super) fn aperture(list: &mut CommandList, pipe: PipelineId, quad: BufferId, count: u32) {
    list.pipeline(pipe);
    list.bind(0, quad);
    list.draw(count, 1);
}
