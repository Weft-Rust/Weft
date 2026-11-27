use super::*;

#[test]
fn a_view_reads_the_main_cameras_sun_maps_at_the_same_place() {
    let mut main: Scene = bytemuck::Zeroable::zeroed();
    let far =
        Mat4::from_cols_array_2d(&[[0.01, 0.0, 0.002, 0.0], [0.0, 0.012, 0.001, 0.0], [0.003, 0.0, 0.0009, 0.0], [0.1, -0.2, 0.4, 1.0]]);
    main.sun_far_view = far.to_cols_array_2d();
    main.sun_far_blend = [0.25, 0.0, 0.0, 0.0];
    main.sun_grid = [0.5, 0.0, 0.75, 0.8];
    let eye = DVec3::new(10.5, 70.0, -3.75);
    let sun = MainSun::of(&main, eye, BufferId(7));

    let other = DVec3::new(-41.25, 66.5, 120.0);
    let mut scene: Scene = bytemuck::Zeroable::zeroed();
    sun.lend(&mut scene, other);

    // One block of the world, as each camera's shader sees it: relative to its own eye.
    let block = DVec3::new(3.0, 64.0, 90.0);
    let seen = |matrix: [[f32; 4]; 4], from: DVec3| Mat4::from_cols_array_2d(&matrix).transform_point3((block - from).as_vec3());
    let (here, there) = (seen(main.sun_far_view, eye), seen(scene.sun_far_view, other));
    assert!(here.distance(there) < 1e-4, "{here} against {there}");
    assert_eq!(scene.sun_far_blend[0], 0.25);
    assert_ne!(scene.sun_far_blend[1], 0.0, "the detailed map is fitted around the main camera alone");
    assert_eq!(scene.sun_grid[3], 0.8);
    assert_eq!(&scene.sun_grid[..3], &[0.75, 0.5, 0.0], "its own place on the world's grid");
    assert_eq!(scene.sun_view, [[0.0; 4]; 4]);
}
