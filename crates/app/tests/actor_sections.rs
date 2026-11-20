//! Read both halves back from the production model and item pipelines.
#![cfg(windows)]
use weft_engine::{
    assets::Assets,
    client::entity_render::{EFFECT_HOOK, HOOK},
    gpu_layout::{GpuBone, GpuBox, GpuCorner, GpuCuboid, Instance, Scene, bind, box_mode},
    packs,
};
use weft_render::*;
use winit::{dpi::PhysicalSize, event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows, window::Window};

fn upload<T: bytemuck::Pod>(gpu: &mut dyn Backend, values: &[T]) -> BufferId {
    let data = bytemuck::cast_slice(values);
    let b = gpu.create_buffer(data.len() as u64, usage::STORAGE, "test geometry");
    gpu.write_buffer(b, 0, data);
    b
}
fn test_pixels(gpu: &mut dyn Backend) {
    let assets = Assets::new([("core".into(), std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine/assets"))], vec![]);
    let (model, _) = packs::compose(&assets, "model.wgsl", &[(&HOOK, &[]), (&EFFECT_HOOK, &[])]).unwrap();
    let item = packs::shader(&assets, "entity.wgsl").unwrap();
    let pipe = |gpu: &mut dyn Backend, shader: &Shader, vertex| {
        gpu.create_pipeline(&PipelineDesc {
            label: "model section test",
            shader,
            vertex,
            fragment: Some("fs"),
            color: Some(Format::Surface),
            depth: None,
            blend: Blend::None,
            cull_back: false,
            topology: Topology::Triangles,
        })
        .unwrap()
    };
    let model_pipe = pipe(gpu, &model, "vs");
    let item_pipe = pipe(gpu, &item, "vs_item");
    let white =
        gpu.create_texture(&TextureDesc { width: 1, height: 1, mips: 1, format: Format::Rgba8Unorm, render_target: false }, "white");
    gpu.write_texture(white, 0, &[255; 4]);
    let tex = gpu.texture_index(white);
    let rows = |x| [[1., 0., 0., x], [0., 1., 0., 0.], [0., 0., 1., 0.]];
    let section = |i| if i == 0 { [1., 0.05, 0., 0.5] } else { [-1., -0.05, 0., 0.5] };
    // The two copies are one block apart. Only the centre strip passes through
    // the finite opening; material above and below it stays with the source.
    let clip = |i| [3 * i, 1, 0, i];
    let mask =
        upload(gpu, &[[1f32, 0.05, 0., 0.5], [0., 4., 0., 0.], [0., 0., 1., 0.], [1., 0.05, 0., -0.5], [0., 4., 0., 0.], [0., 0., 1., 0.]]);
    let scene = upload(
        gpu,
        &[Scene {
            view_proj: [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.], [0., 0., 0., 1.]],
            params: [10., 20., 1., 0.],
            ..Default::default()
        }],
    );
    let bones = upload(gpu, &[-0.5, 0.5].map(|x| GpuBone { rows: rows(x) }));
    let skin = |i| Instance {
        section: section(i),
        clip_range: clip(i),
        bones: i,
        roles: 1,
        color: [1.; 3],
        light: u32::MAX,
        glow: u32::MAX,
        tex,
        tex_size: [1.; 2],
        ..Default::default()
    };
    let mesh_layers = upload(gpu, &[0, 1].map(skin));
    let cube_layers = upload(gpu, &[0, 1].map(|i| Instance { cuboid_count: 1, ..skin(i) }));
    let cube = upload(gpu, &[GpuCuboid { origin: [-0.35, -0.5, 0.5], size: [0.7, 1., 0.1], ..Default::default() }]);
    let corners = upload(
        gpu,
        &[(-0.35, -0.5), (0.35, -0.5), (0.35, 0.5), (-0.35, -0.5), (0.35, 0.5), (-0.35, 0.5)]
            .map(|(x, y)| GpuCorner { pos: [x, y, 0.5], ..Default::default() }),
    );
    let boxes = upload(
        gpu,
        &[0, 1].map(|i| GpuBox {
            rows: rows(i as f32 - 0.5),
            section: section(i),
            clip_range: clip(i),
            ids2: [0, u32::MAX, 0, 0],
            ..Default::default()
        }),
    );
    let geom = upload(
        gpu,
        &[GpuBox {
            rows: [[0.7, 0., 0., -0.35], [0., 1., 0., -0.5], [0., 0., 0.1, 0.5]],
            color: [1.; 4],
            ids: [0, box_mode::SOLID, 0, 0],
            ..Default::default()
        }],
    );
    let glow = upload(gpu, &[u32::MAX]);
    gpu.prepare_uploads();
    for mode in 0..3 {
        let frame = gpu.begin_frame().unwrap();
        let mut list = CommandList::default();
        list.push(Cmd::BeginPass { color: Some((Target::Surface, Some([0., 0., 0., 1.]))), depth: None });
        if mode == 2 {
            list.pipeline(item_pipe);
            for (binding, b) in [
                (bind::entity::BOXES, boxes),
                (bind::entity::SECTION_ROWS, mask),
                (bind::entity::SCENE, scene),
                (bind::entity::GLOW_MAP, glow),
                (bind::entity::ITEM_BOXES, geom),
            ] {
                list.bind(binding, b);
            }
        } else {
            list.pipeline(model_pipe);
            for (binding, b) in [
                (bind::model::INSTANCES, if mode == 0 { mesh_layers } else { cube_layers }),
                (bind::model::SCENE, scene),
                (bind::model::CUBOIDS, cube),
                (bind::model::CORNERS, corners),
                (bind::model::BONES, bones),
                (bind::model::SECTION_ROWS, mask),
            ] {
                list.bind(binding, b);
            }
        }
        list.draw(if mode == 0 { 6 } else { 36 }, 2);
        list.push(Cmd::EndPass);
        gpu.request_capture();
        gpu.end_frame(&list);
        let image = gpu.take_capture().unwrap();
        for (x, y, visible) in
            [(0.15, 0.5, false), (0.35, 0.5, true), (0.65, 0.5, true), (0.85, 0.5, false), (0.15, 0.3, true), (0.65, 0.3, false)]
        {
            let at = (((frame.height as f32 * y) as u32 * frame.width + (frame.width as f32 * x) as u32) * 4) as usize;
            assert_eq!(image.rgba[at] > 0, visible, "{} mode={mode} at {x}", gpu.name());
        }
    }
    gpu.wait_idle();
    for buffer in [mask, scene, bones, mesh_layers, cube_layers, cube, corners, boxes, geom, glow] {
        gpu.destroy_buffer(buffer);
    }
    gpu.destroy_texture(white);
    gpu.destroy_pipeline(model_pipe);
    gpu.destroy_pipeline(item_pipe);
}
#[test]
#[ignore = "requires a Windows graphics session with Vulkan and wgpu"]
fn skeletal_mesh_cuboid_and_item_obey_complementary_planes() {
    let events = EventLoop::builder().with_any_thread(true).build().unwrap();
    #[allow(deprecated)]
    let window = events
        .create_window(
            Window::default_attributes()
                .with_visible(false)
                .with_inner_size(PhysicalSize::new(128, 128)),
        )
        .unwrap();
    let desc = BackendDesc { window: &window, width: 128, height: 128, debug: false, vsync: false, cache: None };
    test_pixels(&mut weft_vulkan::VulkanBackend::new(&desc).unwrap());
    test_pixels(&mut weft_wgpu::WgpuBackend::new(&desc).unwrap());
}
