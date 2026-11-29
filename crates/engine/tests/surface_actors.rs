//! Views through surfaces draw their actors with the one entity renderer, and keep what they
//! hold on the GPU by the surface they look through.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;
#[path = "support/surface_fixture.rs"]
mod surface_fixture;

use glam::DVec3;
use headless_gpu::HeadlessGpu;
use weft_abi::{SceneInterest, SurfaceView, data::bytes_of};
use weft_engine::client::record::Recorded;
use weft_engine::{
    assets::Assets,
    client::{Client, textures::GameTextures},
    content::content,
    gpu_layout::{Instance, bind::model},
    input::Input,
    net::{EntityView, Skin, ToClient, local_pair},
};
use weft_render::{Backend, Cmd, CommandList, FrameInfo};

const START: DVec3 = DVec3::new(0., 80., 0.);
const SEEN: DVec3 = DVec3::new(0., 80., 200.);

fn entity(id: u64, kind: u32, pos: DVec3) -> EntityView {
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

/// A display in front of the player, `x` to the side, showing the place around `SEEN`.
fn display(x: f64, half: [f64; 2]) -> Vec<(u32, Vec<u8>)> {
    display_at(DVec3::new(x, 1.62, -4.), half, SEEN, SceneInterest::REACH)
}

/// A display `at` from the player's feet, showing the place around `seen`, whose scene opens
/// within `reach` blocks of the eye.
fn display_at(at: DVec3, half: [f64; 2], seen: DVec3, reach: f64) -> Vec<(u32, Vec<u8>)> {
    let c = content();
    let center = START + at;
    let surface = SurfaceView { center: center.to_array(), half_right: [half[0], 0., 0.], half_up: [0., half[1], 0.] };
    let interest =
        SceneInterest { dimension: weft_abi::fnv(c.dims[origin()].name.as_bytes()), target: seen.to_array(), reach, ..Default::default() };
    vec![(c.ids.surface_view.unwrap(), bytes_of(&surface)), (c.ids.scene_interest.unwrap(), bytes_of(&interest))]
}

fn origin() -> usize {
    content()
        .dims
        .iter()
        .position(|d| d.name == "base:overworld")
        .unwrap()
}

fn kind(name: &str) -> u32 {
    content()
        .game
        .entities
        .iter()
        .position(|e| e.name == name)
        .unwrap() as u32
}

/// One frame as the application draws it; the lists of the main pass and of the offscreen views.
fn frame(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures, assets: &Assets) -> (CommandList, CommandList) {
    game.update(gpu, tex, &mut Input::default(), 0.);
    game.preload_actors(gpu, assets);
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 512, height: 512, slot: 0 }, tex, &[], true, &mut recorded);
    (recorded.opaque, early)
}

/// The textures of the model layers a list draws.
fn model_textures(gpu: &mut HeadlessGpu, list: &CommandList) -> Vec<u32> {
    let mut models = false;
    let mut instances = None;
    let mut textures = Vec::new();
    for cmd in &list.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => models = gpu.pipeline_names[p.0 as usize - 1] == "models",
            Cmd::BindBuffer { binding: model::INSTANCES, buffer, .. } => instances = Some(buffer),
            Cmd::Draw { first_instance, instances: n, .. } if models => {
                let bytes = gpu.mapped(instances.unwrap());
                for i in first_instance as usize..(first_instance + n) as usize {
                    let layer: Instance = bytemuck::pod_read_unaligned(&bytes[i * size_of::<Instance>()..(i + 1) * size_of::<Instance>()]);
                    textures.push(layer.tex);
                }
            }
            _ => {}
        }
    }
    textures
}

