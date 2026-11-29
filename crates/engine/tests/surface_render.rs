use glam::{DVec3, Vec3, Vec4};
use weft_abi::{SurfaceView, ViewPose};
use weft_engine::client::world_render::{Camera, clip_aperture, select_apertures};
use weft_render::Shader;

#[test]
fn tilted_and_vertical_cameras_keep_their_own_up_and_fov() {
    for (forward, up) in [(DVec3::Y, DVec3::X), (-DVec3::Y, DVec3::NEG_Z), (DVec3::new(0.1, 0.2, -0.9).normalize(), DVec3::new(1., 1., 0.))]
    {
        let pose = ViewPose { eye: [100., 11., -42.], forward: forward.to_array(), up: up.to_array(), fov_y: 41. };
        let cam = Camera::from_surface(&pose).unwrap();
        let up = (up - forward * forward.dot(up)).normalize();
        assert!((cam.view().transform_vector3(forward.as_vec3()) - Vec3::NEG_Z).length() < 1e-5);
        assert!((cam.view().transform_vector3(up.as_vec3()) - Vec3::Y).length() < 1e-5);
        assert_eq!(cam.fov, 41.);
        let matrix = cam.clipped_view_projection(1.3, Vec4::ZERO).unwrap();
        assert!(matrix.abs_diff_eq(cam.proj(1.3) * cam.view(), 1e-5));
    }
}

#[test]
fn oblique_plane_clips_the_requested_side_and_preserves_image_xy() {
    let cam = Camera::from_surface(&ViewPose::default()).unwrap();
    let aspect = 1.6;
    let plane = Vec4::new(0.2, 0., -1., -4.);
    for p in [plane, -plane] {
        let projection = cam.clipped_view_projection(aspect, p).unwrap();
        for point in [Vec3::new(0., 0., -3.), Vec3::new(0.5, -0.5, -4.), Vec3::new(-1., 1., -6.)] {
            let original = cam.proj(aspect) * cam.view() * point.extend(1.);
            let clip = projection * point.extend(1.);
            assert_eq!(p.dot(point.extend(1.)) >= 0., clip.z >= 0. && clip.z <= clip.w);
            assert_eq!(original.x, clip.x);
            assert_eq!(original.y, clip.y);
            assert_eq!(original.w, clip.w);
        }
    }
}

#[test]
fn surface_compositor_compiles_with_engine_bindings() {
    let code = include_str!("../assets/shaders/surface_view.wgsl");
    let shader = Shader::from_wgsl("surface view", code).unwrap();
    assert_eq!(shader.buffers, [(0, weft_render::BufferKind::StorageRead)]);
    // The geometry regression below requires the true fragment depth; interpolating
    // saturated vertex depths cannot implement it when a triangle straddles near.
    let fs = shader
        .module
        .entry_points
        .iter()
        .find(|entry| entry.name == "fs")
        .unwrap();
    let output = fs.function.result.as_ref().unwrap().ty;
    let naga::TypeInner::Struct { members, .. } = &shader.module.types[output].inner else { panic!("missing depth output") };
    assert!(
        members
            .iter()
            .any(|m| m.binding == Some(naga::Binding::BuiltIn(naga::BuiltIn::FragDepth)))
    );
}

#[test]
fn a_plane_facing_away_from_every_view_ray_is_skipped() {
    let cam = Camera { pos: DVec3::ZERO, yaw: 0., pitch: 0., fov: 70., bob: (Vec3::ZERO, 0., 0.) };
    assert!(
        cam.clipped_view_projection(1.6, Vec4::new(0., 0., 1., -4.))
            .is_none()
    );
}

#[test]
fn tilted_aperture_remains_visible_across_the_near_plane_from_either_side() {
    // Some corners lie behind the eye, although the eye has not crossed the plane.
    // Move both directions, viewing the same physical aperture with opposite windings.
    for side in [-1., 1.] {
        let right = Vec3::new(side, 0., 0.8);
        let up = Vec3::Y;
        let center = Vec3::new(0., 0., -0.04);
        assert_eq!(right.cross(up).dot(-center).signum(), side);
        let camera = Camera::from_surface(&ViewPose::default()).unwrap();
        let projection = camera.proj(1.);
        let corners = [-right - up, right - up, -right + up, right + up].map(|r| projection * (center + r).extend(1.));
        assert!(corners.iter().any(|v| v.w < 0.));
        assert!(corners.iter().any(|v| v.w > v.z));
        let polygon = clip_aperture(corners);
        assert!((3..=9).contains(&polygon.len()));
        let mut near = false;
        let mut far = false;
        for vertex in &polygon {
            let clip = Vec4::from(vertex.point);
            assert!(clip.w > 0.);
            assert!(clip.x.abs() <= clip.w + 1e-5 && clip.y.abs() <= clip.w + 1e-5);
            let [u, v] = vertex.uv;
            let world = center + right * (u * 2. - 1.) + up * (1. - v * 2.);
            assert!(clip.abs_diff_eq(projection * world.extend(1.), 1e-5));
            near |= clip.z > clip.w;
            far |= clip.z < clip.w;
        }
        assert!(near && far);
        // The triangle crosses near inside its area. At each fragment its true depth
        // is near / ray distance; interpolating saturated corner depths underestimates it.
        let closest = polygon
            .iter()
            .max_by(|a, b| (1. / a.point[3]).total_cmp(&(1. / b.point[3])))
            .unwrap();
        let furthest = polygon
            .iter()
            .min_by(|a, b| (1. / a.point[3]).total_cmp(&(1. / b.point[3])))
            .unwrap();
        let depths = [closest, furthest].map(|p| p.point[2] / p.point[3]);
        let midpoint = ((depths[0] + depths[1]) * 0.5).min(1.);
        let clamped_corners = (depths[0].min(1.) + depths[1].min(1.)) * 0.5;
        assert!(midpoint > clamped_corners + 0.01);
    }
}

