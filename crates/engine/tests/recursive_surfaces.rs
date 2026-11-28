//! Check nested stencil scopes and the retained boundary image of two facing frames.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;
#[path = "support/surface_fixture.rs"]
mod surface_fixture;

use glam::{DVec3, IVec3};
use headless_gpu::HeadlessGpu;
use weft_abi::{SceneInterest, SurfaceView, data::bytes_of};
use weft_engine::client::record::Recorded;
use weft_engine::{
    client::{Client, textures::GameTextures},
    content::content,
    input::Input,
    net::{EntityView, ToClient, local_pair},
};
use weft_render::{Cmd, CommandList, FrameInfo, Target};

fn holder(id: u64, kind: u32, pos: DVec3) -> EntityView {
    EntityView {
        id,
        kind,
        pos,
        has_space: false,
        yaw: 0.,
        pitch: 0.,
        body_yaw: 0.,
        born: 0,
        strode: 0.,
        stride: 0.,
        rotation: None,
        hidden_mode: false,
    }
}

fn components(pos: DVec3, half: f64, destination: u32) -> Vec<(u32, Vec<u8>)> {
    let c = content();
    let facing = if pos.z < 0. { 1. } else { -1. };
    let surface = SurfaceView { center: pos.to_array(), half_right: [half * facing, 0., 0.], half_up: [0., half, 0.] };
    let interest = SceneInterest {
        dimension: weft_abi::fnv(c.dims[destination as usize].name.as_bytes()),
        target: pos.to_array(),
        ..Default::default()
    };
    vec![(c.ids.surface_view.unwrap(), bytes_of(&surface)), (c.ids.scene_interest.unwrap(), bytes_of(&interest))]
}

fn chain(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures, slot: usize) -> (usize, Option<u32>, bool) {
    chain_after(game, gpu, tex, slot, 0.)
}

/// The views one list of commands shows: how deep the ones drawn into it through the stencil
/// go, and each one put on it as a picture, with the depth it is put at.
struct Shown {
    stencil: u32,
    pictures: Vec<(u32, u32)>,
}

fn shown(gpu: &HeadlessGpu, cmds: &[Cmd]) -> Shown {
    let mut out = Shown { stencil: 0, pictures: Vec::new() };
    let (mut reference, mut entered) = (0u32, 0u32);
    let mut pipe = String::new();
    let mut buffer = None;
    for cmd in cmds {
        match *cmd {
            Cmd::SetPipeline(p) => pipe.clone_from(&gpu.pipeline_names[p.0 as usize - 1]),
            Cmd::StencilReference(n) => {
                assert_eq!(reference.abs_diff(n), 1);
                reference = n;
                assert_eq!(reference, entered);
                out.stencil = out.stencil.max(n);
            }
            Cmd::BindBuffer { binding: 0, buffer: b, .. } => buffer = Some(b),
            Cmd::Draw { .. } if pipe == "surface enter" => {
                assert_eq!(reference, entered);
                entered += 1;
            }
            Cmd::Draw { .. } if pipe == "surface leave" => {
                assert_eq!(reference, entered);
                entered -= 1;
            }
            Cmd::Draw { .. } if pipe == "surface clear" => assert!(reference > 0),
            Cmd::Draw { .. } if pipe == "surface view" => {
                let b = gpu.mapped_bytes(buffer.unwrap());
                let at = b.len() - 40;
                out.pictures
                    .push((reference, u32::from_ne_bytes(b[at..at + 4].try_into().unwrap())));
            }
            _ => {}
        }
    }
    assert_eq!((reference, entered), (0, 0), "parent depth and stencil restored");
    out
}

/// The commands that draw into picture `image` this frame: both of its passes.
fn drawn_into(early: &CommandList, image: u32) -> Vec<Cmd> {
    let mut out = Vec::new();
    let mut inside = false;
    for cmd in &early.cmds {
        match *cmd {
            Cmd::BeginPass { color: Some((Target::Texture(t), _)), .. } => inside = t.0 == image,
            Cmd::BeginPass { .. } => inside = false,
            Cmd::EndPass => inside = false,
            _ if inside => out.push(*cmd),
            _ => {}
        }
    }
    out
}

