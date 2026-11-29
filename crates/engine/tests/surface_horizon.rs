//! A surface whose holder asks for a horizon stays open past the reach of its scene and shows the
//! distant terrain of the place behind it; past the horizon fog closes over it.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;
#[path = "support/lod_kernel.rs"]
mod lod_kernel;
#[path = "support/surface_fixture.rs"]
mod surface_fixture;

use glam::DVec3;
use headless_gpu::HeadlessGpu;
use weft_abi::{Place, SceneInterest, SurfaceLink, SurfaceVeil, SurfaceView, data::bytes_of};
use weft_engine::client::record::Recorded;
use weft_engine::{
    assets::Assets,
    client::{Client, textures::GameTextures},
    config,
    content::content,
    gpu_layout::terrain,
    input::Input,
    net::{BlockView, ToClient, local_pair},
};
use weft_render::{Backend, Cmd, CommandList, FrameInfo};

const SEED: u64 = 922;
const START: DVec3 = DVec3::new(-24., 100., 264.);
/// How far the gate stands before the player's eye: past the reach of an interest that does not
/// say.
const AWAY: f64 = 60.;
const GATE: u64 = 2;

/// A surface as a frame's main pass draws it: the pipeline, and how far its veil has closed
/// (`surface_view.wgsl`).
#[derive(Debug)]
struct Drawn {
    pipeline: String,
    closed: f32,
}

struct Scene {
    gpu: HeadlessGpu,
    tex: GameTextures,
    assets: Assets,
    game: Client,
    stone: u32,
}

impl Scene {
    /// A frame `dt` seconds on: the surfaces its main pass draws, and how many tiles of distant
    /// terrain the views drawn before it draw.
    fn frame(&mut self, dt: f64) -> (Vec<Drawn>, u32) {
        let Scene { gpu, tex, assets, game, stone } = self;
        let mut compute = CommandList::default();
        game.gpu_terrain.frame(gpu, &mut compute, 0);
        lod_kernel::dispatch(gpu, &compute, *stone);
        game.update(gpu, tex, &mut Input::default(), dt);
        game.update_environment(tex, 1. / 60., false);
        game.preload_actors(gpu, assets);
        let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
        game.render(gpu, &mut early, &FrameInfo { width: 512, height: 512, slot: 0 }, tex, &[], true, &mut recorded);
        let name = |gpu: &HeadlessGpu, p: weft_render::PipelineId| gpu.pipeline_names[p.0 as usize - 1].clone();
        let (mut pipeline, mut buffer) = (String::new(), None);
        let mut drawn = Vec::new();
        for cmd in &recorded.opaque.cmds {
            match *cmd {
                Cmd::SetPipeline(p) => pipeline = name(gpu, p),
                Cmd::BindBuffer { binding: 0, buffer: bound, .. } => buffer = Some(bound),
                Cmd::Draw { .. } if pipeline.starts_with("surface ") => {
                    // Ten corners of 32 bytes, the image's corner and size, then the veil.
                    let at = 10 * 32 + 16;
                    let closed = f32::from_ne_bytes(gpu.mapped(buffer.unwrap())[at..at + 4].try_into().unwrap());
                    drawn.push(Drawn { pipeline: pipeline.clone(), closed });
                }
                _ => {}
            }
        }
        let mut land = 0;
        for cmd in &early.cmds {
            match *cmd {
                Cmd::SetPipeline(p) => pipeline = name(gpu, p),
                Cmd::DrawIndexedIndirect { count, .. } if pipeline == "distant terrain" => land += count,
                _ => {}
            }
        }
        (drawn, land)
    }

    /// The one surface of a frame `dt` seconds on.
    fn gate(&mut self, dt: f64) -> Drawn {
        let (mut drawn, _) = self.frame(dt);
        assert_eq!(drawn.len(), 1, "{drawn:?}");
        drawn.remove(0)
    }
}

