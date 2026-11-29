//! Pixel readback of the production LOD discard predicate on a partially ready column.
#![cfg(windows)]
use weft_render::*;
use winit::{dpi::PhysicalSize, event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows, window::Window};

fn verify(gpu: &mut dyn Backend) {
    let world = include_str!("../../engine/assets/shaders/world.wgsl");
    let (predicate, _) = world[world.find("fn shown_by_cubes(").unwrap()..]
        .split_once("fn lod_fade_visible")
        .unwrap();
    let shader = Shader::from_wgsl(
        "LOD coverage readback",
        &format!(
            r#"
struct Globals {{ cam_cube: vec4<i32>, extra: vec4<u32> }}
@group(1) @binding(0) var<storage, read> g: Globals;
@group(1) @binding(1) var<storage, read> lod_mask: array<u32>;
@group(1) @binding(2) var<storage, read> ready_chunks: array<vec4<u32>>;
{predicate}
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
    let xy = array(vec2(-1.,-1.), vec2(3.,-1.), vec2(-1.,3.));
    return vec4(xy[i],0.,1.);
}}
@fragment fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {{
    // Two adjacent cube heights, opaque ground and translucent surface.
    let pos = vec3(-7.,select(-8.,8.,p.x >= 32.),8.);
    if shown_by_cubes(pos,select(0u,1u,p.y >= 32.)) {{ discard; }}
    return vec4(1.,0.,0.,1.);
}}"#
        ),
    )
    .unwrap();
    let pipeline = gpu
        .create_pipeline(&PipelineDesc {
            label: "LOD coverage",
            shader: &shader,
            vertex: "vs",
            fragment: Some("fs"),
            color: Some(Format::Surface),
            depth: None,
            blend: Blend::None,
            cull_back: false,
            topology: Topology::Triangles,
        })
        .unwrap();
    let mut storage = |words: &[u32]| {
        let b = gpu.create_buffer((words.len() * 4) as u64, usage::STORAGE, "coverage fixture");
        gpu.write_buffer(b, 0, bytemuck::cast_slice(words));
        b
    };
    let globals = storage(&[0; 8]);
    let columns = storage(&[0; 2]);
    // Cube (-1,-1,0) belongs to group (-1,-1,0), bit 31, hash slot 0 of 2.
    let lo = u32::MAX;
    let chunks = storage(&[lo, lo, 0, 0, lo, lo, 0, 0, lo, lo, 0, 1 << 31, 0, 0, 0, 0]);
    for (label, radius, ready) in [("primary", 0u32, true), ("surface", 3, true), ("outside surface draw", 1, false), ("return", 0, true)] {
        gpu.begin_frame().unwrap();
        gpu.write_buffer(globals, 16, bytemuck::bytes_of(&radius));
        let mut list = CommandList::default();
        list.push(Cmd::BeginPass { color: Some((Target::Surface, Some([0., 1., 0., 1.]))), depth: None });
        list.pipeline(pipeline);
        list.bind(0, globals);
        list.bind(1, columns);
        list.bind(2, chunks);
        list.push(Cmd::Draw { vertices: 3, instances: 1, first_vertex: 0, first_instance: 0 });
        list.push(Cmd::EndPass);
        gpu.request_capture();
        gpu.end_frame(&list);
        let image = gpu.take_capture().unwrap();
        for y in [8, 48] {
            for (x, hidden) in [(8, ready), (48, false)] {
                let i = ((image.width * y + x) * 4) as usize;
                let expected = if hidden { [0, 255, 0] } else { [255, 0, 0] };
                assert_eq!(image.rgba[i..i + 3], expected, "{} {label} ({x},{y})", gpu.name());
            }
        }
    }
    gpu.wait_idle();
    gpu.destroy_pipeline(pipeline);
    for b in [globals, columns, chunks] {
        gpu.destroy_buffer(b);
    }
}

#[test]
#[ignore = "requires a Windows graphics session with Vulkan and wgpu"]
fn ready_chunk_masks_only_its_own_volume() {
    let events = EventLoop::builder().with_any_thread(true).build().unwrap();
    #[allow(deprecated)]
    let window = events
        .create_window(
            Window::default_attributes()
                .with_visible(false)
                .with_inner_size(PhysicalSize::new(64, 64)),
        )
        .unwrap();
    let desc = BackendDesc { window: &window, width: 64, height: 64, debug: false, vsync: false, cache: None };
    verify(&mut weft_vulkan::VulkanBackend::new(&desc).unwrap());
    verify(&mut weft_wgpu::WgpuBackend::new(&desc).unwrap());
}
