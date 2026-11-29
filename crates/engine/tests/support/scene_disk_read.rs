use super::*;
use crate::{
    net::{ToServer, local_pair},
    world::Cube,
};
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[path = "isolated.rs"]
mod isolated;

#[test]
fn delayed_disk_result_obeys_subscription_and_latest_cube() {
    if !isolated::alone(module_path!(), "delayed_disk_result_obeys_subscription_and_latest_cube") {
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cache = std::env::temp_dir().join(format!("weft-scene-disk-{}", std::process::id()));
    std::fs::create_dir_all(&cache).unwrap();
    let mods = root.join("../../mods");
    let disabled = std::fs::read_dir(&mods)
        .unwrap()
        .flatten()
        .map(|d| d.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "base")
        .collect::<Vec<_>>();
    let libs = crate::modloader::load(&[mods], &cache, &cache.join("disabled"), &disabled, &root.join("assets")).unwrap();
    Box::leak(libs.into_boxed_slice());
    let c = crate::content::content();
    let dim = c.dims.iter().position(|d| d.saved).unwrap() as u32;
    let key = IVec3::new(400, 1, 900);
    let stone = c.state_by_name("base:stone").unwrap();
    let mut store = Storage::open(crate::saves::create(&cache, "reads", 19), c);
    let mut cube = Cube::uniform(crate::content::AIR, 0);
    cube.set(7, stone);
    store.save(c, dim, key, &cube, &Default::default(), &[]);
    let (connect, incoming) = crossbeam_channel::unbounded();
    let (mut client, conn) = local_pair();
    let mut server = Server::new(
        ServerConfig { seed: 19, view_radius: 2, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        Some(store),
        Arc::default(),
    );
    connect.send(conn).unwrap();
    client.send(ToServer::Join { name: "reader".into(), key: String::new() });
    client.send(ToServer::Ready);
    server.tick();
    while client.recv().is_some() {}
    let disk = server.storage.as_ref().unwrap().clone();
    let idx = server.unload_index.as_ref().unwrap().clone();
    let player = &mut server.players[0];
    if player.dim != dim {
        player.remote_sent.entry(dim).or_default();
    }
    let view = View { center: key, radius: 1, up: 1, down: 1 };
    let open = |p: &mut Player| {
        p.surface_terrain.views = vec![(dim, view)];
        p.surface_terrain.changed = true;
    };
    let wait = |r: &DiskRead| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while r.get().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    };
    open(player);
    let locked = disk.lock();
    send(player, &server.dims, Some(&disk), Some(&idx), 1);
    let late = player.surface_terrain.reading[&(dim, key)].clone();
    player.surface_terrain.reset();
    send(player, &server.dims, Some(&disk), Some(&idx), 2);
    drop(locked);
    wait(&late);
    send(player, &server.dims, Some(&disk), Some(&idx), 3);
    assert!(!already_sent(player, dim, key));
    assert!(!std::iter::from_fn(|| client.recv()).any(|m| matches!(m,ToClient::Cube{pos,..} if pos==key)));
    open(player);
    send(player, &server.dims, Some(&disk), Some(&idx), 4);
    wait(&player.surface_terrain.reading[&(dim, key)]);
    let mut newer = Cube::uniform(crate::content::AIR, 0);
    newer.set(8, stone);
    disk.lock()
        .save(c, dim, key, &newer, &Default::default(), &[]);
    send(player, &server.dims, Some(&disk), Some(&idx), 5);
    assert!(!already_sent(player, dim, key), "stale disk revision was delivered");
    wait(&player.surface_terrain.reading[&(dim, key)]);
    send(player, &server.dims, Some(&disk), Some(&idx), 6);
    let result = std::iter::from_fn(|| client.recv())
        .find_map(|m| match m {
            ToClient::Cube { pos, cube, .. } if pos == key => Some(cube),
            _ => None,
        })
        .unwrap();
    assert_eq!((result.get(7), result.get(8)), (crate::content::AIR, stone));
}
