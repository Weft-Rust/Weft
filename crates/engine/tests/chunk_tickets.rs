use glam::IVec3;
use std::{cell::Cell, path::Path};
use weft_abi::{self as abi, force_load};
use weft_engine::host::queue_chunk_ticket;
use weft_engine::{
    content::{Content, freeze},
    physics::Transform,
    server::{Dim, DimEvent, entity::Entity},
    steps::{Calc, Run, StepDef},
};

#[test]
fn chunk_ticket_coordinates_and_permission_follow_the_target_space() {
    const BODY: u64 = 38;
    const KEY: u64 = 91;
    const FROM: IVec3 = IVec3::new(19, -1, 16);
    const TO: IVec3 = IVec3::new(-1, 16, -17);
    const OFFSET: IVec3 = IVec3::new(32, -16, 48);
    // A native step observes the same caller, frame and Query as a mod's question handler.
    thread_local! {
        static ASKED: Cell<Option<(u32, u64, u32, IVec3, u64, f64)>> = const { Cell::new(None) };
    }
    fn policy(d: &mut Dim, frame: u64, _: &'static Content, q: &abi::Query, answer: &mut Calc) {
        let seen = (d.id, frame, q.dim, IVec3::from_array(q.pos.to_array()), q.other, q.amount);
        assert!(ASKED.replace(Some(seen)).is_none(), "permission asked twice");
        if q.amount == f64::from(force_load::ALL) {
            answer.value = 0.;
        }
    }
    let mut c = freeze(vec![], vec![], "", &Path::new(env!("CARGO_MANIFEST_DIR")).join("assets")).unwrap();
    let steps = &mut c.game.steps;
    let index = steps.defs.len() as u32;
    steps
        .defs
        .push(StepDef { name: "test:ticket".into(), hash: abi::fnv(b"test:ticket"), phase: 0, run: Run::Native(policy) });
    steps
        .chains
        .insert(abi::action::FORCE_LOAD.into(), vec![index]);
    let c = Box::leak(Box::new(c));

    // Address the same fixed root bounds from outside and inside dimension 1. Only
    // the local call should follow the translated body. The first endpoint is unsorted.
    for (caller, target, shift) in [(0, Some(1), IVec3::ZERO), (1, Some(1), IVec3::ZERO), (1, None, OFFSET)] {
        let mut d = Dim::new(caller, 0, Default::default(), Default::default());
        d.entities
            .insert(c, Entity::new(BODY, c.game.player_kind, OFFSET.as_dvec3() + Transform::FEET, 1.));
        d.bodies.insert(BODY, Default::default());
        let mode = force_load::BLOCK_ENTITIES;
        let request = |d: &mut Dim, target, mode| queue_chunk_ticket(d, BODY, c, target, KEY, [FROM, TO], mode, 37);
        assert!(request(&mut d, target, mode));
        assert_eq!(ASKED.take(), Some((caller, BODY, 1, FROM + shift, KEY, f64::from(mode))));
        assert!(!request(&mut d, target, force_load::ALL));
        assert_eq!(ASKED.take(), Some((caller, BODY, 1, FROM + shift, KEY, f64::from(force_load::ALL))));
        let [DimEvent::ForceLoad { dim, key, min, max, mode: queued, ticks }] = d.events.as_slice() else { panic!("expected one ticket") };
        assert_eq!((*dim, *key, *queued, *ticks), (1, KEY, mode, 37));
        assert_eq!((*min, *max), (IVec3::new(-1, -1, -2) + shift / 16, IVec3::new(1, 1, 1) + shift / 16));
        d.events.clear();
        assert!(!request(&mut d, Some(u32::MAX), mode));
        assert!(request(&mut d, target, force_load::OFF));
        assert_eq!(ASKED.take(), None);
        assert!(matches!(d.events.as_slice(), [DimEvent::ForceLoad { dim: 1, key: KEY, mode: force_load::OFF, .. }]));
    }
}
