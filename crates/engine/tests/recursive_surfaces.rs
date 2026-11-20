//! Check the root surface mask in the local and remote scenes.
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
use weft_render::{Cmd, CommandList, FrameInfo};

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

/// Each direct root starts its scene by setting the scissor to its visible window.
fn root_widths(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures) -> Vec<u32> {
    game.update(gpu, tex, &mut Input::default(), 0.);
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 512, height: 512, slot: 0 }, tex, &[], true, &mut recorded);
    let mut widths = Vec::new();
    let mut root = false;
    for cmd in recorded.opaque.cmds {
        match cmd {
            Cmd::StencilReference(n) => root = n == 1,
            Cmd::Scissor { w, .. } if root => {
                widths.push(w);
                root = false;
            }
            _ => {}
        }
    }
    widths.sort_unstable();
    widths
}

#[test]
fn a_visible_surface_draws_the_selected_scene_in_its_aperture() {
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
        if other != origin {
            server.send(ToClient::SurfaceScene { dim: other, centers: vec![IVec3::new(0, 5, 0)] });
        }
        let widths = root_widths(&mut game, &mut gpu, &tex);
        assert_eq!(widths.len(), 1);
        assert!(widths[0] > 0);
    }
}