#[test]
fn visible_apertures_are_ranked_by_screen_area_after_culling() {
    let camera = Camera::from_surface(&ViewPose::default()).unwrap();
    let geometry = [
        (1, [0., 0., -1.]), // visible, but mod disables the surface
        (2, [0., 0., -2.]),
        (3, [0., 0., -3.]),
        (4, [0., 0., -4.]),
        (5, [0., 0., 1.]),
        (6, [0., 0., -50.]),
        (7, [3., 0., -1.]),
    ]
    .into_iter()
    .rev()
    .map(|(holder, center)| {
        (holder, SurfaceView { center, half_right: [if holder == 4 { 2.0 } else { 0.25 }, 0., 0.], half_up: [0., 0.25, 0.] })
    });
    let mut calls = Vec::new();
    let (candidates, visible) = select_apertures(&camera, 1., geometry, |holder, _, _| {
        calls.push(holder);
        (holder != 1).then_some(holder)
    });
    assert_eq!(candidates, 4);
    calls.sort_unstable();
    assert_eq!(calls, [1, 2, 3, 4]);
    assert_eq!(visible, [4, 2, 3]);
}

#[test]
fn coincident_exit_plane_preserves_depth_order_at_both_orientations() {
    for direction in [-1., 1.] {
        let camera = Camera::from_surface(&ViewPose { forward: [0., 0., direction], ..Default::default() }).unwrap();
        for offset in [-1e-6, 0., 1e-6] {
            let projection = camera
                .clipped_view_projection(1., Vec4::new(0., 0., direction as f32, offset))
                .unwrap();
            let depth = |distance: f32| {
                let p = projection * Vec4::new(0., 0., direction as f32 * distance, 1.);
                p.z / p.w
            };
            assert!(depth(0.5) > depth(20.) && depth(20.) > 0.);
        }
    }
}

/// `atmosphere_limit` of `sky.wgsl`: how far along a ray the depth of a pixel is. It lays the
/// air over a finished view, and has to hold for a view cut at the plane of its opening as it
/// does for the main camera.
fn limit(view_proj: glam::Mat4, dir: Vec3, depth: f32) -> f32 {
    let along = view_proj * dir.extend(0.);
    let at_origin = view_proj.w_axis;
    if depth <= 0. {
        return at_origin.z / 1e-8;
    }
    (at_origin.z - depth * at_origin.w) / (depth * along.w - along.z).max(1e-8)
}

#[test]
fn the_depth_of_a_pixel_gives_its_distance_in_a_cut_view_too() {
    let cam = Camera::from_surface(&ViewPose::default()).unwrap();
    let aspect = 1.6;
    // Camera-relative, as the scene's matrix is: the camera stands at the origin.
    let plane = Vec4::new(0.2, 0., -1., -4.);
    for projection in [cam.proj(aspect) * cam.view(), cam.clipped_view_projection(aspect, plane).unwrap()] {
        for point in [Vec3::new(0.3, -0.2, -5.), Vec3::new(-2., 1., -40.), Vec3::new(4., 6., -170.)] {
            let clip = projection * point.extend(1.);
            let depth = clip.z / clip.w;
            assert!(depth > 0. && depth < 1., "{point} is drawn: {depth}");
            let found = limit(projection, point.normalize(), depth);
            assert!((found - point.length()).abs() < point.length() * 1e-3, "{point}: {found}");
        }
        assert!(limit(projection, Vec3::NEG_Z, 0.) > 1e6, "nothing drawn there: the sky is as far as it gets");
    }
}

/// `sky::screen_rays`: the sky's shader takes the ray through the screen at (x, y) for the
/// middle one plus x and y times the two beside it. That has to hold for a view cut at the
/// plane of its opening, whose near plane is tilted, as it does for the main camera.
#[test]
fn the_skys_rays_of_a_cut_view_are_those_of_the_same_view_uncut() {
    use weft_engine::client::{record::Lens, sky::screen_rays};
    let cam = Camera { pos: DVec3::new(3., 70., -9.), yaw: 0.7, pitch: -0.3, fov: 70., bob: (Vec3::new(0.02, -0.03, 0.), 0.01, 0.02) };
    let aspect = 1.6;
    let whole = cam.proj(aspect);
    let cut = cam
        .clipped_projection(aspect, Vec4::new(0.3, 0.1, -1., -4.))
        .unwrap();
    assert_ne!(whole, cut);
    let through = |projection: glam::Mat4, x: f32, y: f32| {
        let (middle, right, up) = screen_rays(&Lens { cam, projection, culling: projection * cam.view() });
        middle + (right - middle) * x + (up - middle) * y
    };
    for (x, y) in [(0., 0.), (1., 1.), (-1., 0.5), (0.3, -0.9), (-0.7, -0.2)] {
        let ray = through(cut, x, y);
        let same = through(whole, x, y);
        assert!((ray.normalize() - same.normalize()).length() < 1e-5, "({x}, {y}): {ray} against {same}");
        // And it is the ray of that place on the screen: a point along it, seen from the eye,
        // falls there.
        let eye = cam.view().inverse().w_axis.truncate();
        let clip = cut * cam.view() * (eye + ray.normalize() * 30.).extend(1.);
        assert!((clip.x / clip.w - x).abs() < 1e-4 && (clip.y / clip.w - y).abs() < 1e-4, "({x}, {y}) falls at {clip}");
    }
}
