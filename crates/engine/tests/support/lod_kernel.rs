//! The kernel that samples distant terrain (`terrain.wgsl`), stood in for on a GPU that runs
//! none: flat land. Choosing the tiles, asking for them, meshing and drawing them is the
//! engine's.
use super::headless_gpu::HeadlessGpu;
use std::collections::BTreeMap;
use weft_engine::{client::lod::LOD_WORDS_PER_TILE, gpu_layout::terrain};
use weft_render::{Backend, Cmd, CommandList};

pub fn word(bytes: &[u8], i: usize) -> u32 {
    u32::from_ne_bytes(bytes[i * 4..(i + 1) * 4].try_into().unwrap())
}

/// Answers the tiles `commands` ask the kernel for. The dimension whose stone is
/// `overworld_stone` has land at 60, and at 48 west of its origin; every other one at 76.
pub fn dispatch(gpu: &mut HeadlessGpu, commands: &CommandList, overworld_stone: u32) {
    let mut terrain_lod = false;
    let mut bindings = BTreeMap::new();
    for cmd in &commands.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => terrain_lod = gpu.pipeline_names[p.0 as usize - 1] == "terrain lod",
            Cmd::BindBuffer { binding, buffer, .. } => {
                bindings.insert(binding, buffer);
            }
            Cmd::Dispatch { x, y, z } if terrain_lod => {
                // One workgroup per tile, or groups of samples across each tile.
                let tiles = if y == 1 { x } else { z };
                let stone = word(gpu.mapped(bindings[&terrain::binding::DESC]), terrain::d::STONE as usize);
                let jobs = bindings[&terrain::binding::JOBS];
                let origins: Vec<i32> = (0..tiles as usize)
                    .map(|i| word(gpu.mapped(jobs), 4 * i) as i32)
                    .collect();
                let output = bytemuck::cast_slice_mut::<u8, u32>(gpu.mapped(bindings[&terrain::binding::OUT]));
                for (i, origin) in origins.into_iter().enumerate() {
                    let height = if stone == overworld_stone { if origin < 0 { 48 } else { 60 } } else { 76 };
                    for sample in
                        output[i * LOD_WORDS_PER_TILE..(i + 1) * LOD_WORDS_PER_TILE].chunks_exact_mut(terrain::lod::WORDS as usize)
                    {
                        sample[0] = stone << 16 | height;
                        sample[1] = stone << 16;
                        sample[2] = 0;
                    }
                }
            }
            _ => {}
        }
    }
}
