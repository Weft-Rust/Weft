use std::path::{Path, PathBuf};
use weft_engine::{assets::Assets, modloader};
pub fn load(name: &str) -> (PathBuf, Assets) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mods = root.join("../../mods");
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let core = root.join("../engine/assets");
    let fixture_dirs = std::slice::from_ref(&mods);
    let disabled = std::fs::read_dir(&mods)
        .unwrap()
        .map(|entry| {
            entry
                .unwrap()
                .path()
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| !matches!(name.as_str(), "base" | "testmod"))
        .collect::<Vec<_>>();
    let libs = modloader::load(fixture_dirs, &cache, &cache.join("disabled"), &disabled, &core).unwrap();
    let _resident = Box::leak(libs.into_boxed_slice());
    let assets = Assets::new(
        [("core".into(), core), ("base".into(), mods.join("base/assets")), ("testmod".into(), mods.join("testmod/assets"))],
        vec![],
    );

    (cache, assets)
}
