use weft_abi::{SurfaceOutput, SurfaceView, ViewPose, data::bytes_of};

#[test]
fn tilted_geometry_has_no_dependency_on_a_scene_subscription() {
    let view = SurfaceView { center: [1., 2., 3.], half_right: [2., 1., 0.], half_up: [0., 0., 4.] };
    let bytes = bytes_of(&view);
    assert_eq!(SurfaceView::from_bytes(&bytes), Some(view));
    assert_eq!(SurfaceView::from_bytes(&bytes[..bytes.len() - 1]), None);
    for invalid in [SurfaceView::default(), SurfaceView { half_up: view.half_right, ..view }, SurfaceView { center: [f64::NAN; 3], ..view }]
    {
        assert_eq!(SurfaceView::from_bytes(&bytes_of(&invalid)), None);
    }
}

#[test]
fn fixed_camera_works_without_clipping_or_an_exit_orientation() {
    let pose = ViewPose { eye: [7., 80., 42.], forward: [0., -1., 0.], up: [1., 0., 0.], ..Default::default() };
    let output = SurfaceOutput { pose, dimension: 42, ..Default::default() };
    assert!(output.valid());
    assert_eq!(output.mapping, SurfaceOutput::UV);
    for invalid in [
        SurfaceOutput { pose: ViewPose { up: pose.forward, ..pose }, ..output },
        SurfaceOutput { dimension: 0, ..output },
        SurfaceOutput { mapping: 12, ..output },
        SurfaceOutput { clip_plane: [0., 0., 0., 1.], ..output },
        SurfaceOutput { pose: ViewPose { fov_y: 180., ..pose }, ..output },
    ] {
        assert!(!invalid.valid());
    }
}
