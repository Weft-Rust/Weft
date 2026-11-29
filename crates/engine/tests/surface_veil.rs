//! A surface closed off is drawn with the veil its holder says, and with the engine's own fog
//! when it does not say; a view that stood closed clears from under its veil.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;
#[path = "support/surface_fixture.rs"]
mod surface_fixture;

use glam::DVec3;
use headless_gpu::HeadlessGpu;
use weft_abi::{SceneInterest, SurfaceVeil, SurfaceView, data::bytes_of};
use weft_engine::client::record::Recorded;
use weft_engine::{
    assets::Assets,
    client::{Client, textures::GameTextures},
    content::content,
    input::Input,
    net::{EntityView, ToClient, local_pair},
};
use weft_render::{Backend, Cmd, CommandList, FrameInfo};

const START: DVec3 = DVec3::new(0., 80., 0.);
/// Where the display stands from the player's feet: past the reach of an interest that does not
/// say.
const FAR: DVec3 = DVec3::new(0., 1.62, -60.);

fn origin() -> u32 {
    content()
        .dims
        .iter()
        .position(|d| d.name == "base:overworld")
        .unwrap() as u32
}

/// The veil as the shader is given it, read from the opening a surface is put on the screen
/// with (`surface_view.wgsl`).
#[derive(Debug, PartialEq)]
struct Veiled {
    /// How far it has closed.
    closed: f32,
    drift: [f32; 2],
    low: [f32; 3],
    high: [f32; 3],
    edge: [f32; 4],
    /// The color of its motes with their side; how many there are and how deep they lie.
    dust: [f32; 4],
    motes: [f32; 2],
    /// How much its mist billows; how far its ripples bend the sight, their length and speed,
    /// and how deep its mist lies.
    churn: f32,
    waves: [f32; 4],
    /// Where the surface is seen from in its own axes, and half its size.
    eye: [f32; 3],
    half: [f32; 2],
    soft: f32,
    clear: [f32; 3],
}

fn floats<const N: usize>(bytes: &[u8], at: usize) -> [f32; N] {
    std::array::from_fn(|i| f32::from_ne_bytes(bytes[at + 4 * i..at + 4 * i + 4].try_into().unwrap()))
}

/// A frame `dt` seconds on, and the surfaces its main pass draws: each with the pipeline it is
/// drawn by.
fn frame(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures, assets: &Assets, dt: f64) -> Vec<(String, Veiled)> {
    game.update(gpu, tex, &mut Input::default(), dt);
    game.preload_actors(gpu, assets);
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 512, height: 512, slot: 0 }, tex, &[], true, &mut recorded);
    let (mut pipeline, mut buffer) = (String::new(), None);
    let mut drawn = Vec::new();
    for cmd in &recorded.opaque.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => pipeline = gpu.pipeline_names[p.0 as usize - 1].clone(),
            Cmd::BindBuffer { binding: 0, buffer: bound, .. } => buffer = Some(bound),
            Cmd::Draw { .. } if pipeline.starts_with("surface ") => {
                let bytes = gpu.mapped(buffer.unwrap());
                // Ten corners of 32 bytes, the image's corner and size, then the veil.
                let at = 10 * 32 + 16;
                let [closed, _time] = floats(bytes, at);
                let [low, high, edge]: [[f32; 4]; 3] = [0, 1, 2].map(|i| floats(bytes, at + 16 + 16 * i));
                let [soft, churn] = floats(bytes, at + 104);
                let veiled = Veiled {
                    closed,
                    drift: floats(bytes, at + 8),
                    low: [low[0], low[1], low[2]],
                    high: [high[0], high[1], high[2]],
                    edge,
                    dust: floats(bytes, at + 64),
                    motes: floats(bytes, at + 128),
                    churn,
                    waves: floats(bytes, at + 112),
                    eye: floats(bytes, at + 80),
                    half: floats(bytes, at + 96),
                    soft,
                    clear: floats(bytes, bytes.len() - 16),
                };
                drawn.push((pipeline.clone(), veiled));
            }
            _ => {}
        }
    }
    drawn
}

