//! A move at a frame's opening as the game takes it: the engine tells of the middle of the box
//! going through the rectangle (`opening::step`), and the passage admits a body that fits.
use weft_engine::opening::{Step, middle, step};
use weft_sdk::{EntitySize, Passage, SurfaceCrossed};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Contact {
    Outside,
    OnPlane,
    Through,
}

/// What the move of a body's feet from `old` to `new` is at the opening, and how much of the
/// move lay before it.
pub fn crossing(passage: &Passage, old: [f64; 3], new: [f64; 3], width: f32, height: f32) -> (Contact, f64) {
    let tall = f64::from(height);
    match step(&passage.opening, middle(old.into(), tall), middle(new.into(), tall)) {
        Step::Apart => (Contact::Outside, 1.),
        Step::Rests => (Contact::OnPlane, 1.),
        Step::Through(pass) => {
            let crossed = SurfaceCrossed {
                point: pass.point.to_array(),
                uv: pass.uv,
                fraction: pass.fraction,
                side: pass.side,
                ..Default::default()
            };
            if passage.admits(&crossed, EntitySize { width, height, eye: 0. }) {
                (Contact::Through, pass.fraction)
            } else {
                (Contact::Outside, 1.)
            }
        }
    }
}
