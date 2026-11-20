//! Inspect the actual model instances submitted for the two sides of an aperture.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;
#[path = "support/surface_fixture.rs"]
mod surface_fixture;
use glam::{DQuat, DVec3, IVec3, Vec3, Vec4};
use headless_gpu::HeadlessGpu;
use weft_abi::{Place, SceneInterest, SurfaceLink, SurfaceView, data::bytes_of, through};
use weft_engine::{
    client::{Client, record::Recorded, textures::GameTextures},
    content::content,
    gpu_layout::{GpuCuboid, Instance, bind::model},
    input::Input,
    net::{EntityView, ToClient, local_pair},
};
use weft_render::{Backend, Cmd, CommandList, FrameInfo};
fn actor(id: u64, kind: u32, pos: DVec3) -> EntityView {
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
#[derive(Debug)]
struct Sample {
    plane: [f32; 4],
    root: Vec3,
    roles: u32,
    corners: Vec<Vec3>,
}

fn entry<T: bytemuck::Pod>(bytes: &[u8], index: u32) -> T {
    let at = index as usize * size_of::<T>();
    bytemuck::pod_read_unaligned(&bytes[at..at + size_of::<T>()])
}

fn submitted(g: &mut HeadlessGpu, list: &CommandList) -> Vec<Sample> {
    let mut draw = false;
    let (mut instances, mut bones, mut cuboids) = (None, None, None);
    let mut samples = vec![];
    for cmd in &list.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => draw = g.pipeline_names[p.0 as usize - 1] == "models",
            Cmd::BindBuffer { binding: model::INSTANCES, buffer, .. } => instances = Some(buffer),
            Cmd::BindBuffer { binding: model::BONES, buffer, .. } => bones = Some(buffer),
            Cmd::BindBuffer { binding: model::CUBOIDS, buffer, .. } => cuboids = Some(buffer),
            Cmd::Draw { first_instance, instances: n, .. } if draw => {
                for i in first_instance..first_instance + n {
                    let layer: Instance = entry(g.mapped(instances.unwrap()), i);
                    let rows: [[f32; 4]; 3] = entry(g.mapped(bones.unwrap()), layer.bones);
                    let mut corners = Vec::new();
                    for index in layer.cuboids..layer.cuboids + layer.cuboid_count {
                        let cube: GpuCuboid = entry(g.mapped(cuboids.unwrap()), index);
                        if layer.roles & (1 << cube.role) == 0 && (cube.cover >= 32 || layer.bone_mask & (1 << cube.cover) == 0) {
                            continue;
                        }
                        let rows: [[f32; 4]; 3] = entry(g.mapped(bones.unwrap()), layer.bones + cube.bone);
                        let grow = Vec3::splat(cube.inflate + layer.inflate);
                        let lo = Vec3::from(cube.origin) - grow;
                        let hi = Vec3::from(cube.origin) + Vec3::from(cube.size) + grow;
                        for x in [lo.x, hi.x] {
                            for y in [lo.y, hi.y] {
                                for z in [lo.z, hi.z] {
                                    let v = Vec4::new(x, y, z, 1.);
                                    corners.push(Vec3::from(rows.map(|r| Vec4::from(r).dot(v))));
                                }
                            }
                        }
                    }
                    samples.push(Sample { plane: layer.section, root: Vec3::from(rows.map(|row| row[3])), roles: layer.roles, corners });
                }
            }
            _ => {}
        }
    }
    samples
}
#[test]
fn crossing_models_are_cut_in_both_worlds_and_release_the_plane_when_clear() {
    let (cache, assets) = surface_fixture::load("actor-sections");
    let c = content();
    let kind = |name: &str| c.game.entities.iter().position(|e| e.name == name).unwrap() as u32;
    let dim = |name: &str| c.dims.iter().position(|d| d.name == name).unwrap() as u32;
    let origin = dim("base:overworld");
    let comp = |name| c.components.id(name).unwrap();
    let center = DVec3::new(0., 81.5, -4.);
    let exit = center + DVec3::X * 20.;
    let rotation = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2);
    for other in [origin, dim("testmod:mars")] {
        let mut gpu = HeadlessGpu::default();
        let tex = GameTextures::new(&mut gpu, c, &assets);
        let (net, mut server) = local_pair();
        let mut game = Client::new(&mut gpu, &assets, &tex, &cache, net, 1, None).unwrap();
        let world = weft_abi::fnv(c.dims[other as usize].name.as_bytes());
        let camera = exit + DVec3::Z * 4.;
        server.send(ToClient::PrepareJoin { dim: origin, pos: DVec3::Y * 80., seed: 7, look: [0.; 2] });
        server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });
        server.send(ToClient::Spawn {
            dim: origin,
            list: vec![actor(2, kind("testmod:survey_display"), center), actor(3, kind("base:pig"), center)],
        });
        server.send(ToClient::SharedComponents {
            dim: origin,
            list: vec![
                (
                    2,
                    comp(SurfaceView::COMPONENT),
                    bytes_of(&SurfaceView { center: center.to_array(), half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] }),
                ),
                (
                    2,
                    comp(SceneInterest::COMPONENT),
                    bytes_of(&SceneInterest { target: camera.to_array(), dimension: world, ..Default::default() }),
                ),
                (
                    2,
                    comp(SurfaceLink::COMPONENT),
                    bytes_of(&SurfaceLink {
                        target: Place { position: exit.to_array(), frame: 0, dimension: world },
                        rotation: rotation.to_array(),
                        through: through::BODIES,
                        reserved: 0,
                    }),
                ),
            ],
        });
        if other != origin {
            server.send(ToClient::SurfaceScene { dim: other, centers: vec![IVec3::new(1, 5, 0)] });
        }
        game.update(&mut gpu, &tex, &mut Input::default(), 0.);
        game.preload_actors(&mut gpu, &assets);
        let render = |game: &mut Client, gpu: &mut HeadlessGpu| {
            let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
            game.render(gpu, &mut early, &FrameInfo { width: 512, height: 512, slot: 0 }, &tex, &[], true, &mut recorded);
            (submitted(gpu, &recorded.opaque), submitted(gpu, &early))
        };
        for (x, z, crossing) in [(0., 0.1, true), (0., -0.1, true), (0., 0., true), (1.45, 0.1, true), (0., 2.5, false), (3.5, 0.1, false)]
        {
            game.here.entities.get_mut(&3).unwrap().pos = center + DVec3::new(x, -0.75, z);
            let (main, remote) = render(&mut game, &mut gpu);
            let sign = if z == 0. { -1. } else { z.signum() as f32 };
            assert_eq!(main.iter().any(|s| s.plane[2] * sign > 0.99), crossing, "source at x={x}, z={z} in dim {other}");
            assert_eq!(
                remote
                    .iter()
                    .any(|s| s.plane[0] * sign < -0.99 && s.root.x.abs() < 2.),
                crossing,
                "rotated image in dim {other}"
            );
            if crossing {
                let plane = remote
                    .iter()
                    .find(|s| s.plane[0] * sign < -0.99)
                    .unwrap()
                    .plane;
                assert!(plane[3].abs() < 0.001, "plane goes through exit in camera-relative coordinates");
            }
        }
        game.here.entities.remove(&3);
        // Walk the eye and feet together. Starting and ending a section may mask the
        // rig, but its camera-relative bones must follow the same continuous pose.
        let mut outside = None;
        let mut clipped = Vec::new();
        for z in [5., 2., 0.6, 0.15, 0.03, 0.6, 2., 5.] {
            game.player.pos = center + DVec3::new(0., -1.5, z);
            game.player.prev = game.player.pos;
            game.player.pitch = -0.8;
            game.update(&mut gpu, &tex, &mut Input::default(), 0.);
            game.me.age = 0.;
            let (main, _) = render(&mut game, &mut gpu);
            let body = main
                .iter()
                .find(|s| s.roles & (1 << weft_engine::model::role::HEAD) == 0 && s.roles & (1 << weft_engine::model::role::LEG_LEFT) != 0)
                .expect("first-person body");
            let reference = outside.get_or_insert_with(|| body.corners.clone());
            assert!(!reference.is_empty());
            assert_eq!(body.corners.len(), reference.len());
            let offset = body
                .corners
                .iter()
                .zip(reference.iter())
                .map(|(a, b)| a.distance(*b))
                .fold(0.0_f32, f32::max);
            assert!(offset < 1e-4, "first-person body shifted {offset} blocks at distance {z} in dimension {other}");
            clipped.push(body.plane != [0.; 4]);
        }
        assert!(!clipped[0] && clipped.contains(&true) && !clipped.last().unwrap());
        game.player.pos = center + DVec3::new(0., -1.5, 0.015);
        game.player.prev = game.player.pos;
        game.update(&mut gpu, &tex, &mut Input::default(), 0.);
        let (_, remote) = render(&mut game, &mut gpu);
        let observed = |samples: &[Sample]| {
            samples
                .iter()
                .find(|s| s.plane[0] < -0.99 && s.roles & (1 << weft_engine::model::role::HEAD) != 0)
                .expect("external camera sees the projecting player's full role mask")
                .corners
                .clone()
        };
        let first = observed(&remote);
        let own_mode = game.cameras.mode;
        game.cameras.mode = weft_engine::registry::camera::BEHIND;
        let (_, remote) = render(&mut game, &mut gpu);
        let third = observed(&remote);
        assert!(!first.is_empty());
        assert_eq!(first.len(), third.len());
        assert!(first.iter().zip(third).all(|(a, b)| a.distance(b) < 1e-4), "external observer saw the first-person eye offset");
        game.cameras.mode = own_mode;
        // Contact without transit. Looking down while walking changes the optical eye but
        // the bone palette is still expressed relative to the primary camera's position.
        game.cameras.shown.bob = (glam::Vec3::new(0.035, -0.05, 0.), 0.03, -0.02);
        // A sideways approach puts the shoulder across the plane before the feet reach it.
        game.player.yaw = std::f32::consts::FRAC_PI_2;
        game.player.pitch = -0.9;
        game.cameras.shown.yaw = game.player.yaw;
        game.cameras.shown.pitch = game.player.pitch;
        let primary = game.render_camera();
        let mapped = exit + rotation * (DVec3::from_array(primary.view_pose().eye) - center);
        server.send(ToClient::SharedComponents {
            dim: origin,
            list: vec![(
                2,
                comp(SceneInterest::COMPONENT),
                bytes_of(&SceneInterest { target: mapped.to_array(), dimension: world, ..Default::default() }),
            )],
        });
        game.update(&mut gpu, &tex, &mut Input::default(), 0.);
        game.me.body_yaw = game.player.yaw;
        game.cameras.shown = primary;
        let (main, remote) = render(&mut game, &mut gpu);
        let source = main.iter().find(|s| s.plane[2] > 0.99).expect("entry body");
        let image = remote
            .iter()
            .find(|s| s.plane[0] < -0.99)
            .expect("continuation of the first-person body before transit");
        assert_eq!(source.roles, image.roles);
        assert_eq!(source.roles & (1 << weft_engine::model::role::HEAD), 0);
        assert_ne!(source.roles & (1 << weft_engine::model::role::LEG_LEFT), 0);
        assert!(!source.corners.is_empty());
        assert_eq!(source.corners.len(), image.corners.len());
        let (mut nearest, mut farthest) = (f32::INFINITY, f32::NEG_INFINITY);
        for (&a, &b) in source.corners.iter().zip(&image.corners) {
            let projected = exit + rotation * (primary.pos + a.as_dvec3() - center) - mapped;
            assert!(b.as_dvec3().distance(projected) < 1e-5, "both draws must use the same posed geometry");
            let d = Vec4::from(source.plane).dot(a.extend(1.));
            let other_d = Vec4::from(image.plane).dot(b.extend(1.));
            assert!((d + other_d).abs() < 1e-5, "a cut vertex has complementary signed distances");
            nearest = nearest.min(d);
            farthest = farthest.max(d);
        }
        assert!(nearest < -1e-5 && farthest > 1e-5, "visible body must straddle the surface before transit: {nearest}..{farthest}");
        game.first_person_model = false;
        let (_, remote) = render(&mut game, &mut gpu);
        assert!(!remote.iter().any(|s| s.plane[0] < -0.99), "overlay-only hands have no world body to project");
    }
}