#[test]
fn a_surface_past_its_reach_shows_the_horizon_of_its_place() {
    let (cache, assets) = surface_fixture::load("surface-horizon");
    let c = content();
    let distance = config::by_name("core:lod_distance").unwrap();
    config::put(distance, 32.);
    // Only the kernel that samples distant terrain is stood in for.
    config::put(config::by_name("core:terrain_gpu").unwrap(), 0.);
    let origin = c
        .dims
        .iter()
        .position(|d| d.name == "base:overworld")
        .unwrap() as u32;
    let world = weft_abi::fnv(c.dims[origin as usize].name.as_bytes());
    let stone = weft_engine::client::terrain_gpu::describe(c, origin, SEED).unwrap()[terrain::d::STONE as usize] as u32;
    let mut gpu = HeadlessGpu::default();
    let tex = GameTextures::new(&mut gpu, c, &assets);
    let (net, mut server) = local_pair();
    let game = Client::new(&mut gpu, &assets, &tex, &cache, net, 1, None).unwrap();
    let eye = f64::from(game.player.dims().size().eye);
    let mut scene = Scene { gpu, tex, assets, game, stone };
    server.send(ToClient::PrepareJoin { dim: origin, pos: START, seed: SEED, look: [0.; 2] });
    server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });

    // An exit on a slope: the way through leads straight on, so the camera of the view stands as
    // far behind the exit as the player is before the gate, where the land rises. The exit is
    // as low as it can be for that camera to be deeper under the land than distant terrain is
    // drawn from, and is itself not so deep.
    let land = |x: i32, z: i32| {
        c.dims[origin as usize]
            .column(SEED, x, z)
            .map(|column| column.height)
    };
    let (rise, x, z) = (-32..32)
        .flat_map(|x| (-32..32).map(move |z| (x * 32, z * 32)))
        .filter_map(|(x, z)| Some((land(x, z + AWAY as i32)? - land(x, z)?, x, z)))
        .max()
        .unwrap();
    assert!(rise >= 1, "no land rises behind an exit");
    let behind = land(x, z + AWAY as i32).unwrap();
    let exit = DVec3::new(f64::from(x) + 0.5, f64::from(behind) - 33., f64::from(z) + 0.5);
    assert!(exit.y < f64::from(behind - 32) && exit.y >= f64::from(land(x, z).unwrap() - 32));

    let center = START + DVec3::new(0., eye, -AWAY);
    server.send(ToClient::BlockViews {
        dim: origin,
        changed: vec![BlockView { id: GATE, frame: 0, local: center, animation_state: None, menu_open: false }],
        removed: vec![],
    });
    let comp = |name: &str| c.components.id(name).unwrap();
    let opening = SurfaceView { center: center.to_array(), half_right: [6., 0., 0.], half_up: [0., 6., 0.] };
    let mut say = |reach: f64, horizon: f64, frame: u64| {
        let target = Place { position: exit.to_array(), frame, dimension: world };
        let link = SurfaceLink { target, rotation: [0., 0., 0., 1.], through: 0, reserved: 0 };
        let interest = SceneInterest { target: target.position, dimension: world, reach, frame, horizon };
        let parts = [
            (comp(SurfaceView::COMPONENT), bytes_of(&opening)),
            (comp(SurfaceLink::COMPONENT), bytes_of(&link)),
            (comp(SceneInterest::COMPONENT), bytes_of(&interest)),
            (comp("testmod:gate"), bytes_of(&1u32)),
        ];
        server.send(ToClient::SharedComponents {
            dim: origin,
            list: parts
                .into_iter()
                .map(|(key, bytes)| (GATE, key, bytes))
                .collect(),
        });
    };
    let timeout = || std::time::Instant::now() + std::time::Duration::from_secs(20);
    let step = (0.07 / SurfaceVeil::SECONDS) as f32;

    // Within the reach of its scene the view is drawn, with the land beyond the exit: the land
    // is left out for an exit under it, not for a camera under it.
    say(100., 0., 0);
    let deadline = timeout();
    loop {
        let (drawn, land) = scene.frame(0.);
        assert_eq!(drawn.len(), 1, "{drawn:?}");
        assert_eq!((drawn[0].pipeline.as_str(), drawn[0].closed), ("surface view", 0.), "a gate within its reach is open");
        if land > 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the land beyond an exit on a slope was left out: stats={:?}",
            scene.game.lod_stats()
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    // A holder that asks for no horizon, or for one not past its reach: closed past the reach,
    // and at once.
    say(SceneInterest::REACH, 0., 0);
    assert_eq!(scene.gate(0.07).closed, 1., "a gate with no horizon closed slowly past its reach");
    assert_eq!(scene.gate(3.).pipeline, "surface seal");
    say(SceneInterest::REACH, 40., 0);
    let near = scene.gate(0.07);
    assert_eq!((near.pipeline.as_str(), near.closed), ("surface seal", 1.), "a horizon within the reach opened the gate");

    // One that asks for a horizon the player is within, in a world that draws no distant
    // terrain: there is nothing to show, and it stays closed.
    config::put(distance, 0.);
    say(SceneInterest::REACH, 100., 0);
    for _ in 0..8 {
        let bare = scene.gate(0.07);
        assert_eq!((bare.pipeline.as_str(), bare.closed), ("surface seal", 1.), "a gate opened on a place with no distant terrain");
    }

    // With distant terrain it is closed until the tiles its view asks for are there, then
    // drawn: from under its veil, which clears by the seconds gone.
    config::put(distance, 32.);
    let deadline = timeout();
    let mut waited = 0;
    loop {
        let (drawn, land) = scene.frame(0.);
        assert_eq!(drawn.len(), 1, "{drawn:?}");
        if drawn[0].pipeline == "surface view" {
            assert_eq!(drawn[0].closed, 1., "a gate that stood closed came at once");
            assert!(land > 0, "a gate opened on its horizon with no land to show");
            break;
        }
        assert_eq!((drawn[0].pipeline.as_str(), drawn[0].closed), ("surface seal", 1.));
        waited += 1;
        assert!(std::time::Instant::now() < deadline, "a gate within its horizon stayed closed: stats={:?}", scene.game.lod_stats());
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(waited > 0, "a gate opened on its horizon before the tiles of its view were made");
    let clearing = scene.gate(0.07);
    assert!((clearing.closed - (1. - step)).abs() < 1e-4, "the veil cleared by {}", 1. - clearing.closed);
    let open = scene.gate(2.);
    assert_eq!((open.pipeline.as_str(), open.closed), ("surface view", 0.));

    // The player looks away for longer than a view not drawn keeps what it has, and back: the
    // gate that had opened is open, not closed again until its tiles are made anew.
    scene.game.player.yaw += std::f32::consts::PI;
    for _ in 0..90 {
        let (drawn, _) = scene.frame(0.016);
        assert!(drawn.is_empty(), "a gate behind the player was drawn: {drawn:?}");
    }
    scene.game.player.yaw -= std::f32::consts::PI;
    let back = scene.gate(0.016);
    assert_eq!((back.pipeline.as_str(), back.closed), ("surface view", 0.), "a gate closed for being looked away from");

    // Past its horizon fog closes over the view, which is drawn on meanwhile: not at once.
    say(SceneInterest::REACH, AWAY - 5., 0);
    let closing = scene.gate(0.07);
    assert_eq!(closing.pipeline, "surface view");
    assert!((closing.closed - step).abs() < 1e-4, "the veil closed by {} past the horizon", closing.closed);
    assert_eq!(scene.gate(1.).closed, 1.);
    let closed = scene.gate(3.);
    assert_eq!((closed.pipeline.as_str(), closed.closed), ("surface seal", 1.), "a gate past its horizon stayed open");

    // The player's own setting closes what the holder and the world would open: a gate within
    // its reach, farther than the player lets any be open.
    let own = config::by_name("core:surface_distance").unwrap();
    assert_eq!(config::get(own), 512., "a player starts with no limit of their own");
    say(100., 0., 0);
    assert_eq!(scene.gate(2.).pipeline, "surface view");
    config::put(own, AWAY - 12.);
    assert_eq!(scene.gate(0.07).closed, 1., "a gate past the player's own distance stayed open");
    assert_eq!(scene.gate(3.).pipeline, "surface seal");
    config::put(own, 512.);
    assert_eq!(scene.gate(2.).pipeline, "surface view");
    // And no scene opens past the simulation distance, where the client is told of no holder.
    let simulated = config::by_name("core:simulation_distance").unwrap();
    assert_eq!(weft_engine::settings::scene_reach(Some(1e9)), 128.);
    config::put(simulated, 3.);
    assert_eq!(weft_engine::settings::scene_reach(Some(1e9)), 48.);
    assert_eq!(weft_engine::settings::scene_horizon(1e9, 48.), Some(48.), "a horizon past the simulation distance");
    assert_eq!(weft_engine::settings::scene_horizon(0., 48.), None);
    assert_eq!(scene.gate(0.07).closed, 1., "a gate past the simulation distance stayed open");
    config::put(simulated, 8.);

    // An exit on a structure the client is not told of, within the horizon: closed, and there.
    say(SceneInterest::REACH, 100., 999);
    for _ in 0..4 {
        let unplaced = scene.gate(0.07);
        assert_eq!((unplaced.pipeline.as_str(), unplaced.closed), ("surface seal", 1.), "an exit on a structure not here was shown");
    }
    scene.game.destroy(&mut scene.gpu);
}
