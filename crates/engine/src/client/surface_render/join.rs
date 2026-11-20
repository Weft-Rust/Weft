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
    pub(super) opaque: CommandList,
    pub(super) translucent: CommandList,
}

#[derive(Clone, Copy)]
pub(super) struct Masks {
    pub(super) enter: PipelineId,
    pub(super) clear: PipelineId,
    pub(super) leave: PipelineId,
}

/// The recorded views of a frame, by their place in its plan, while their commands are put
/// in order.
pub(super) struct Joined {
    pub(super) views: Vec<Option<RecordedView>>,
    /// The views seen inside each, the last planned first.
    pub(super) inside: Vec<Vec<usize>>,
    /// What each drew of the views inside it that were not recorded: sealed or kept images.
    pub(super) own: Vec<CommandList>,
    pub(super) texture: PipelineId,
}

impl Joined {
    /// Puts view `index` and all inside it into `list`, the list of the view around it. A view
    /// drawn to a texture becomes a pass of its own in `early`, after those it shows.
    pub(super) fn put(&mut self, index: usize, list: &mut CommandList, early: &mut CommandList) {
        let Some(RecordedView { reference, mask, parent_scissor, quad, count, mut opaque, mut translucent, .. }) = self.views[index].take()
        else {
            return;
        };
        let inside = std::mem::take(&mut self.inside[index]);
        if let Some(mask) = mask {
            aperture(list, mask.enter, quad, count);
            list.push(Cmd::StencilReference(reference + 1));
            aperture(list, mask.clear, quad, count);
            list.append(&mut opaque);
            list.append(&mut self.own[index]);
            for child in inside {
                self.put(child, list, early);
            }
            list.append(&mut translucent);
            aperture(list, mask.leave, quad, count);
            list.push(Cmd::StencilReference(reference));
            list.push(parent_scissor);
        } else {
            opaque.append(&mut self.own[index]);
            for child in inside {
                self.put(child, &mut opaque, early);
            }
            opaque.append(&mut translucent);
            early.append(&mut opaque);
            early.push(Cmd::EndPass);
            aperture(list, self.texture, quad, count);
        }
    }
}

pub(super) fn aperture(list: &mut CommandList, pipe: PipelineId, quad: BufferId, count: u32) {
    list.pipeline(pipe);
    list.bind(0, quad);
    list.draw(count, 1);
}
