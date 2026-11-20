use glam::IVec3;
use std::time::{Duration, Instant};
use weft_engine::client::terrain::{Out, TerrainHandle};
pub fn after_batch(terrain: &TerrainHandle, exit: IVec3, marker: u64, mut loaded: bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let batch = terrain.rx.recv_deadline(deadline).expect("terrain batch");
        for update in batch.out {
            match update {
                Out::Cube { pos, .. } if pos == exit => loaded = true,
                Out::Unload(pos) if pos == exit => loaded = false,
                _ => {}
            }
        }
        if batch.landings.contains(&marker) {
            return loaded;
        }
    }
}
