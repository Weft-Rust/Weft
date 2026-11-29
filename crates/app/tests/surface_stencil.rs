//! Read back a slanted aperture, its nested aperture and a foreground occluder using
//! the game's actual shader and depth/stencil attachments on each Windows backend.
#![cfg(windows)]

use weft_render::*;
use winit::{dpi::PhysicalSize, event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows, window::Window};

fn quad(gpu: &mut dyn Backend, left: f32, right: f32, radius: f32, depth: f32, color: [f32; 4]) -> BufferId {
    // Ten 32-byte aperture vertices, followed by where the image lies, the veil, sampling flags and clear color.
    let mut words = [0f32; 128];
    for (i, (x, y)) in [(left, -radius), (right, -radius), (right, radius), (left, radius)]
        .into_iter()
        .enumerate()
    {
        let w = 4.0 + 2.0 * x;
        words[i * 8..i * 8 + 4].copy_from_slice(&[x * w, y * (1. - x * 0.25) * w, (depth + x * 0.05) * w, w]);
    }
    words[124..].copy_from_slice(&color);
    let bytes: Vec<_> = words.into_iter().flat_map(f32::to_ne_bytes).collect();
    let b = gpu.create_buffer(bytes.len() as u64, usage::STORAGE, "test aperture");
    gpu.write_buffer(b, 0, &bytes);
    b
}

fn pixels(gpu: &mut dyn Backend) {
    assert!(gpu.supports_stencil(), "{} lacks depth32/stencil8", gpu.name());
    let shader = Shader::from_wgsl(
        "surface",
        concat!(
            include_str!("../../engine/assets/shaders/surface_view.wgsl"),
            r#"
@fragment
fn stripes(input: Vertex) -> Fragment {
    let blue = select(1.0, 0.0, (u32(input.position.x) & 1u) != 0u);
    return Fragment(vec4(0.0, 0.0, blue, 1.0), 0.1);
}"#
        ),
    )
    .unwrap();
    let make = |gpu: &mut dyn Backend, label, entry, write, compare, op| {
        gpu.create_stencil_pipeline(
            &PipelineDesc {
                label,
                shader: &shader,
                vertex: "vs",
                fragment: Some(entry),
                color: Some(Format::Surface),
                depth: Some(DepthState { write, compare }),
                blend: Blend::None,
                cull_back: false,
                topology: Topology::Triangles,
            },
            op,
        )
        .unwrap()
    };
    let enter = make(gpu, "enter", "fs_solid", false, Compare::GreaterEqual, StencilOp::Enter);
    let clear = make(gpu, "clear", "fs_clear", true, Compare::Always, StencilOp::Keep);
    let leave = make(gpu, "leave", "fs_solid", true, Compare::Always, StencilOp::Leave);
    let solid = make(gpu, "solid", "fs_solid", true, Compare::GreaterEqual, StencilOp::Keep);
    let detail = make(gpu, "one-pixel detail", "stripes", true, Compare::GreaterEqual, StencilOp::Keep);
    let outer = quad(gpu, -0.75, 0.75, 0.75, 0.5, [0., 1., 0., 1.]);
    let inner = quad(gpu, -0.30, 0.30, 0.30, 0.4, [0., 0., 1., 1.]);
    let wall = quad(gpu, -1., 1., 1., 0.15, [1., 0., 0., 1.]);
    let foreground = quad(gpu, -0.60, -0.40, 1., 0.85, [1., 1., 1., 1.]);
    let (width, height) = gpu.surface_size();
    let depth = gpu.create_texture(&TextureDesc { width, height, mips: 1, format: Format::Depth32, render_target: true }, "test depth");
    let depth_copy = gpu.create_buffer(u64::from(width) * u64::from(height) * 4, usage::STORAGE | usage::READBACK, "parent depth readback");
    gpu.prepare_uploads();
    for _ in 0..4 {
        let frame = gpu.begin_frame().expect("acquire test frame");
        let mut list = CommandList::default();
        list.push(Cmd::BeginPass { color: Some((Target::Surface, Some([1., 0., 0., 1.]))), depth: Some((depth, Some(0.))) });
        let draw = |list: &mut CommandList, p, b| {
            list.pipeline(p);
            list.bind(0, b);
            list.draw(6, 1);
        };
        draw(&mut list, solid, foreground);
        draw(&mut list, enter, outer);
        list.push(Cmd::StencilReference(1));
        draw(&mut list, clear, outer);
        draw(&mut list, enter, inner);
        list.push(Cmd::StencilReference(2));
        draw(&mut list, clear, inner);
        draw(&mut list, detail, wall);
        draw(&mut list, leave, inner);
        list.push(Cmd::StencilReference(1));
        draw(&mut list, leave, outer);
        list.push(Cmd::StencilReference(0));
        draw(&mut list, solid, wall);
        list.push(Cmd::EndPass);
        list.push(Cmd::CopyDepthToBuffer { depth, buffer: depth_copy, offset: 0 });
        gpu.request_capture();
        gpu.end_frame(&list);
        let shot = gpu.take_capture().expect("GPU readback");
        for x in shot.width / 2 - 4..shot.width / 2 + 4 {
            let i = ((shot.height / 2 * shot.width + x) * 4) as usize;
            assert_eq!(&shot.rgba[i..i + 3], &[0, 0, if x % 2 == 0 { 255 } else { 0 }], "one-pixel detail across both frames");
        }
        for (fraction, expected) in [(0.05, [255, 0, 0]), (0.25, [255, 255, 255]), (0.67, [0, 255, 0])] {
            let x = (frame.width as f32 * fraction) as u32;
            let i = ((shot.height / 2 * shot.width + x) * 4) as usize;
            assert_eq!(&shot.rgba[i..i + 3], &expected, "{} at x={x}", gpu.name());
        }
    }
    gpu.wait_idle();
    for p in [enter, clear, leave, solid, detail] {
        gpu.destroy_pipeline(p);
    }
    for b in [outer, inner, wall, foreground] {
        gpu.destroy_buffer(b);
    }
    gpu.destroy_buffer(depth_copy);
    gpu.destroy_texture(depth);
}

#[test]
#[ignore = "requires a Windows graphics session with Vulkan and wgpu"]
fn nested_portal_pixels_and_parent_depth_on_both_backends() {
    let event_loop = EventLoop::builder().with_any_thread(true).build().unwrap();
    #[allow(deprecated)]
    let window = event_loop
        .create_window(
            Window::default_attributes()
                .with_visible(false)
                .with_inner_size(PhysicalSize::new(128, 128)),
        )
        .unwrap();
    let desc = BackendDesc { window: &window, width: 128, height: 128, debug: false, vsync: false, cache: None };
    pixels(&mut weft_vulkan::VulkanBackend::new(&desc).unwrap());
    pixels(&mut weft_wgpu::WgpuBackend::new(&desc).unwrap());
}