/// The one surface of the frame.
fn one(mut drawn: Vec<(String, Veiled)>) -> (String, Veiled) {
    assert_eq!(drawn.len(), 1, "{drawn:?}");
    drawn.remove(0)
}

#[test]
fn a_closed_surface_wears_the_veil_its_holder_says() {
    let (cache, assets) = surface_fixture::load("surface-veil");
    let c = content();
    let screen = c
        .game
        .entities
        .iter()
        .position(|e| e.name == "testmod:survey_display")
        .unwrap() as u32;
    let mut gpu = HeadlessGpu::default();
    let tex = GameTextures::new(&mut gpu, c, &assets);
    let (net, mut server) = local_pair();
    let mut game = Client::new(&mut gpu, &assets, &tex, &cache, net, 1, None).unwrap();
    server.send(ToClient::PrepareJoin { dim: origin(), pos: START, seed: 7, look: [0.; 2] });
    server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });
    let holder = EntityView {
        id: 2,
        kind: screen,
        pos: START + FAR,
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
    server.send(ToClient::Spawn { dim: origin(), list: vec![holder] });
    let mut show = |parts: Vec<(u32, Vec<u8>)>| {
        server.send(ToClient::SharedComponents { dim: origin(), list: parts.into_iter().map(|(k, v)| (2, k, v)).collect() });
    };
    let surface = SurfaceView { center: (START + FAR).to_array(), half_right: [6., 0., 0.], half_up: [0., 6., 0.] };
    // A place past the display: the view of it does not see the display again.
    let interest = |reach| SceneInterest {
        dimension: weft_abi::fnv(c.dims[origin() as usize].name.as_bytes()),
        target: (START - DVec3::Z * 200.).to_array(),
        reach,
        frame: 0,
        horizon: 0.,
    };
    let (view_key, interest_key, veil_key) =
        (c.ids.surface_view.unwrap(), c.ids.scene_interest.unwrap(), c.ids.surface_veil.expect("the engine declares the veil"));
    show(vec![(view_key, bytes_of(&surface)), (interest_key, bytes_of(&interest(SceneInterest::REACH)))]);

    // A holder that says nothing: fog of the color the picture is cleared to, a little uneven,
    // with a soft edge and no line.
    let mut closed = Vec::new();
    for _ in 0..4 {
        closed = frame(&mut game, &mut gpu, &tex, &assets, 0.);
    }
    let (pipeline, own) = one(closed);
    assert_eq!(pipeline, "surface seal", "a display past its reach is closed");
    assert_eq!(own.closed, 1.);
    assert_eq!((own.drift, own.edge, own.soft), ([1., 1.], [0.; 4], SurfaceVeil::SOFT), "the engine's own veil");
    assert_eq!((own.dust, own.motes), ([0.; 4], [0.; 2]), "the engine's own veil has no motes");
    assert_eq!((own.churn, own.waves), (0., [0.; 4]), "the engine's own veil is calm, flat and still");
    assert_eq!(own.clear, game.fog_color()[..3], "closed with the color of the air");
    assert_eq!((own.low, own.high), (own.clear.map(|v| v * 0.95), own.clear.map(|v| v * 1.05)), "fog of the color it is cleared to");

    // One that says: its colors, its mist and how that billows, its line, its motes, its ripples.
    let said = SurfaceVeil {
        low: [0.1, 0.02, 0.3],
        high: [0.4, 0.1, 0.8],
        edge: [1., 0.8, 1.],
        edge_width: 0.04,
        soft: 0.02,
        scale: 2.,
        speed: 5.,
        seconds: 1.,
        dust: [0.6, 0.3, 1.],
        dust_size: 0.1,
        dust_share: 0.4,
        dust_depth: 1.5,
        churn: 1.,
        mist_depth: 2.,
        ripple: 0.05,
        ripple_length: 0.6,
        ripple_speed: 0.7,
    };
    show(vec![(veil_key, bytes_of(&said))]);
    let (pipeline, worn) = one(frame(&mut game, &mut gpu, &tex, &assets, 0.));
    assert_eq!(pipeline, "surface seal");
    assert_eq!(worn.closed, 1.);
    assert_eq!((worn.low, worn.high), (said.low, said.high));
    assert_eq!(worn.edge, [said.edge[0], said.edge[1], said.edge[2], said.edge_width]);
    assert_eq!((worn.drift, worn.soft), ([said.scale, said.speed], said.soft));
    assert_eq!(worn.dust, [said.dust[0], said.dust[1], said.dust[2], said.dust_size]);
    assert_eq!(worn.motes, [said.dust_share, said.dust_depth]);
    assert_eq!((worn.churn, worn.waves), (said.churn, [said.ripple, said.ripple_length, said.ripple_speed, said.mist_depth]));
    // The motes lie behind the surface and are placed by where it is seen from: the player's
    // eye, sixty blocks before the middle of a display twelve blocks a side.
    assert_eq!(worn.half, [6., 6.]);
    assert!(worn.eye[0].abs() < 1e-3 && worn.eye[1].abs() < 0.5 && (worn.eye[2] - 60.).abs() < 1e-3, "{:?}", worn.eye);
    // The display two blocks to the left, and the eye is two blocks to the right of its middle.
    let moved = SurfaceView { center: (START + FAR - DVec3::X * 2.).to_array(), ..surface };
    show(vec![(view_key, bytes_of(&moved))]);
    let (_, aside) = one(frame(&mut game, &mut gpu, &tex, &assets, 0.));
    assert!((aside.eye[0] - 2.).abs() < 1e-3 && (aside.eye[2] - 60.).abs() < 1e-3, "{:?}", aside.eye);
    show(vec![(view_key, bytes_of(&surface))]);
    frame(&mut game, &mut gpu, &tex, &assets, 0.);
    assert_eq!(worn.clear, own.clear, "what is under the veil is cleared as before");

    // Its scene opens: the view that stood closed is drawn under its veil, which clears in the
    // seconds it says, by the time gone and not by the frames drawn.
    show(vec![(interest_key, bytes_of(&interest(80.)))]);
    let (pipeline, opening) = one(frame(&mut game, &mut gpu, &tex, &assets, 0.));
    assert_eq!(pipeline, "surface view", "a display within its reach is drawn");
    assert_eq!(opening.closed, 1., "a view that stood closed came at once");
    assert_eq!((opening.low, opening.high, opening.edge), (worn.low, worn.high, worn.edge), "the veil it clears from is the one it wore");
    let (_, part) = one(frame(&mut game, &mut gpu, &tex, &assets, 0.25));
    assert!((part.closed - 0.75).abs() < 1e-4, "a quarter of its second on: {}", part.closed);
    for _ in 0..5 {
        frame(&mut game, &mut gpu, &tex, &assets, 0.05);
    }
    let (_, part) = one(frame(&mut game, &mut gpu, &tex, &assets, 0.));
    assert!((part.closed - 0.5).abs() < 1e-4, "half of its second on, in more frames: {}", part.closed);
    let (pipeline, open) = one(frame(&mut game, &mut gpu, &tex, &assets, 2.));
    assert_eq!((pipeline.as_str(), open.closed), ("surface view", 0.), "the veil stayed over an open view");

    // What it says no longer, or says wrongly, is the engine's own again.
    show(vec![(veil_key, bytes_of(&SurfaceVeil { scale: 0., ..said }))]);
    let (_, plain) = one(frame(&mut game, &mut gpu, &tex, &assets, 0.));
    assert_eq!((plain.drift, plain.edge, plain.soft), ([1., 1.], [0.; 4], SurfaceVeil::SOFT));
    assert_eq!((plain.dust, plain.motes), ([0.; 4], [0.; 2]));
    assert_eq!((plain.churn, plain.waves), (0., [0.; 4]));
    assert_eq!((plain.low, plain.high), (plain.clear.map(|v| v * 0.95), plain.clear.map(|v| v * 1.05)));
}
