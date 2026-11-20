//! Generation order for spatial requests. Each column interval is visited once.
use crate::world::View;
use glam::IVec2;
use rustc_hash::FxHashMap;

#[derive(Default)]
pub struct Columns(Vec<(IVec2, i32, i32)>);

impl Columns {
    pub fn reset(&mut self, areas: &[View]) {
        let mut spans = FxHashMap::<IVec2, Vec<(i32, i32, i64)>>::default();
        for area in areas {
            for z in -area.radius..=area.radius {
                for x in -area.radius..=area.radius {
                    let offset = IVec2::new(x, z);
                    let distance = offset.as_i64vec2().length_squared();
                    if distance <= i64::from(area.radius).pow(2) {
                        let col = IVec2::new(area.center.x, area.center.z) + offset;
                        spans
                            .entry(col)
                            .or_default()
                            .push((area.center.y - area.down, area.center.y + area.up, distance));
                    }
                }
            }
        }
        let mut jobs = Vec::new();
        for (col, mut ranges) in spans {
            ranges.sort_unstable();
            let mut iter = ranges.into_iter();
            if let Some((mut lo, mut hi, mut priority)) = iter.next() {
                for (start, end, distance) in iter {
                    if start > hi.saturating_add(1) {
                        jobs.push((priority, col.to_array(), lo, hi));
                        (lo, hi, priority) = (start, end, distance);
                    } else {
                        hi = hi.max(end);
                        priority = priority.min(distance);
                    }
                }
                jobs.push((priority, col.to_array(), lo, hi));
            }
        }
        jobs.sort_unstable_by(|a, b| b.cmp(a));
        self.0.clear();
        self.0.extend(
            jobs.into_iter()
                .map(|(_, col, lo, hi)| (col.into(), lo, hi)),
        );
    }

    pub fn next(&self) -> Option<(IVec2, i32, i32)> {
        self.0.last().copied()
    }
    pub fn finish(&mut self) {
        self.0.pop();
    }
}
