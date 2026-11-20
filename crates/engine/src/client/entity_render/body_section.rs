//! Replay the visible first-person world geometry into a continuation of the same eye.
//! Mesh tables and textures belong to the primary renderer. Per-view uploads outlive GPU submission.
use super::{EntityRenderer, Instance};
use crate::gpu_layout::{GpuBox, bind, frame_buffer, rows};
use glam::Mat4;
use weft_render::*;

#[derive(Default)]
pub(in crate::client) struct BodyGeometry {
    /// Translation from the camera-aligned first-person pose back to the entity's world pose.
    pub(super) world_offset: glam::Vec3,
    pub(super) models: crate::client::models::ModelGeometry,
    pub(super) items: Vec<(u64, GpuBox)>,
}

impl BodyGeometry {
    pub(super) fn clear(&mut self) {
        self.models.tables = None;
        self.models.bones.clear();
        self.models.layers.clear();
        self.items.clear();
    }
}

type Slots = Vec<(BufferId, u32)>;

#[derive(Default)]
pub(in crate::client) struct BodyBuffers {
    layers: Slots,
    bones: Slots,
    sections: Slots,
    items: Slots,
}

impl BodyBuffers {
    pub(in crate::client) fn destroy(&mut self, gpu: &mut dyn Backend) {
        for slots in [&mut self.layers, &mut self.bones, &mut self.items, &mut self.sections] {
            for (buffer, _) in slots.drain(..) {
                gpu.destroy_buffer(buffer);
            }
        }
    }
}

pub(super) fn upload<T: bytemuck::Pod>(
    gpu: &mut dyn Backend,
    slots: &mut Slots,
    slot: usize,
    values: impl ExactSizeIterator<Item = T>,
    label: &str,
) -> BufferId {
    let count = values.len();
    let buffer = frame_buffer(gpu, slots, slot, count as u32, size_of::<T>() as u64, usage::STORAGE, label);
    for (out, value) in gpu.mapped(buffer)[..count * size_of::<T>()]
        .chunks_exact_mut(size_of::<T>())
        .zip(values)
    {
        out.copy_from_slice(bytemuck::bytes_of(&value));
    }
    buffer
}

impl EntityRenderer {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::client) fn draw_section_images(
        &self,
        view: &super::ActorView,
        gpu: &mut dyn Backend,
        list: &mut CommandList,
        buffers: &mut Vec<BodyBuffers>,
        slot: usize,
        scene: BufferId,
        glow: BufferId,
        sections: &crate::client::actor_sections::Sections,
        halves: &[(crate::client::actor_sections::Half, bool)],
        feet: glam::DVec3,
        primary_origin: glam::DVec3,
        eye: glam::DVec3,
        light: &impl Fn(glam::IVec3) -> u32,
    ) {
        while buffers.len() < halves.len() {
            buffers.push(BodyBuffers::default());
        }
        for (&(half, first_person), buffer) in halves.iter().zip(buffers) {
            let mut rows = Vec::new();
            let range = sections.mask(half, eye, &mut rows);
            let origin = if first_person { primary_origin } else { primary_origin + view.crossing_body.world_offset.as_dvec3() };
            let offset = half.map_point(feet, origin) - eye;
            let transform = Mat4::from_rotation_translation(half.rotation.as_quat(), offset.as_vec3());
            self.draw_body_section(
                &view.crossing_body,
                gpu,
                list,
                buffer,
                slot,
                scene,
                glow,
                transform,
                half.plane(eye),
                rows,
                range,
                first_person,
                light((half.position + glam::DVec3::Y * 0.5).floor().as_ivec3()),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_body_section(
        &self,
        crossing: &BodyGeometry,
        gpu: &mut dyn Backend,
        list: &mut CommandList,
        buffers: &mut BodyBuffers,
        slot: usize,
        scene: BufferId,
        glow: BufferId,
        transform: Mat4,
        plane: [f32; 4],
        rows_for_clip: Vec<[f32; 4]>,
        clip_range: [u32; 4],
        first_person: bool,
        light: u32,
    ) {
        let body = &crossing.models;
        let Some((cuboids, corners)) = body.tables else { return };
        let mask = upload(gpu, &mut buffers.sections, slot, rows_for_clip.into_iter(), "body section apertures");
        if !body.layers.is_empty() {
            let layers = upload(
                gpu,
                &mut buffers.layers,
                slot,
                body.layers.iter().map(|layer| Instance {
                    roles: if first_person { layer.eye_roles.unwrap_or(0) } else { layer.instance.roles },
                    clip_range,
                    section: plane,
                    light,
                    ..layer.instance
                }),
                "section layers",
            );
            let bones = upload(gpu, &mut buffers.bones, slot, body.bones.iter().map(|m| rows(transform * *m)), "section bones");
            list.pipeline(self.model_pipe);
            list.bind(bind::model::SECTION_ROWS, mask);
            list.bind(bind::model::SCENE, scene);
            list.bind(bind::model::INSTANCES, layers);
            list.bind(bind::model::BONES, bones);
            list.bind(bind::model::CUBOIDS, cuboids);
            list.bind(bind::model::CORNERS, corners);
            for (index, layer) in body.layers.iter().enumerate() {
                if first_person && layer.eye_roles.is_none() {
                    continue;
                }
                list.push(Cmd::Draw { vertices: layer.vertices, instances: 1, first_vertex: 0, first_instance: index as u32 });
            }
        }
        if let Some((geometry, _, _)) = self.item_buf.filter(|_| !crossing.items.is_empty()) {
            let items = upload(
                gpu,
                &mut buffers.items,
                slot,
                crossing.items.iter().map(|(_, item)| {
                    let [a, b, c] = item.rows;
                    let local = Mat4::from_cols_array_2d(&[a, b, c, [0., 0., 0., 1.]]).transpose();
                    let mut projected = GpuBox { clip_range, section: plane, rows: rows(transform * local), ..*item };
                    projected.ids2[1] = light;
                    projected
                }),
                "section items",
            );
            list.pipeline(self.item_pipe);
            list.bind(bind::entity::SECTION_ROWS, mask);
            list.bind(bind::entity::SCENE, scene);
            list.bind(bind::entity::GLOW_MAP, glow);
            list.bind(bind::entity::ITEM_BOXES, geometry);
            list.bind(bind::entity::BOXES, items);
            self.draw_item_runs(list, &crossing.items, 0);
        }
    }
}
