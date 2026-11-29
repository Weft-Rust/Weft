use glam::{IVec2, IVec3};
use weft_engine::client::terrain::columns::Columns;
use weft_engine::world::View;

#[test]
fn overlap_is_scanned_once_and_disjoint_heights_stay_separate() {
    let area = |x, y, down, up| View { center: IVec3::new(x, y, 0), radius: 1, down, up };
    let mut columns = Columns::default();
    columns.reset(&[area(0, 0, 1, 2), area(1, 2, 1, 2), area(0, 8, 0, 1)]);
    let mut spans = Vec::new();
    while let Some((col, lo, hi)) = columns.next() {
        if col == IVec2::ZERO {
            spans.push((lo, hi));
        }
        columns.finish();
    }
    spans.sort_unstable();
    assert_eq!(spans, [(-1, 4), (8, 9)]);
}