/// How many views deep the pictures and stencil levels of `cmds` go.
fn levels(gpu: &HeadlessGpu, early: &CommandList, cmds: &[Cmd]) -> u32 {
    let here = shown(gpu, cmds);
    here.pictures
        .iter()
        .map(|&(at, image)| at + 1 + levels(gpu, early, &drawn_into(early, image)))
        .fold(here.stencil, u32::max)
}

/// The frame `dt` seconds after the last: how deep its views go, the image kept at the cache
/// boundary, and whether that image was drawn again.
fn chain_after(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures, slot: usize, dt: f64) -> (usize, Option<u32>, bool) {
    game.update(gpu, tex, &mut Input::default(), dt);
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 512, height: 512, slot }, tex, &[], true, &mut recorded);
    let main = &recorded.opaque;
    let roots = shown(gpu, &main.cmds);
    assert_eq!(roots.stencil, 0, "a view the player looks at straight has a target of its own");
    // The view inside the first is drawn into its target through the stencil. The one inside
    // that is the cache boundary: a picture again.
    let mut image = None;
    for &(_, root) in &roots.pictures {
        let inside = shown(gpu, &drawn_into(&early, root));
        for (at, boundary) in inside.pictures {
            assert_eq!(at, 1, "the second view is drawn into the first one's target");
            image = Some(boundary);
        }
    }
    let updated = early
        .cmds
        .iter()
        .any(|cmd| matches!(*cmd, Cmd::BeginPass { color: Some((Target::Texture(t), _)), .. } if Some(t.0) == image));
    (levels(gpu, &early, &main.cmds) as usize, image, updated)
}

/// Each root starts its scene by setting the scissor to its visible window.
fn root_widths(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures) -> Vec<u32> {
    game.update(gpu, tex, &mut Input::default(), 0.);
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 512, height: 512, slot: 0 }, tex, &[], true, &mut recorded);
    let main = &recorded.opaque;
    let mut widths: Vec<u32> = shown(gpu, &main.cmds)
        .pictures
        .iter()
        .filter_map(|&(_, image)| {
            drawn_into(&early, image)
                .iter()
                .find_map(|cmd| if let Cmd::Scissor { w, .. } = cmd { Some(*w) } else { None })
        })
        .collect();
    widths.sort_unstable();
    widths
}