/// The image each display shows, the one on the left of the screen first: read from the
/// aperture a view is put on the screen with.
fn shown(gpu: &mut HeadlessGpu, main: &CommandList) -> [Option<u32>; 2] {
    let mut view = false;
    let mut aperture = None;
    let mut images = [None; 2];
    for cmd in &main.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => view = gpu.pipeline_names[p.0 as usize - 1] == "surface view",
            Cmd::BindBuffer { binding: 0, buffer, .. } => aperture = Some(buffer),
            Cmd::Draw { .. } if view => {
                let bytes = gpu.mapped(aperture.unwrap());
                let x = f32::from_ne_bytes(bytes[..4].try_into().unwrap());
                let at = bytes.len() - 40;
                images[usize::from(x > 0.)] = Some(u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap()));
            }
            _ => {}
        }
    }
    images
}

fn start(gpu: &mut HeadlessGpu, assets: &Assets, cache: &std::path::Path) -> (GameTextures, Client, weft_engine::net::ServerConn) {
    let tex = GameTextures::new(gpu, content(), assets);
    let (net, mut server) = local_pair();
    let game = Client::new(gpu, assets, &tex, cache, net, 1, None).unwrap();
    server.send(ToClient::PrepareJoin { dim: origin() as u32, pos: START, seed: 7, look: [0.; 2] });
    server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });
    (tex, game, server)
}

fn show(server: &mut weft_engine::net::ServerConn, id: u64, parts: Vec<(u32, Vec<u8>)>) {
    server.send(ToClient::SharedComponents { dim: origin() as u32, list: parts.into_iter().map(|(k, v)| (id, k, v)).collect() });
}

