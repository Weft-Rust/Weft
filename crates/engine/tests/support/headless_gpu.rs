//! Graphics device for exercising real client frames without a window. Only mapped host
//! buffers need backing memory; meshes and pipeline handles still follow their normal lifetime.
use weft_render::*;

#[derive(Default)]
pub struct HeadlessGpu {
    buffers: Vec<(usize, Vec<u8>)>,
    pub buffer_names: Vec<String>,
    pub pipeline_names: Vec<String>,
    pub scene_buffers: Vec<BufferId>,
    pub gpu_ms: Vec<f32>,
    pub stencil: bool,
    /// By texture id, from 1.
    pub texture_names: Vec<String>,
    pub destroyed_textures: u32,
    /// Bytes given to `write_buffer`.
    pub written: u64,
}

impl HeadlessGpu {
    /// What a buffer holds, as far as it was written.
    #[allow(dead_code)]
    pub fn mapped_bytes(&self, id: BufferId) -> &[u8] {
        &self.buffers[id.0 as usize].1
    }
}

impl Backend for HeadlessGpu {
    fn gpu_times(&self) -> &[f32] {
        &self.gpu_ms
    }
    fn name(&self) -> &str {
        "headless test"
    }
    fn frames_in_flight(&self) -> usize {
        2
    }
    fn surface_size(&self) -> (u32, u32) {
        (64, 64)
    }
    fn resize(&mut self, _: u32, _: u32) {}
    fn set_vsync(&mut self, _: bool) {}
    fn create_buffer(&mut self, size: u64, _: u32, label: &str) -> BufferId {
        let id = self.buffers.len() as u32;
        self.buffers.push((size as usize, Vec::new()));
        self.buffer_names.push(label.into());
        if label == "scene" {
            self.scene_buffers.push(BufferId(id));
        }
        BufferId(id)
    }
    fn mapped(&mut self, id: BufferId) -> &mut [u8] {
        let (size, bytes) = &mut self.buffers[id.0 as usize];
        bytes.resize(*size, 0);
        bytes
    }
    fn write_buffer(&mut self, id: BufferId, offset: u64, data: &[u8]) {
        self.written += data.len() as u64;
        // Keep the device-only geometry inspected by terrain and posed-model regression tests.
        if matches!(self.buffer_names[id.0 as usize].as_str(), "face page" | "model cuboids" | "cube table" | "lod mask" | "ready chunks") {
            let bytes = &mut self.buffers[id.0 as usize].1;
            let start = offset as usize;
            bytes.resize(bytes.len().max(start + data.len()), 0);
            bytes[start..start + data.len()].copy_from_slice(data);
        }
    }
    fn destroy_buffer(&mut self, id: BufferId) {
        self.buffers[id.0 as usize] = (0, Vec::new());
    }
    fn create_texture(&mut self, _: &TextureDesc, label: &str) -> TextureId {
        self.texture_names.push(label.into());
        TextureId(self.texture_names.len() as u32)
    }
    fn write_texture(&mut self, _: TextureId, _: u32, _: &[u8]) {}
    fn texture_index(&self, id: TextureId) -> u32 {
        id.0
    }
    fn destroy_texture(&mut self, _: TextureId) {
        self.destroyed_textures += 1;
    }
    fn supports_stencil(&self) -> bool {
        self.stencil
    }
    fn create_stencil_pipeline(&mut self, desc: &PipelineDesc, _: StencilOp) -> Result<PipelineId, Error> {
        self.create_pipeline(desc)
    }
    fn create_pipeline(&mut self, desc: &PipelineDesc) -> Result<PipelineId, Error> {
        self.pipeline_names.push(desc.label.into());
        Ok(PipelineId(self.pipeline_names.len() as u32))
    }
    fn create_compute(&mut self, desc: &ComputeDesc) -> Result<PipelineId, Error> {
        self.pipeline_names.push(desc.label.into());
        Ok(PipelineId(self.pipeline_names.len() as u32))
    }
    fn destroy_pipeline(&mut self, _: PipelineId) {}
    fn prepare_uploads(&mut self) {}
    fn begin_frame(&mut self) -> Option<FrameInfo> {
        Some(FrameInfo { width: 64, height: 64, slot: 0 })
    }
    fn end_frame(&mut self, _: &CommandList) -> bool {
        true
    }
    fn request_capture(&mut self) {}
    fn take_capture(&mut self) -> Option<Capture> {
        None
    }
    fn wait_idle(&mut self) {}
}