#[test]
fn two_facing_frames_repeat_until_the_visible_opening_or_frame_budget_runs_out() {
    let (cache, assets) = surface_fixture::load("recursive-surfaces");
    let c = content();
    let dim = |name: &str| c.dims.iter().position(|d| d.name == name).unwrap() as u32;
    let kind = c
        .game
        .entities
        .iter()
        .position(|e| e.name == "testmod:return_view")
        .unwrap() as u32;
    let origin = dim("base:overworld");
    for other in [origin, dim("testmod:mars")] {
        let mut gpu = HeadlessGpu::default();
        gpu.stencil = true;
        let tex = GameTextures::new(&mut gpu, c, &assets);
        let (net, mut server) = local_pair();
        let mut game = Client::new(&mut gpu, &assets, &tex, &cache, net, 1, None).unwrap();
        let start = DVec3::new(0., 80., 0.);
        let a = start + DVec3::new(0., 1.62, -4.);
        let b = start + DVec3::new(0., 1.62, 4.);
        server.send(ToClient::PrepareJoin { dim: origin, pos: start, seed: 7, look: [0.; 2] });
        server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });
        server.send(ToClient::Spawn { dim: origin, list: vec![holder(2, kind, a)] });
        server.send(ToClient::SharedComponents {
            dim: origin,
            list: components(a, 2., other)
                .into_iter()
                .map(|(k, v)| (2, k, v))
                .collect(),
        });
        if other == origin {
            server.send(ToClient::Spawn { dim: origin, list: vec![holder(3, kind, b)] });
        }
        for half in [2., 0.001] {
            let bytes = components(b, half, origin);
            if other == origin {
                server.send(ToClient::SharedComponents { dim: origin, list: bytes.into_iter().map(|(k, v)| (3, k, v)).collect() });
            } else {
                // The holder of the far frame is told as any entity is, of the dimension it is in.
                server.send(ToClient::SurfaceScene { dim: other, centers: vec![IVec3::new(0, 5, 0)] });
                server.send(ToClient::Spawn { dim: other, list: vec![holder(3, kind, b)] });
                server.send(ToClient::SharedComponents { dim: other, list: bytes.into_iter().map(|(k, v)| (3, k, v)).collect() });
            }
            let mut best = 0;
            let mut last_image = None;
            for _ in 0..12 {
                let (levels, image, updated) = chain(&mut game, &mut gpu, &tex, 0);
                best = best.max(levels);
                if updated {
                    last_image = image;
                }
                assert!(best <= 8, "cycle must be bounded");
                if half > 1. && best >= 3 {
                    break;
                }
            }
            if half > 1. {
                assert!(best >= 3, "missing A → B → A in dimension {other}, depth {best}");
                // Room for two views: the third keeps the image it had.
                weft_engine::settings::set("surface_views", 2.);
                // Fog closes over the views past them first.
                for i in 0..2 {
                    chain_after(&mut game, &mut gpu, &tex, i % 2, 0.5);
                }
                let warm = last_image.expect("cache boundary was rendered");
                for i in 0..6 {
                    let (levels, image, updated) = chain(&mut game, &mut gpu, &tex, i % 2);
                    assert_eq!(levels, 3, "two native-resolution stencil layers and the retained image");
                    assert_eq!(image, Some(warm), "static camera reuses the warm boundary across frame slots");
                    assert!(!updated, "a frame without room for it must not refresh the boundary");
                }
                game.player.yaw += 0.05;
                let (levels, image, updated) = chain(&mut game, &mut gpu, &tex, 0);
                assert_eq!(levels, 2, "the first two apertures remain visible after turning");
                assert_eq!(image, None, "a different camera must not see the previous cached scene");
                assert!(!updated);
                game.player.yaw -= 0.05;
                // With none allowed every opening stands closed with fog, the nearest too.
                weft_engine::settings::set("surface_views", 0.);
                let mut levels = usize::MAX;
                for i in 0..6 {
                    levels = chain_after(&mut game, &mut gpu, &tex, i % 2, 0.5).0 as usize;
                }
                assert_eq!(levels, 0, "views drawn with none allowed");
                weft_engine::settings::set("surface_views", 12.);
                for i in 0..4 {
                    chain_after(&mut game, &mut gpu, &tex, i % 2, 0.5);
                }
                // A frame the GPU has no time left in keeps the view the player looks at; fog
                // closes over those inside it, and clears once there is time again.
                gpu.gpu_ms.push(32.);
                let mut levels = 0;
                // Only once the GPU has been that slow for a while, not for one frame.
                for i in 0..12 {
                    levels = chain_after(&mut game, &mut gpu, &tex, i % 2, 0.5).0;
                }
                assert_eq!(levels, 1, "views kept open in a frame with no time for them");
                gpu.gpu_ms.clear();
                for i in 0..4 {
                    levels = chain_after(&mut game, &mut gpu, &tex, i % 2, 0.5).0;
                }
                assert!(levels >= 3, "views stayed closed with time for them again: {levels}");
            } else {
                assert_eq!(best, 1, "subpixel inner frame must not allocate a descendant");
            }
        }

        if other == origin {
            // Ten small displays beside B are all visible through A. Their combined
            // pass requests must not starve the much larger continuation of B.
            let display = c
                .game
                .entities
                .iter()
                .position(|e| e.name == "testmod:survey_display")
                .unwrap() as u32;
            server.send(ToClient::SharedComponents {
                dim: origin,
                list: components(b, 2., origin)
                    .into_iter()
                    .map(|(k, v)| (3, k, v))
                    .collect(),
            });
            for i in 0..10 {
                let id = 10 + i;
                let pos = b + DVec3::new(2.7 + (i % 2) as f64 * 0.6, (i / 2) as f64 * 0.5 - 1., 0.);
                server.send(ToClient::Spawn { dim: origin, list: vec![holder(id, display, pos)] });
                let mut parts = components(pos, 0.13, origin);
                let interest = SceneInterest {
                    dimension: weft_abi::fnv(c.dims[origin as usize].name.as_bytes()),
                    target: [0., 80., 200.],
                    ..Default::default()
                };
                parts[1].1 = bytes_of(&interest);
                server.send(ToClient::SharedComponents { dim: origin, list: parts.into_iter().map(|(k, v)| (id, k, v)).collect() });
            }
            // A level deeper is drawn once the measured cost of those before it has settled,
            // and how many frames that takes depends on the machine. A view the frame had no
            // room for stays closed for a second, so the frames are a while apart.
            let best = (0..120)
                .map(|i| chain_after(&mut game, &mut gpu, &tex, i % 2, 0.1).0)
                .find(|&levels| levels == 8);
            assert_eq!(best, Some(8), "side displays starved the visible corridor");
            // Two opaque displays with empty destination scenes. Check the actual root
            // draws, including a partially exposed edge and a disabled foreground display.
            let surface = c.ids.surface_view.unwrap();
            server.send(ToClient::SharedComponents {
                dim: origin,
                list: (2..=3)
                    .chain(10..20)
                    .map(|id| (id, surface, bytes_of(&SurfaceView::default())))
                    .collect(),
            });
            let eye = start + DVec3::Y * 1.62;
            for (id, z) in [(21, -2.), (22, -4.)] {
                let pos = eye + DVec3::Z * z;
                server.send(ToClient::Spawn { dim: origin, list: vec![holder(id, display, pos)] });
                let interest = SceneInterest {
                    dimension: weft_abi::fnv(c.dims[origin as usize].name.as_bytes()),
                    target: [0., 80., -200.],
                    ..Default::default()
                };
                server
                    .send(ToClient::SharedComponents { dim: origin, list: vec![(id, c.ids.scene_interest.unwrap(), bytes_of(&interest))] });
            }
            let opening =
                |x, z| SurfaceView { center: (eye + DVec3::new(x, 0., z)).to_array(), half_right: [1., 0., 0.], half_up: [0., 1., 0.] };
            let foreground = opening(0., -2.);
            server.send(ToClient::SharedComponents {
                dim: origin,
                list: vec![(21, surface, bytes_of(&foreground)), (22, surface, bytes_of(&opening(0., -4.)))],
            });
            let nearest = root_widths(&mut game, &mut gpu, &tex);
            assert_eq!(nearest.len(), 1, "fully occluded display was rendered");
            server.send(ToClient::SharedComponents { dim: origin, list: vec![(22, surface, bytes_of(&opening(1.5, -4.)))] });
            let edge = root_widths(&mut game, &mut gpu, &tex);
            assert_eq!(edge.len(), 2, "visible strip was culled");
            server.send(ToClient::SharedComponents { dim: origin, list: vec![(21, surface, bytes_of(&SurfaceView::default()))] });
            let uncovered = root_widths(&mut game, &mut gpu, &tex);
            assert_eq!(uncovered.len(), 1);
            assert!(
                edge[0] > 0 && edge[0] < uncovered[0] / 2,
                "the hidden part of a display still consumed pixels: {edge:?} vs {uncovered:?}"
            );
            server.send(ToClient::SharedComponents {
                dim: origin,
                list: vec![(21, surface, bytes_of(&foreground)), (22, surface, bytes_of(&foreground))],
            });
            assert_eq!(root_widths(&mut game, &mut gpu, &tex).len(), 2, "coplanar apertures have no strict depth order");
            server.send(ToClient::SharedComponents {
                dim: origin,
                list: vec![
                    (21, c.ids.scene_interest.unwrap(), bytes_of(&SceneInterest::default())),
                    (22, surface, bytes_of(&opening(0., -4.))),
                ],
            });
            let inactive = root_widths(&mut game, &mut gpu, &tex);
            assert_eq!(inactive.len(), 1, "an inactive near view cannot occlude a valid one");
            assert!(inactive[0].abs_diff(uncovered[0]) <= 2);
        }
    }
}
