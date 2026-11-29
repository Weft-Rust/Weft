//! A view whose camera is in a liquid is drawn under that liquid's air, whichever dimension it
//! shows, and the player's own camera stays under its own.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;
#[path = "support/surface_fixture.rs"]
mod surface_fixture;

use glam::{DVec3, IVec3};
use headless_gpu::HeadlessGpu;
use std::sync::Arc;
use weft_abi::{SceneInterest, SurfaceView, data::bytes_of};
use weft_engine::client::record::Recorded;
use weft_engine::{
    client::{Client, textures::GameTextures},
    content::{AIR, content},
    gpu_layout::Scene,
    input::Input,
    net::{EntityView, ToClient, local_pair},
    world::Cube,
};
use weft_render::{Backend, CommandList, FrameInfo};

/// Where the fog of a liquid begins and ends, by the layer every liquid has (`core:liquid`).
const LIQUID_FOG: [f32; 2] = [-8., 96.];

/// A frame, and where the fog begins and ends in each scene recorded so far: the main camera's
/// first, then those of the views, a buffer for each frame in flight.
fn fogs(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures) -> Vec<[f32; 2]> {
    game.update(gpu, tex, &mut Input::default(), 0.);
    game.update_environment(tex, 0., false);
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 512, height: 512, slot: 0 }, tex, &[], true, &mut recorded);
    let per_view = gpu.frames_in_flight();
    gpu.scene_buffers
        .clone()
        .into_iter()
        .step_by(per_view)
        .map(|buffer| {
            let scene: Scene = bytemuck::pod_read_unaligned(gpu.mapped(buffer));
            [scene.params[0], scene.params[1]]
        })
        .collect()
}

#[test]
fn a_view_from_inside_a_liquid_has_the_liquids_fog() {
    let (cache, assets) = surface_fixture::load("surface-liquid");
    let c = content();
    let dim = |name: &str| c.dims.iter().position(|d| d.name == name).unwrap() as u32;
    let display = c
        .game
        .entities
        .iter()
        .position(|e| e.name == "testmod:survey_display")
        .unwrap() as u32;
    let water = c
        .liquids
        .iter()
        .find(|l| l.name == "base:water")
        .unwrap()
        .first_state;
    let origin = dim("base:overworld");
    // A cube of water and one of air above it, away from the player: the view's camera is put
    // in the one and then in the other.
    let (wet, dry) = (IVec3::new(0, 2, 0), IVec3::new(0, 3, 0));
    let middle = |cube: IVec3| (cube * 16 + 8).as_dvec3() + 0.5;
    for other in [origin, dim("testmod:mars")] {
        let mut gpu = HeadlessGpu::default();
        gpu.stencil = true;
        let tex = GameTextures::new(&mut gpu, c, &assets);
        let (net, mut server) = local_pair();
        let mut game = Client::new(&mut gpu, &assets, &tex, &cache, net, 1, None).unwrap();
        let start = DVec3::new(0., 80., 0.);
        let at = start + DVec3::new(0., 1.62, -4.);
        server.send(ToClient::PrepareJoin { dim: origin, pos: start, seed: 7, look: [0.; 2] });
        server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });
        if other != origin {
            server.send(ToClient::SurfaceScene { dim: other, centers: vec![wet] });
        }
        for (pos, state) in [(wet, water), (dry, AIR)] {
            server.send(ToClient::Cube { dim: other, frame: 0, pos, cube: Arc::new(Cube::uniform(state, 15)), edit: false });
        }
        let holder = EntityView {
            id: 2,
            kind: display,
            pos: at,
            has_space: false,
            yaw: 0.,
            pitch: 0.,
            body_yaw: 0.,
            born: 0,
            strode: 0.,
            stride: 0.,
            rotation: None,
            hidden_mode: false,
        };
        server.send(ToClient::Spawn { dim: origin, list: vec![holder] });
        let surface = SurfaceView { center: at.to_array(), half_right: [2., 0., 0.], half_up: [0., 2., 0.] };
        server.send(ToClient::SharedComponents { dim: origin, list: vec![(2, c.ids.surface_view.unwrap(), bytes_of(&surface))] });
        let mut look_from = |eye: DVec3| {
            let interest = SceneInterest {
                dimension: weft_abi::fnv(c.dims[other as usize].name.as_bytes()),
                target: eye.to_array(),
                ..Default::default()
            };
            server.send(ToClient::SharedComponents { dim: origin, list: vec![(2, c.ids.scene_interest.unwrap(), bytes_of(&interest))] });
        };

        look_from(middle(dry));
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen = fogs(&mut game, &mut gpu, &tex);
        }
        let [main, view] = seen[..] else { panic!("the main camera and one view of dimension {other}: {seen:?}") };
        assert!(main[1] > LIQUID_FOG[1], "the player's own camera is in the air: {main:?}");
        assert!(view[1] > LIQUID_FOG[1], "a view from the air of dimension {other} has a liquid's fog: {view:?}");

        look_from(middle(wet));
        for _ in 0..4 {
            seen = fogs(&mut game, &mut gpu, &tex);
        }
        assert_eq!(seen, [main, LIQUID_FOG], "the view from inside the water of dimension {other}, and the player's camera as it was");
    }
}
