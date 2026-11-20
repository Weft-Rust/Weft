//! Residency of one dimension. Consumers supply spatial demand. A server snapshot
//! owns its coordinate independently until its explicit release.
use crate::world::{Cube, View};
use glam::IVec3;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct ChunkLoader {
    pub cubes: FxHashMap<IVec3, Arc<Cube>>,
    /// Coordinates announced as modified while the authoritative payload is in transit.
    saved: FxHashSet<IVec3>,
    pub focus: View,
    pub heights: (i32, i32),
    regions: Vec<View>,
    held_focus: Vec<(View, (i32, i32))>,
    pub authoritative: FxHashSet<IVec3>,
    areas_changed: bool,
    releases: FxHashSet<IVec3>,
}

impl ChunkLoader {
    pub fn snapshot(&mut self, pos: IVec3, cube: Arc<Cube>) -> bool {
        self.authoritative.insert(pos);
        self.cubes.insert(pos, cube).is_some()
    }

    pub fn release_snapshot(&mut self, pos: IVec3) {
        self.authoritative.remove(&pos);
        self.consider_release(pos);
    }

    pub fn expect_snapshot(&mut self, pos: IVec3) {
        self.saved.insert(pos);
    }

    pub fn expects_snapshot(&self, pos: IVec3) -> bool {
        self.saved.contains(&pos)
    }

    /// Install all equal-priority areas and prepare their nearest columns first.
    pub fn replace_areas(&mut self, mut regions: Vec<View>) -> bool {
        regions.sort_unstable_by_key(|r| (r.center.to_array(), r.radius, r.down, r.up));
        regions.dedup();
        let release_focus = !self.held_focus.is_empty();
        self.held_focus.clear();
        if self.regions == regions && !release_focus {
            return false;
        }
        self.regions = regions;
        let gone: Vec<_> = self
            .cubes
            .keys()
            .copied()
            .filter(|p| !self.retained(*p))
            .collect();
        for pos in gone {
            self.consider_release(pos);
        }
        self.areas_changed = true;
        true
    }

    /// Retain the previous footprint while replacement spatial requests are in flight.
    pub fn hold_focus(&mut self) {
        let footprint = (self.focus.grown(2), self.heights);
        if self.focus.radius > 0 && !self.held_focus.contains(&footprint) {
            self.held_focus.push(footprint);
        }
    }

    pub fn replace_focus(&mut self, view: View, (lo, hi): (i32, i32)) {
        let range_moved = (lo, hi) != self.heights || view.radius != self.focus.radius;
        let was = self.focus.grown(2);
        (self.focus, self.heights) = (view, (lo, hi));
        // What left the view goes (a cube more around it, against flicker at the edge). A step
        // sideways only loses columns on the side left behind: a look at the columns that were
        // kept, not at every cube, which is more than a million at the longest view.
        let keep = view.grown(2);
        let gone: Vec<IVec3> = if range_moved {
            self.cubes
                .keys()
                .copied()
                .filter(|&p| !keep.column(p) || p.y < lo - 2 || p.y > hi + 2)
                .collect()
        } else {
            let r = was.radius;
            let cubes = &self.cubes;
            (-r..=r)
                .flat_map(|z| (-r..=r).map(move |x| IVec3::new(was.center.x + x, 0, was.center.z + z)))
                .filter(|&c| was.column(c) && !keep.column(c))
                .flat_map(|c| (lo - 2..=hi + 2).map(move |y| IVec3::new(c.x, y, c.z)))
                .filter(|p| cubes.contains_key(p))
                .collect()
        };
        for p in gone {
            // Other regions and server snapshots may still own this coordinate.
            if !self.retained(p) {
                self.consider_release(p);
            }
        }
        self.areas_changed = true;
    }

    pub fn regions(&self) -> &[View] {
        &self.regions
    }

    pub fn column_top(&self, p: IVec3) -> i32 {
        self.regions
            .iter()
            .filter(|r| r.contains(p))
            .map(|r| r.center.y + r.up)
            .chain((self.focus.radius > 0 && self.focus.column(p)).then_some(self.heights.1))
            .max()
            .unwrap_or(p.y)
    }

    pub fn requested(&self, p: IVec3) -> bool {
        let (lo, hi) = self.heights;
        (self.focus.radius > 0 && self.focus.column(p) && (lo..=hi).contains(&p.y)) || self.in_regions(p)
    }

    pub fn in_regions(&self, p: IVec3) -> bool {
        self.regions.iter().any(|r| r.contains(p))
    }

    pub fn retained(&self, p: IVec3) -> bool {
        let (lo, hi) = self.heights;
        self.authoritative.contains(&p)
            || self
                .held_focus
                .iter()
                .any(|(area, (lo, hi))| area.column(p) && (lo - 2..=hi + 2).contains(&p.y))
            || self.in_regions(p)
            || (self.focus.radius > 0 && self.focus.grown(2).column(p) && (lo - 2..=hi + 2).contains(&p.y))
    }

    // Saved declarations can precede their snapshots, including above the loading range.
    fn trim_saved(&mut self) {
        self.saved.retain(|&p| {
            self.authoritative.contains(&p)
                || self.held_focus.iter().any(|(area, _)| area.column(p))
                || self.regions.iter().any(|r| r.contains(p))
                || (self.focus.radius > 0 && self.focus.grown(2).column(p))
        });
    }

    /// Reconcile after all demand changes in this delivery. A move can release and
    /// reacquire a cube under a different region without interrupting its lifetime.
    fn consider_release(&mut self, p: IVec3) {
        self.releases.insert(p);
    }

    pub fn finish_delivery(&mut self) -> Vec<IVec3> {
        if std::mem::take(&mut self.areas_changed) {
            self.trim_saved();
        }
        std::mem::take(&mut self.releases)
            .into_iter()
            .filter(|&p| !self.retained(p) && self.cubes.remove(&p).is_some())
            .collect()
    }
}
