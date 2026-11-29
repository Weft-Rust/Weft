//! The native mod is told of the client's own step through the opening and predicts before the
//! network verdict; until the far side is there the step is held and taken again.
#[path = "../../../crates/engine/tests/support/headless_gpu.rs"]
mod headless_gpu;

use glam::{DVec3, IVec3};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use weft_engine::{
    assets::Assets,
    client::{Client, record::Recorded, textures::GameTextures},
    content::{AIR, content},
    input::Input,
    modloader,
    net::{BlockView, ToClient, ToServer, local_pair},
    world::{Cube, local_index},
};
use weft_render::{CommandList, FrameInfo};
use weft_sdk::abi::{self, Place, SceneInterest, SurfaceLink, SurfaceView, data::bytes_of, through};

#[test]
fn wormhole_dll_changes_camera_and_physics_in_the_crossing_frame() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let core = root.join("../../crates/engine/assets");
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("wormhole-client-{}", std::process::id()));
    let trace = cache.join("surface-trace.log");
    weft_engine::log::init(Some(&trace), false, "warn,surface_trace=trace");
    eprintln!("Surface transfer trace: {}", trace.display());
    let loaded = modloader::load(&[root.join("..")], &cache, &cache.join("disabled"), &["testmod".into(), "testkit".into()], &core)
        .expect("register base and wormhole");
    let _resident = Box::leak(loaded.into_boxed_slice());
    let assets = Assets::new(
        [("core".into(), core), ("base".into(), root.join("../base/assets")), ("wormhole".into(), root.join("assets"))],
        vec![],
    );
    for lag_steps in [0, 4] {
        crossing(&assets, &cache, lag_steps);
    }
    let log = std::fs::read_to_string(trace).expect("surface trace");
    assert_eq!(log.matches("event=predict ").count(), 2);
    assert_eq!(log.matches("event=ack ").count(), 2);
    assert!(log.contains("event=aperture ") && log.contains("event=output ") && log.contains("clip="));
}

fn render(game: &mut Client, gpu: &mut headless_gpu::HeadlessGpu, textures: &GameTextures) {
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 64, height: 64, slot: 0 }, textures, &[], true, &mut recorded);
    let Recorded { opaque: world, over: after, .. } = recorded;
    assert!(world.cmds.len() + after.cmds.len() + early.cmds.len() > 0, "world, surface and late passes are empty");
}

