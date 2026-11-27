use super::*;
use glam::{Vec3, Vec4};

#[test]
fn a_target_is_sized_in_steps_up_to_the_whole_picture() {
    let whole = [1920, 1080];
    let mut sizing = Sizing::default();
    assert_eq!(sizing.fit([1, 1], whole), [STEP, STEP], "the smallest holds a step");
    assert_eq!(Sizing::default().fit([64, 65], whole), [64, 128], "a full step is not rounded past");
    assert_eq!(Sizing::default().fit([600, 700], whole), [640, 704]);
    // The frame's height is no multiple of a step: a view that fills it has the frame's size.
    assert_eq!(Sizing::default().fit([1900, 1070], whole), [1920, 1080]);
    assert_eq!(Sizing::default().fit([4000, 4000], whole), whole, "never past the whole picture");
}

#[test]
fn a_target_grows_at_once_and_shrinks_only_after_a_while() {
    let whole = [1920, 1080];
    let mut sizing = Sizing::default();
    assert_eq!(sizing.fit([300, 300], whole), [320, 320]);
    assert_eq!(sizing.fit([330, 300], whole), [384, 320], "more is shown: it grows in the frame it is");
    // At the edge of a step, one way and back: the textures stay.
    for want in [[310, 300], [330, 300], [260, 300], [330, 300]] {
        assert_eq!(sizing.fit(want, whole), [384, 320]);
    }
    // A step less is not worth new textures, however long.
    for _ in 0..200 {
        assert_eq!(sizing.fit([300, 300], whole), [384, 320]);
    }
    // Two steps less, but not for long enough.
    for _ in 0..29 {
        assert_eq!(sizing.fit([200, 300], whole), [384, 320]);
    }
    assert_eq!(sizing.fit([330, 300], whole), [384, 320]);
    for _ in 0..29 {
        assert_eq!(sizing.fit([200, 300], whole), [384, 320], "the frames before the view was large again do not count");
    }
    assert_eq!(sizing.fit([200, 300], whole), [256, 320], "two steps less for thirty frames");
    // The window made smaller than the targets: they follow at once.
    assert_eq!(sizing.fit([200, 300], [200, 150]), [200, 150]);
}

#[test]
fn a_target_lies_over_the_part_shown_inside_the_whole_picture() {
    let whole = [1920, 1080];
    let mut sizing = Sizing::default();
    let want = Rect { origin: [1700, 40], size: [200, 300] };
    let size = sizing.fit(want.size, whole);
    let place = sizing.place(want, whole);
    assert_eq!(place.size, size);
    assert_eq!(place.origin, [1920 - 256, 40], "held inside the picture at its edge");
    for axis in 0..2 {
        assert!(place.origin[axis] <= want.origin[axis]);
        assert!(place.origin[axis] + place.size[axis] >= want.origin[axis] + want.size[axis]);
        assert!(place.origin[axis] + place.size[axis] <= whole[axis]);
    }
    assert_eq!(sizing.place(Rect::whole(whole), whole).origin, [0, 0]);
}

/// The pixel a point falls on: of a picture of `size` drawn by `projection`.
fn pixel(projection: Mat4, point: Vec3, size: [u32; 2]) -> [f32; 2] {
    let clip = projection * point.extend(1.);
    let ndc = clip / clip.w;
    [(ndc.x * 0.5 + 0.5) * size[0] as f32, (0.5 - ndc.y * 0.5) * size[1] as f32]
}

#[test]
fn a_point_falls_on_the_same_pixel_of_the_part_as_of_the_whole_less_its_origin() {
    let whole = [1920, 1080];
    let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(70f32.to_radians(), 1920. / 1080., 0.05);
    // A view cut at the plane of its opening has another depth row. Where a point falls is the same.
    let mut cut = projection;
    cut.x_axis.z = 0.3;
    cut.y_axis.z = -0.1;
    cut.w_axis.z *= 4.;
    for part in [
        Rect { origin: [640, 256], size: [448, 320] },
        Rect { origin: [0, 0], size: [64, 64] },
        Rect { origin: [1664, 760], size: [256, 320] },
        Rect::whole(whole),
    ] {
        for projection in [projection, cut] {
            let cropped = part.crop(whole) * projection;
            for point in [Vec3::new(0., 0., -5.), Vec3::new(1.5, -0.7, -3.), Vec3::new(-4., 2.2, -9.), Vec3::new(6., -3., -8.)] {
                let [x, y] = pixel(projection, point, whole);
                let [px, py] = pixel(cropped, point, part.size);
                assert!((px - (x - part.origin[0] as f32)).abs() < 1e-2, "{part:?} {point}: x {px} of {x}");
                assert!((py - (y - part.origin[1] as f32)).abs() < 1e-2, "{part:?} {point}: y {py} of {y}");
                // Depth is what it was: what is drawn into the part is tested as in the whole.
                let (a, b) = (projection * point.extend(1.), cropped * point.extend(1.));
                assert_eq!(Vec4::new(a.z, a.w, 0., 0.), Vec4::new(b.z, b.w, 0., 0.));
            }
        }
    }
    assert!(
        Rect::whole(whole)
            .crop(whole)
            .abs_diff_eq(Mat4::IDENTITY, 1e-6)
    );
}