#[test]
fn views_share_the_entity_renderer_and_keep_their_targets_by_surface() {
    let (cache, assets) = surface_fixture::load("surface-actors");
    let c = content();
    let screen = kind("testmod:survey_display");

    // Other players seen only through a display wear the skins they sent.
    let mut gpu = HeadlessGpu::default();
    let (tex, mut game, mut server) = start(&mut gpu, &assets, &cache);
    server.send(ToClient::Spawn { dim: origin() as u32, list: vec![entity(2, screen, START + DVec3::new(0., 1.62, -4.))] });
    show(&mut server, 2, display(0., [1., 1.]));
    let player = c.game.player_kind;
    let png = assets
        .read(&c.game.entities[player as usize].texture, "textures", "png")
        .expect("the player kind's texture");
    // Around the place shown, so that one of them is in the view whichever way it looks.
    let around = [DVec3::X, DVec3::NEG_X, DVec3::Z, DVec3::NEG_Z];
    for (id, side) in (30..).zip(around) {
        server.send(ToClient::Spawn { dim: origin() as u32, list: vec![entity(id, player, SEEN + side * 4.)] });
        server.send(ToClient::Skin { entity: id, skin: Skin { png: png.clone(), slim: false } });
    }
    let mut seen = Vec::new();
    for _ in 0..4 {
        let (_, early) = frame(&mut game, &mut gpu, &tex, &assets);
        seen = model_textures(&mut gpu, &early);
    }
    let skins: Vec<u32> = gpu
        .texture_names
        .iter()
        .zip(1..)
        .filter_map(|(name, id)| (name == "player skin").then_some(id))
        .collect();
    assert_eq!(skins.len(), around.len(), "each skin is uploaded once: {:?}", gpu.texture_names);
    assert!(seen.iter().any(|t| skins.contains(t)), "no player seen through the display wears its own skin: {seen:?} of {skins:?}");
    let renderers = gpu
        .pipeline_names
        .iter()
        .filter(|name| *name == "models")
        .count();
    assert_eq!(renderers, 1, "a view made an entity renderer of its own");

    // Two displays of different shapes. Which is larger on the screen changes, and with it the
    // order they are drawn in; each keeps its own target.
    let mut gpu = HeadlessGpu::default();
    let (tex, mut game, mut server) = start(&mut gpu, &assets, &cache);
    server.send(ToClient::Spawn {
        dim: origin() as u32,
        list: vec![entity(2, screen, START + DVec3::new(-1.2, 1.62, -4.)), entity(4, screen, START + DVec3::new(1.2, 1.62, -4.))],
    });
    show(&mut server, 2, display(-1.2, [1., 0.5]));
    show(&mut server, 4, display(1.2, [0.25, 0.5]));
    let targets = |gpu: &HeadlessGpu| {
        gpu.texture_names
            .iter()
            .filter(|name| name.starts_with("surface view"))
            .count()
    };
    let mut before = [None; 2];
    for _ in 0..4 {
        let (main, _) = frame(&mut game, &mut gpu, &tex, &assets);
        before = shown(&mut gpu, &main);
    }
    let made = targets(&gpu);
    assert_eq!(made, 4, "a color and a depth target for each display");
    assert!(before[0].is_some() && before[1].is_some() && before[0] != before[1], "{before:?}");
    show(&mut server, 2, display(-1.2, [0.5, 0.25]));
    show(&mut server, 4, display(1.2, [0.5, 1.]));
    for _ in 0..4 {
        let (main, _) = frame(&mut game, &mut gpu, &tex, &assets);
        assert_eq!(shown(&mut gpu, &main), before, "a display took the target of the other when their order changed");
    }
    assert_eq!(targets(&gpu), made);
    assert_eq!(gpu.destroyed_textures, 0);

    // A display switched off gives its targets back once it has not been drawn for a while.
    show(&mut server, 4, vec![(c.ids.surface_view.unwrap(), bytes_of(&SurfaceView::default()))]);
    for _ in 0..80 {
        frame(&mut game, &mut gpu, &tex, &assets);
    }
    assert_eq!(gpu.destroyed_textures, 2, "the targets of a display no longer shown were kept");
    assert_eq!(targets(&gpu), made, "the display still shown lost its targets");

    // A display sixty blocks off. Farther than its scene opens it stands closed with fog, drawn
    // on the screen with no view behind it; the reach its holder asks decides, as it does for
    // what the server sends.
    let mut gpu = HeadlessGpu::default();
    let (tex, mut game, mut server) = start(&mut gpu, &assets, &cache);
    let far = DVec3::new(0., 1.62, -60.);
    // A place past the display: the view of it does not see the display again.
    let beyond = START - DVec3::Z * 200.;
    server.send(ToClient::Spawn { dim: origin() as u32, list: vec![entity(2, screen, START + far)] });
    show(&mut server, 2, display_at(far, [6., 6.], beyond, SceneInterest::REACH));
    // The quads the main pass closes with fog alone, and the views it puts on the screen.
    let drawn = |gpu: &HeadlessGpu, main: &CommandList| {
        let (mut pipeline, mut sealed, mut views) = ("", 0, 0);
        for cmd in &main.cmds {
            match *cmd {
                Cmd::SetPipeline(p) => pipeline = gpu.pipeline_names[p.0 as usize - 1].as_str(),
                Cmd::Draw { .. } if pipeline == "surface seal" => sealed += 1,
                Cmd::Draw { .. } if pipeline == "surface view" => views += 1,
                _ => {}
            }
        }
        (sealed, views)
    };
    let mut closed = (0, 0);
    for _ in 0..4 {
        let (main, _) = frame(&mut game, &mut gpu, &tex, &assets);
        closed = drawn(&gpu, &main);
    }
    assert_eq!(closed, (1, 0), "a display past its reach is closed with fog and shows no view");
    assert_eq!(targets(&gpu), 0, "a view was drawn for a display past its reach");
    show(&mut server, 2, display_at(far, [6., 6.], beyond, 80.));
    let mut open = (0, 0);
    for _ in 0..4 {
        let (main, _) = frame(&mut game, &mut gpu, &tex, &assets);
        open = drawn(&gpu, &main);
    }
    assert_eq!(open, (0, 1), "a display within the reach its holder asks stayed closed");
    assert_eq!(targets(&gpu), 2, "a color and a depth target for the display that opened");
}