fn crossing(assets: &Assets, cache: &Path, lag_steps: u64) {
    let c = content();
    let frame = c.state_by_name("wormhole:frame").unwrap();
    let mut gpu = headless_gpu::HeadlessGpu::default();
    let textures = GameTextures::new(&mut gpu, c, assets);
    let (connection, mut server) = local_pair();
    let mut game = Client::new(&mut gpu, assets, &textures, cache, connection, 1, None).expect("real client and mod callbacks");
    let mut input = Input::default();
    let (source, dest) = (0u32, 1u32);
    let (player, controller) = (123 + lag_steps, 456 + lag_steps);
    let back = DVec3::new(4.5, 5., 4.25);
    // Cross more than sixteen blocks in one client step in the zero-latency case.
    let stride = if lag_steps == 0 { 24.5 } else { 0.5 };
    let front = back + DVec3::Z * stride;
    server.send(ToClient::PrepareJoin { dim: source, pos: front, seed: 21, look: [0.; 2] });
    server.send(ToClient::Welcome { player, vel: Default::default(), selected: 0, flying: true });
    let surface = SurfaceView { center: [4.5, 6.5, 4.5], half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] };
    let interest =
        SceneInterest { target: [9.5, 6.5, 10.5], dimension: abi::fnv(c.dims[dest as usize].name.as_bytes()), ..Default::default() };
    // From a frame facing south to one facing east: three quarter turns.
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let link = SurfaceLink {
        target: Place { position: interest.target, frame: 0, dimension: interest.dimension },
        rotation: [0., half, 0., -half],
        through: through::ALL,
        reserved: 0,
    };
    let comp = |name| c.components.id(name).expect("registered component");
    // The controller is a block: its instance holds the surface, and its camera is asked by the id.
    assert!(!c.surface_cameras.is_empty(), "the controller block registers a surface camera");
    server.send(ToClient::BlockViews {
        dim: source,
        changed: vec![BlockView { id: controller, frame: 0, local: DVec3::new(4.5, 4.5, 4.5), animation_state: None, menu_open: false }],
        removed: vec![],
    });
    server.send(ToClient::SharedComponents {
        dim: source,
        list: vec![
            (controller, comp(SurfaceView::COMPONENT), bytes_of(&surface)),
            (controller, comp(SceneInterest::COMPONENT), bytes_of(&interest)),
            (controller, comp(SurfaceLink::COMPONENT), bytes_of(&link)),
            (controller, comp("wormhole:passage"), bytes_of(&1u32)),
        ],
    });
    server.send(ToClient::Components(vec![(comp("wormhole:trip"), bytes_of(&0u64))]));
    let air = Arc::new(Cube::uniform(AIR, 15));
    let around = |dim: u32, middle: Cube| {
        let mut cubes = vec![ToClient::Cube { dim, frame: 0, pos: IVec3::ZERO, cube: Arc::new(middle), edit: false }];
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let pos = IVec3::new(dx, dy, dz);
                    if pos != IVec3::ZERO {
                        cubes.push(ToClient::Cube { dim, frame: 0, pos, cube: air.clone(), edit: false });
                    }
                }
            }
        }
        cubes
    };
    around(source, Cube::uniform(AIR, 0))
        .into_iter()
        .for_each(|cube| server.send(cube));
    game.update(&mut gpu, &textures, &mut input, 0.);
    while server.recv().is_some() {}

    // One physics step takes the flying player from before the opening to behind it. Nothing of
    // the far side is here yet: the mod holds the step, and the player stands where it began,
    // moving as before, to go through again on the next.
    let step = 1. / 20.;
    let through_it = (back - front) * DVec3::Z;
    game.player.pos = front;
    game.player.vel = through_it;
    for _ in 0..3 {
        game.update(&mut gpu, &textures, &mut input, step);
        render(&mut game, &mut gpu, &textures);
        assert_eq!(game.here.world.dim, source);
        assert!(game.player.pos.distance(front) < 1e-9, "held before the opening, at {}", game.player.pos);
        assert!(game.player.vel.distance(through_it) < 1e-9, "still on its way through");
        assert!(!std::iter::from_fn(|| server.recv()).any(|p| matches!(p, ToServer::TransferExpected { .. })), "nothing was predicted");
    }

    server.send(ToClient::SurfaceScene { dim: dest, centers: vec![IVec3::ZERO] });
    server.send(ToClient::Clock { dim: dest, time: 1200, ticks: 1200, weather: 0, rate: 20 });
    let mut destination_cube = Cube::uniform(AIR, 15);
    destination_cube.set(0, frame);
    let stone = c.state_by_name("base:stone").expect("rendered stone block");
    for y in 4..9 {
        for z in 8..14 {
            destination_cube.set(local_index(IVec3::new(14, y, z)), stone);
        }
    }
    around(dest, destination_cube)
        .into_iter()
        .for_each(|cube| server.send(cube));

    let deadline = Instant::now() + Duration::from_secs(10);
    // Mesh upload is asynchronous: held until the far side is shown, the same step is taken
    // again each frame, and is the crossing in the frame that it is.
    loop {
        game.update(&mut gpu, &textures, &mut input, step);
        render(&mut game, &mut gpu, &textures);
        if game.here.world.dim == dest {
            break;
        }
        assert!(game.player.pos.distance(front) < 1e-9, "held before the opening, at {}", game.player.pos);
        assert!(Instant::now() < deadline, "wormhole client callback never predicted");
        std::thread::sleep(Duration::from_millis(1));
    }

    // Where the step ended, and how a flying body goes on after it, turned as the way turns.
    let exit = DVec3::new(9.75, 5., 10.5);
    assert!(game.player.pos.distance(exit) < 1e-6);
    assert!(game.player.vel.distance(DVec3::X * stride * 0.91) < 1e-6);
    let camera = game.render_camera();
    assert!((camera.pos.x - exit.x).abs() < 1e-6 && (camera.pos.z - exit.z).abs() < 1e-6);
    assert!((camera.yaw + std::f32::consts::FRAC_PI_2).abs() < 1e-4);
    assert_eq!(game.here.world.block(IVec3::ZERO), frame);
    assert!(game.here.world.cube_shown(IVec3::ZERO));
    assert_eq!(game.here.world.block(IVec3::new(14, 6, 10)), stone);
    assert!(std::iter::from_fn(|| server.recv()).any(|p| matches!(p,ToServer::Move{pos,..} if pos.distance(back)<1e-6)));

    for _ in 0..lag_steps {
        game.update(&mut gpu, &textures, &mut input, 0.05);
        render(&mut game, &mut gpu, &textures);
        assert!(
            !std::iter::from_fn(|| server.recv()).any(|p| matches!(p, ToServer::Move { .. })),
            "destination moved on the wire before the verdict"
        );
    }
    let before_ack = game.player.pos;
    if lag_steps > 0 {
        assert!(before_ack.x > exit.x, "local physics continues with delayed ACK");
    }
    let serial = 51 + lag_steps;
    let token = abi::fnv(&[b"wormhole".as_slice(), &1u64.to_le_bytes()].concat());
    server.send(ToClient::Transferred {
        serial,
        token,
        dim: dest,
        pos: exit,
        velocity: DVec3::X * 10.,
        yaw: -std::f32::consts::FRAC_PI_2,
        pitch: 0.,
        frame: None,
    });
    game.update(&mut gpu, &textures, &mut input, 0.);
    render(&mut game, &mut gpu, &textures);
    assert_eq!(game.here.world.dim, dest);
    assert!(game.player.pos.distance(before_ack) < 1e-6, "confirmation rewound local motion");
    assert!(std::iter::from_fn(|| server.recv()).any(|p| matches!(p,ToServer::TransferAck { serial:s } if s==serial)));
}
