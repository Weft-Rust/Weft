use super::*;
use crate::content::freeze;

#[test]
fn failed_cube_write_keeps_snapshot_until_retry_and_reopen() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mut c = freeze(vec![], vec![], "", &assets).unwrap();
    let root = std::env::temp_dir().join(format!("weft-pending-write-{}", std::process::id()));
    let meta = create(&root, "retry", 17);
    let dim = 0;
    c.dims[0].saved = true; // Persist the built-in void dimension without loading any mods.
    let pos = IVec3::new(-3, 4, 5);
    let open = || Storage::open(WorldMeta::load(&meta.dir).unwrap(), &c);
    let check = |storage: &mut Storage, revision: u32| {
        let (cube, entities) = storage.load(dim, pos).unwrap();
        assert_eq!(cube.edits, revision);
        assert_eq!(entities, revision.to_le_bytes());
    };

    let mut store = open();
    let mut cube = Cube::uniform(AIR, 0);
    cube.edits = 1;
    store.save(&c, dim, pos, &cube, &Default::default(), &1u32.to_le_bytes());
    check(&mut open(), 1);

    // Replace just this store's file handle. Reads still succeed and writes fail
    // on every platform, independently of the user's filesystem permissions.
    let (region, _) = region_of(pos);
    let path = store.dim_dirs[dim as usize].join(format!("r.{}.{}.{}.bin", region.x, region.y, region.z));
    store.regions.get_mut(&(dim, region)).unwrap().file = File::open(&path).unwrap();
    cube.edits = 2;
    let index = store.cubes.clone();
    let disk = parking_lot::Mutex::new(store);
    let mut writer = disk.lock();
    index
        .write()
        .publish(dim, pos, Arc::new(cube.clone()), Default::default(), 2u32.to_le_bytes().to_vec());
    check(&mut writer, 2);
    writer.write_pending(&c, dim, pos);
    check(&mut writer, 2);
    check(&mut open(), 1);

    // Evict the read-only handle so the normal region-open path can retry the
    // very same snapshot. Its hash must not have been marked as written.
    writer.regions.clear();
    writer.write_pending(&c, dim, pos);
    check(&mut open(), 2);

    // Also exercise an autosave superseding an unload and retry through flush.
    writer.regions.get_mut(&(dim, region)).unwrap().file = File::open(&path).unwrap();
    cube.edits = 3;
    index
        .write()
        .publish(dim, pos, Arc::new(cube.clone()), Default::default(), 3u32.to_le_bytes().to_vec());
    cube.edits = 4;
    writer.save(&c, dim, pos, &cube, &Default::default(), &4u32.to_le_bytes());
    check(&mut writer, 4);
    check(&mut open(), 2);
    // The failed write let go of the region's file: the retry opens it anew.
    writer.flush_pending(&c);
    assert!(index.read().pending.is_empty());
    drop(writer);
    drop(disk);
    check(&mut open(), 4);
    std::fs::remove_dir_all(meta.dir).unwrap();
}
