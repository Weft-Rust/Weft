//! Puts the recorded views of a frame in the order their commands run.

use super::*;

pub(super) struct RecordedView {
    pub(super) index: usize,
    pub(super) parent: Option<usize>,
    pub(super) reference: u32,
    pub(super) mask: Option<Masks>,
    pub(super) parent_scissor: Cmd,
    pub(super) quad: BufferId,
    pub(super) count: u32,
    /// Its pass, whose state keeps the copy of its depth.
    pub(super) slot: usize,
    /// Where its world is drawn: a picture of its own, or the one of the view around it.
    pub(super) target: ViewTarget,
    pub(super) world: Recorded,
}

#[derive(Clone, Copy)]
pub(super) struct Masks {
    pub(super) enter: PipelineId,
    pub(super) clear: PipelineId,
    pub(super) leave: PipelineId,
}

/// The recorded views of a frame, by their place in its plan, while their commands are put
/// in order.
pub(super) struct Joined<'a> {
    pub(super) views: Vec<Option<RecordedView>>,
    /// The views seen inside each, the last planned first.
    pub(super) inside: Vec<Vec<usize>>,
    /// What each drew of the views inside it that were not recorded: sealed or kept images.
    pub(super) own: Vec<CommandList>,
    pub(super) texture: PipelineId,
    /// What copies the depth of a view drawn into a picture of its own, and the passes whose
    /// states keep the copies.
    pub(super) occlusion: &'a Occlusion,
    pub(super) passes: &'a mut [Pass],
}

impl Joined<'_> {
    /// Puts view `index` and all inside it into `list`, the list of the view around it. A view
    /// drawn to a texture becomes passes of its own in `early`, after those it shows.
    pub(super) fn put(&mut self, index: usize, gpu: &mut dyn Backend, list: &mut CommandList, early: &mut CommandList) {
        let Some(RecordedView { reference, mask, parent_scissor, quad, count, slot, target, mut world, .. }) = self.views[index].take()
        else {
            return;
        };
        // What is seen inside the view follows its solid part, and what is laid over that part
        // is laid over them too.
        world.opaque.append(&mut self.own[index]);
        for child in std::mem::take(&mut self.inside[index]) {
            self.put(child, gpu, &mut world.opaque, early);
        }
        if let Some(mask) = mask {
            aperture(list, mask.enter, quad, count);
            list.push(Cmd::StencilReference(reference + 1));
            aperture(list, mask.clear, quad, count);
            play(list, gpu, None, &target, &mut world);
            aperture(list, mask.leave, quad, count);
            list.push(Cmd::StencilReference(reference));
            list.push(parent_scissor);
        } else {
            let depth = Some((self.occlusion, &mut self.passes[slot].view.terrain));
            play(early, gpu, depth, &target, &mut world);
            aperture(list, self.texture, quad, count);
        }
    }
}

pub(super) fn aperture(list: &mut CommandList, pipe: PipelineId, quad: BufferId, count: u32) {
    list.pipeline(pipe);
    list.bind(0, quad);
    list.draw(count, 1);
}
