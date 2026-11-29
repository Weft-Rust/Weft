//! A camera of its own: around the player on O, the change into it eased.

use weft_sdk::*;

pub static ORBIT: CameraMode = CameraMode::named("orbit");
static ORBIT_KEY: Key = Key::named("orbit");
static RETURN_VIEW: EntityKind = EntityKind::named("return_view");
static DISPLAY: EntityKind = EntityKind::named("survey_display");
/// A surface that only tells of what crosses it.
static TRIPWIRE: EntityKind = EntityKind::named("tripwire");
static TRIPPED: Component<Tripped> = Component::named("testmod:tripped");
/// Ways through surfaces the engine's tests put up by hand: what crosses one is sent on.
static GATE: Block = Block::named("gate");
static GATES: Passages = Passages::named("testmod:gate", "testmod:gate_trip");

value! {
    /// The last crossing of a tripwire and how many there were, kept on it for whoever asks.
    #[derive(Default)]
    pub struct Tripped {
        pub entity: u64,
        pub fraction: f64,
        pub count: u32,
        pub side: i32,
    }
}

pub fn register(r: &mut Registry) {
    r.entity(&DISPLAY)
        .attach(&SURFACE_VIEW)
        .attach(&SCENE_INTEREST)
        .surface_camera(|client, id, _, viewer| {
            let interest = client.component_of(id, &SCENE_INTEREST)?;
            Some(SurfaceOutput {
                pose: ViewPose { eye: interest.target, ..*viewer },
                dimension: interest.dimension,
                mapping: SurfaceOutput::PROJECTIVE,
                ..SurfaceOutput::default()
            })
        });
    // Fold the viewer's path through a vertical frame into the supplied destination.
    r.entity(&RETURN_VIEW)
        .attach(&SURFACE_VIEW)
        .attach(&SCENE_INTEREST)
        .surface_camera(|client, id, surface, viewer| {
            let destination = client.component_of(id, &SCENE_INTEREST)?;
            let target = destination.target;
            let [x, y, z] = std::array::from_fn(|i| viewer.eye[i] - surface.center[i]);
            let turn = |[x, y, z]: [f64; 3]| [-x, y, -z];
            let side = if z >= 0. { 1. } else { -1. };
            Some(SurfaceOutput {
                pose: ViewPose {
                    eye: [target[0] - x, target[1] + y, target[2] - z],
                    forward: turn(viewer.forward),
                    up: turn(viewer.up),
                    ..*viewer
                },
                dimension: destination.dimension,
                clip_plane: [0., 0., side, -side * target[2]],
                mapping: SurfaceOutput::PROJECTIVE,
                ..Default::default()
            })
        });
    r.passages(&GATES);
    // A block that can hold one, with the camera through its opening.
    r.block(&GATE)
        .texture("red_sand")
        .hardness(1.0)
        .passage(&GATES);
    r.entity_component(&TRIPPED, Tripped::default(), 0);
    r.entity(&TRIPWIRE)
        .attach(&SURFACE_VIEW)
        .attach(&SURFACE_LINK)
        .attach(&TRIPPED);
    r.on_event(&SURFACE_CROSSED, |crossings| {
        let w = crossings.world();
        for crossed in crossings.iter() {
            if let Some(tripped) = w.component_mut(crossed.holder, &TRIPPED) {
                *tripped = Tripped { entity: crossed.entity, fraction: crossed.fraction, count: tripped.count + 1, side: crossed.side };
            }
        }
    });
    r.camera(&ORBIT)
        .shot(shot::orbit(6.0))
        .key(&ORBIT_KEY, "O")
        .transition(0.5, easing::SMOOTH);
}
