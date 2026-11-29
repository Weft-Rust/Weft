#[path = "support/terrain_batch.rs"]
mod terrain_batch;
use glam::IVec3;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use terrain_batch::after_batch;
use weft_engine::{
    client::terrain::{self, In, Out},
    content::{AIR, content},
    world::Cube,
};
// Count actual generation requests at the terrain queue. No graphics device is needed.
#[test]
fn overlapping_regions_hold_until_the_last_release() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("chunk-loader-{}", std::process::id()));
    std::fs::create_dir_all(&cache).expect("new test cache");
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mods_dir = assets.join("../../../mods");
    let disabled: Vec<String> = std::fs::read_dir(&mods_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "base")
        .collect();
    let mods = weft_engine::modloader::load(&[mods_dir], &cache, &cache.join("disabled"), &disabled, &assets).expect("load base blocks");
    // Background workers can still call the registered mod after the server shuts down.
    let _resident = Box::leak(mods.into_boxed_slice());

    let c = content();
    let dim = c
        .dims
        .iter()
        .position(|d| d.name == "base:overworld")
        .unwrap() as u32;
    let marker = IVec3::new(0, 6, 0);
    let left = marker - IVec3::X;
    let right = marker + IVec3::X;
    let (jobs, requests) = crossbeam_channel::unbounded();
    let terrain = terrain::spawn(jobs, Arc::new(true.into()));
    let send = |messages| terrain.tx.send(In::Many(messages)).unwrap();
    send(vec![In::Reset { dim, seed: 29 }, In::Areas { centers: vec![left, right], radius: 1 }, In::Focus { center: marker, radius: 1 }]);
    let mut generated = 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut published = false;
    while !published {
        while let Ok(job) = requests.try_recv() {
            generated += usize::from(job.pos == marker);
            job.done
                .send((job.epoch, job.pos, Cube::uniform(AIR, 15)))
                .unwrap();
        }
        published = terrain
            .rx
            .try_iter()
            .flat_map(|batch| batch.out)
            .any(|m| matches!(m, Out::Cube { pos, .. } if pos == marker));
        assert!(Instant::now() < deadline, "shared cube never reached the client world");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(generated, 1, "overlapping observers ordered the same cube twice");
    let mut authoritative = Cube::uniform(AIR, 15);
    authoritative.set_light(23, 7);
    send(vec![In::Cube { pos: marker, cube: Arc::new(authoritative), edit: true }, In::SpaceLanded(42)]);
    let mut snapshot = None;
    loop {
        let batch = terrain.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        for update in batch.out {
            if let Out::Cube { pos, cube, .. } = update
                && pos == marker
            {
                snapshot = Some(cube);
            }
        }
        if batch.landings.contains(&42) {
            break;
        }
    }
    assert_eq!(snapshot.unwrap().light(23), 7, "local lighting overwrote the server snapshot");
    // Release the server's claim. The observers still keep the same cube.
    send(vec![In::Unload(marker)]);

    // Start with only the focus owning the marker, then hand it to another
    // area in a single delivery. There must be no intermediate unload event.
    send(vec![In::Areas { centers: vec![], radius: 1 }, In::SpaceLanded(50)]);
    assert!(after_batch(&terrain, marker, 50, true));
    let far = marker + IVec3::Z * 20;
    send(vec![In::Focus { center: far, radius: 1 }, In::Areas { centers: vec![right], radius: 1 }, In::SpaceLanded(51)]);
    assert!(after_batch(&terrain, marker, 51, true), "focus-to-area handoff evicted a resident cube");
    send(vec![In::Areas { centers: vec![], radius: 1 }, In::Focus { center: marker, radius: 1 }, In::SpaceLanded(52)]);
    assert!(after_batch(&terrain, marker, 52, true), "area-to-focus handoff evicted a resident cube");
    send(vec![In::HoldFocus, In::Focus { center: far, radius: 1 }, In::SpaceLanded(53)]);
    assert!(after_batch(&terrain, marker, 53, true), "active focus can move before the replacement arrives");
    send(vec![In::Areas { centers: vec![left, right], radius: 1 }]);

    for (serial, change, retained) in [
        (1, In::Areas { centers: vec![right], radius: 1 }, true),
        (2, In::Focus { center: marker + IVec3::Z * 20, radius: 1 }, true),
        (3, In::Areas { centers: vec![], radius: 1 }, false),
    ] {
        send(vec![change, In::SpaceLanded(serial)]);
        assert_eq!(after_batch(&terrain, marker, serial, true), retained);
    }

    // A cube the server sent waits for the cubes around it that are still being made. When the
    // player comes to stand there it is handed over as it is, and once.
    let (jobs, _never_made) = crossbeam_channel::unbounded();
    let scene = terrain::spawn(jobs, Arc::new(true.into()));
    let send = |messages| scene.tx.send(In::Many(messages)).unwrap();
    send(vec![
        In::Reset { dim, seed: 29 },
        In::Areas { centers: vec![marker], radius: 1 },
        In::Cube { pos: marker, cube: Arc::new(Cube::uniform(AIR, 15)), edit: false },
        In::SpaceLanded(60),
    ]);
    assert!(!after_batch(&scene, marker, 60, false), "a cube was shown before the cubes around it");
    send(vec![In::HandOverSent, In::SpaceLanded(61)]);
    assert!(after_batch(&scene, marker, 61, false), "the server's cube stayed with the terrain thread");
    send(vec![In::HandOverSent, In::SpaceLanded(62)]);
    assert!(!after_batch(&scene, marker, 62, false), "a cube the world has was handed over again");
}
