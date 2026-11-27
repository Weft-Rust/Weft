//! Full-resolution volumes published to the renderer. One index moves with each
//! dimension, including air cubes whose finished mesh has no faces.
use glam::IVec3;
use weft_render::{Backend, BufferId, usage};

/// Rows before the table: the least and the greatest group held.
const HEADER: usize = 2;
const SMALLEST: usize = 16;

/// An open-addressed table of 32-cube-tall groups, a bit per cube. world.wgsl probes the
/// same rows with the same wrapping arithmetic, including negative coordinates. At most
/// half full; a row without bits is empty and ends a probe.
#[derive(Default)]
pub struct ChunkCoverage {
    rows: Vec<[u32; 4]>,
    groups: usize,
    lo: IVec3,
    hi: IVec3,
    // A removed group may have been the only one at a bound.
    loose_bounds: bool,
    /// Rows of the table changed since `sync`.
    changed: Vec<u32>,
    // A new world must replace any GPU index left at the same dimension id.
    uploaded: bool,
}

fn key_of(pos: IVec3) -> ([u32; 3], u32) {
    (
        pos.with_y(pos.y.div_euclid(32))
            .to_array()
            .map(|v| v as u32),
        1 << pos.y.rem_euclid(32),
    )
}

fn hash([x, y, z]: [u32; 3]) -> usize {
    (x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663) ^ z.wrapping_mul(83492791)) as usize
}

fn group(row: [u32; 4]) -> IVec3 {
    IVec3::new(row[0] as i32, row[1] as i32, row[2] as i32)
}

impl ChunkCoverage {
    fn len(&self) -> usize {
        self.rows.len().saturating_sub(HEADER)
    }

    /// The row of `key`, or the empty one it would take.
    fn find(&self, key: [u32; 3]) -> usize {
        let last = self.len() - 1;
        let mut i = hash(key) & last;
        while self.rows[HEADER + i][3] != 0 && self.rows[HEADER + i][..3] != key {
            i = (i + 1) & last;
        }
        i
    }

    fn resize(&mut self, len: usize) {
        let old = std::mem::replace(&mut self.rows, vec![[0; 4]; HEADER + len]);
        for row in old.into_iter().skip(HEADER).filter(|row| row[3] != 0) {
            let i = self.find([row[0], row[1], row[2]]);
            self.rows[HEADER + i] = row;
        }
        self.changed.clear();
        self.uploaded = false;
    }

    pub fn publish(&mut self, pos: IVec3) {
        let (key, bit) = key_of(pos);
        if self.rows.is_empty() {
            self.resize(SMALLEST);
        }
        let mut i = self.find(key);
        if self.rows[HEADER + i][3] == 0 {
            if (self.groups + 1) * 2 > self.len() {
                self.resize(self.len() * 2);
                i = self.find(key);
            }
            let at = group([key[0], key[1], key[2], 0]);
            (self.lo, self.hi) = if self.groups == 0 { (at, at) } else { (self.lo.min(at), self.hi.max(at)) };
            self.groups += 1;
            self.rows[HEADER + i] = [key[0], key[1], key[2], 0];
        }
        if self.rows[HEADER + i][3] & bit == 0 {
            self.rows[HEADER + i][3] |= bit;
            self.changed.push(i as u32);
        }
    }

    pub fn remove(&mut self, pos: IVec3) {
        let (key, bit) = key_of(pos);
        if self.rows.is_empty() {
            return;
        }
        let mut hole = self.find(key);
        if self.rows[HEADER + hole][3] & bit == 0 {
            return;
        }
        self.rows[HEADER + hole][3] &= !bit;
        self.changed.push(hole as u32);
        if self.rows[HEADER + hole][3] != 0 {
            return;
        }
        // An empty row ends a probe: move back what was probed past this one.
        let last = self.len() - 1;
        let mut i = hole;
        loop {
            i = (i + 1) & last;
            let row = self.rows[HEADER + i];
            if row[3] == 0 {
                break;
            }
            let home = hash([row[0], row[1], row[2]]) & last;
            if (i.wrapping_sub(home) & last) >= (i.wrapping_sub(hole) & last) {
                self.rows[HEADER + hole] = row;
                self.changed.push(hole as u32);
                hole = i;
            }
        }
        self.rows[HEADER + hole] = [0; 4];
        self.changed.push(hole as u32);
        self.groups -= 1;
        let at = group([key[0], key[1], key[2], 0]);
        self.loose_bounds |= at.cmpeq(self.lo).any() || at.cmpeq(self.hi).any();
        // Well under what makes it grow again, so that a view's edge does not resize it.
        if self.len() > SMALLEST && self.groups * 8 <= self.len() {
            self.resize((self.groups * 4).next_power_of_two().max(SMALLEST));
        }
    }

    /// Writes what changed since the last call, or all of it into a table of another size.
    pub fn sync(&mut self, gpu: &mut dyn Backend, table: &mut CoverageBuffer) {
        if self.rows.is_empty() {
            self.resize(SMALLEST);
        }
        if std::mem::take(&mut self.loose_bounds) && self.groups != 0 {
            let held = || {
                self.rows[HEADER..]
                    .iter()
                    .filter(|row| row[3] != 0)
                    .map(|&row| group(row))
            };
            (self.lo, self.hi) = (held().fold(IVec3::MAX, IVec3::min), held().fold(IVec3::MIN, IVec3::max));
        }
        let (lo, hi) = if self.groups == 0 { (IVec3::MAX, IVec3::MIN) } else { (self.lo, self.hi) };
        let bounds = [lo, hi].map(|v| v.extend(0).to_array().map(|v| v as u32));
        let moved = self.rows[..HEADER] != bounds;
        self.rows[..HEADER].copy_from_slice(&bounds);
        let len = self.len();
        if table.buffer.is_none_or(|(_, size)| size != len) {
            table.release(gpu);
            table.buffer = Some((gpu.create_buffer(((HEADER + len) * 16) as u64, usage::STORAGE, "ready chunks"), len));
            self.uploaded = false;
        }
        let Some((buffer, _)) = table.buffer else { return };
        let write = |gpu: &mut dyn Backend, rows: std::ops::Range<usize>| {
            gpu.write_buffer(buffer, (rows.start * 16) as u64, bytemuck::cast_slice(&self.rows[rows]))
        };
        self.changed.sort_unstable();
        self.changed.dedup();
        if !self.uploaded || self.changed.len() * 4 > len {
            write(gpu, 0..HEADER + len);
        } else {
            if moved {
                write(gpu, 0..HEADER);
            }
            for run in self.changed.chunk_by(|a, b| a + 1 == *b) {
                let first = HEADER + run[0] as usize;
                write(gpu, first..first + run.len());
            }
        }
        self.changed.clear();
        self.uploaded = true;
    }
}

#[derive(Default)]
pub struct CoverageBuffer {
    /// The buffer and the rows of its table.
    pub buffer: Option<(BufferId, usize)>,
}

impl CoverageBuffer {
    pub fn release(&mut self, gpu: &mut dyn Backend) {
        if let Some((buffer, _)) = self.buffer.take() {
            gpu.destroy_buffer(buffer);
        }
    }
}
