//! The index of resident full-resolution cubes, read back the way world.wgsl probes it.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;

use glam::IVec3;
use headless_gpu::HeadlessGpu;
use std::collections::HashSet;
use weft_engine::client::chunk_coverage::{ChunkCoverage, CoverageBuffer};
use weft_render::Backend;

/// `shown_by_cubes` of world.wgsl from its `ready_chunks` lookup on, over the uploaded rows.
fn ready(rows: &[[u32; 4]], cube: IVec3) -> bool {
    let group = cube.with_y(cube.y >> 5);
    let bound = |row: [u32; 4]| IVec3::new(row[0] as i32, row[1] as i32, row[2] as i32);
    if rows.len() < 3 || group.cmplt(bound(rows[0])).any() || group.cmpgt(bound(rows[1])).any() {
        return false;
    }
    let key = group.to_array().map(|v| v as u32);
    let last = rows.len() as u32 - 3;
    let mut i = (key[0].wrapping_mul(73856093) ^ key[1].wrapping_mul(19349663) ^ key[2].wrapping_mul(83492791)) & last;
    for _ in 0..=last {
        let slot = rows[2 + i as usize];
        if slot[3] == 0 {
            return false;
        }
        if slot[..3] == key {
            return slot[3] & (1 << (cube.y as u32 & 31)) != 0;
        }
        i = (i + 1) & last;
    }
    panic!("a probe for {cube} never ends: the table has no empty row");
}

struct Index {
    gpu: HeadlessGpu,
    coverage: ChunkCoverage,
    table: CoverageBuffer,
    held: HashSet<IVec3>,
}

impl Index {
    fn publish(&mut self, pos: IVec3) {
        self.coverage.publish(pos);
        self.held.insert(pos);
    }

    fn remove(&mut self, pos: IVec3) {
        self.coverage.remove(pos);
        self.held.remove(&pos);
    }

    /// Uploads, and checks every cube of `lo..=hi` against what is held.
    fn check(&mut self, lo: IVec3, hi: IVec3) {
        self.coverage.sync(&mut self.gpu, &mut self.table);
        let (buffer, len) = self.table.buffer.unwrap();
        let rows: Vec<[u32; 4]> = self
            .gpu
            .mapped(buffer)
            .chunks_exact(16)
            .map(bytemuck::pod_read_unaligned)
            .collect();
        assert_eq!(rows.len(), len + 2);
        let full = rows[2..].iter().filter(|row| row[3] != 0).count();
        assert!(full * 2 <= len, "{full} groups in {len} rows");
        for x in lo.x..=hi.x {
            for y in lo.y..=hi.y {
                for z in lo.z..=hi.z {
                    let cube = IVec3::new(x, y, z);
                    assert_eq!(ready(&rows, cube), self.held.contains(&cube), "{cube}");
                }
            }
        }
    }

    fn tables(&self) -> usize {
        self.gpu
            .buffer_names
            .iter()
            .filter(|name| *name == "ready chunks")
            .count()
    }
}

#[test]
fn the_uploaded_index_answers_as_the_shader_probes_it() {
    let mut index =
        Index { gpu: HeadlessGpu::default(), coverage: ChunkCoverage::default(), table: CoverageBuffer::default(), held: HashSet::new() };
    let (lo, hi) = (IVec3::new(-9, -70, -9), IVec3::new(9, 70, 9));
    index.check(lo, hi);

    // Cubes come and go at random on both sides of every origin, checked between uploads.
    let mut state = 0x9e3779b97f4a7c15u64;
    let mut next = |range: i32| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % (2 * range as u64 + 1)) as i32 - range
    };
    for round in 0..60 {
        for _ in 0..40 {
            let cube = IVec3::new(next(8), next(66), next(8));
            // Mostly growing at first, mostly shrinking at the end.
            if next(30) + 30 > round {
                index.publish(cube);
            } else {
                index.remove(cube);
            }
        }
        index.check(lo, hi);
    }
    for cube in index.held.clone() {
        index.remove(cube);
    }
    index.check(lo, hi);

    // A view of columns moving along X: the column behind leaves as the one ahead comes.
    let mut index =
        Index { gpu: HeadlessGpu::default(), coverage: ChunkCoverage::default(), table: CoverageBuffer::default(), held: HashSet::new() };
    let column = |x: i32| (-8..8).flat_map(move |z| (-3..5).map(move |y| IVec3::new(x, y, z)));
    for x in -8..8 {
        column(x).for_each(|cube| index.publish(cube));
    }
    index.check(IVec3::new(-10, -5, -9), IVec3::new(10, 6, 9));
    let (tables, written) = (index.tables(), index.gpu.written);
    let whole = (index.table.buffer.unwrap().1 as u64 + 2) * 16;
    for step in 0..200 {
        column(step - 8).for_each(|cube| index.remove(cube));
        column(step + 8).for_each(|cube| index.publish(cube));
        index.check(IVec3::new(step - 10, -5, -9), IVec3::new(step + 10, 6, 9));
    }
    assert_eq!(index.tables(), tables, "a view that only moves made its table again");
    let each = (index.gpu.written - written) / 200;
    assert!(each * 4 < whole, "{each} of {whole} bytes are written for one column in sixteen");

    // One cube more is one row.
    let written = index.gpu.written;
    index.publish(IVec3::new(200, 7, 0));
    index.check(IVec3::new(190, -5, -9), IVec3::new(210, 9, 9));
    assert_eq!(index.gpu.written - written, 16);
}
