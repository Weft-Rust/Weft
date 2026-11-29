use weft_abi::{SceneInterest, SurfaceOutput, SurfaceVeil, SurfaceView, ViewPose, data::bytes_of};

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
fn subscription_can_request_a_different_target_than_the_output() {
    let interest = SceneInterest { target: [-90000., 60., 60.], dimension: weft_abi::fnv(b"example:moon"), ..Default::default() };
    assert_eq!(interest.reach, SceneInterest::REACH, "an interest that does not say opens from the default distance");
    assert_eq!(SceneInterest::from_bytes(&bytes_of(&interest)), Some(interest));
    let near = SceneInterest { reach: 12., ..interest };
    assert_eq!(SceneInterest::from_bytes(&bytes_of(&near)), Some(near));
    // A horizon is a seventh word: none unless said, and any distance, also one not past the
    // reach, which the engine reads as none.
    assert_eq!(interest.horizon, 0., "an interest that does not say closes at its reach");
    assert_eq!(bytes_of(&interest).len(), 56);
    assert_eq!(<SceneInterest as weft_abi::Schema>::SCHEMA, "{target:[f64;3],dimension:u64,reach:f64,frame:u64,horizon:f64}");
    for horizon in [128., 4.] {
        let far = SceneInterest { horizon, ..interest };
        assert_eq!(SceneInterest::from_bytes(&bytes_of(&far)), Some(far));
    }
    assert_eq!(SceneInterest::from_bytes(&bytes_of(&interest)[..48]), None, "an interest of before the horizon subscribes to nothing");
    let local = SurfaceOutput { dimension: weft_abi::fnv(b"example:earth"), ..Default::default() };
    assert!(local.valid());
    for invalid in [
        SceneInterest::default(),
        SceneInterest { target: [f64::NAN; 3], ..interest },
        SceneInterest { reach: 0., ..interest },
        SceneInterest { reach: -4., ..interest },
        SceneInterest { reach: f64::INFINITY, ..interest },
        SceneInterest { horizon: -1., ..interest },
        SceneInterest { horizon: f64::NAN, ..interest },
        SceneInterest { horizon: f64::INFINITY, ..interest },
    ] {
        assert_eq!(SceneInterest::from_bytes(&bytes_of(&invalid)), None);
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

#[test]
fn a_veil_that_says_nothing_or_cannot_be_drawn_is_the_engines_own() {
    let veil = SurfaceVeil {
        low: [0.1, 0., 0.3],
        high: [0.4, 0.1, 0.8],
        edge: [1.; 3],
        edge_width: 0.04,
        soft: 0.,
        scale: 2.,
        speed: 0.,
        seconds: SurfaceVeil::SECONDS,
        dust: [0.6, 0.3, 1.],
        dust_size: 0.1,
        dust_share: 0.4,
        dust_depth: 0.,
        churn: 1.,
        mist_depth: 2.,
        ripple: 0.05,
        ripple_length: 0.6,
        ripple_speed: 0.6,
    };
    let bytes = bytes_of(&veil);
    assert_eq!(SurfaceVeil::from_bytes(&bytes), Some(veil));
    let plain = SurfaceVeil {
        dust: [0.; 3],
        dust_size: 0.,
        dust_share: 0.,
        churn: 0.,
        mist_depth: 0.,
        ripple: 0.,
        ripple_length: 0.,
        ripple_speed: 0.,
        ..veil
    };
    assert_eq!(SurfaceVeil::from_bytes(&bytes_of(&plain)), Some(plain), "a veil need have no motes, no depth and no ripples");
    assert_eq!(SurfaceVeil::from_bytes(&bytes[..bytes.len() - 1]), None);
    for invalid in [
        SurfaceVeil::default(),
        SurfaceVeil { scale: 0., ..veil },
        SurfaceVeil { seconds: 0., ..veil },
        SurfaceVeil { low: [-0.1, 0., 0.], ..veil },
        SurfaceVeil { edge: [f32::NAN; 3], ..veil },
        SurfaceVeil { edge_width: -1., ..veil },
        SurfaceVeil { soft: f32::INFINITY, ..veil },
        SurfaceVeil { dust: [0., -1., 0.], ..veil },
        SurfaceVeil { dust_size: f32::NAN, ..veil },
        SurfaceVeil { dust_share: -0.1, ..veil },
        SurfaceVeil { dust_depth: -1., ..veil },
        SurfaceVeil { churn: -1., ..veil },
        SurfaceVeil { mist_depth: f32::NAN, ..veil },
        SurfaceVeil { ripple: -0.1, ..veil },
        SurfaceVeil { ripple_length: f32::INFINITY, ..veil },
        SurfaceVeil { ripple_speed: -1., ..veil },
    ] {
        assert_eq!(SurfaceVeil::from_bytes(&bytes_of(&invalid)), None, "{invalid:?}");
    }
}
