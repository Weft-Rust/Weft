use wormhole::heartbeat::Heartbeat;

#[test]
fn offset_clocks_disappearance_and_reopening() {
    let mut h = Heartbeat::default();
    h.observe(10, Some(90_000));
    assert!(!h.live(10));
    h.observe(11, Some(90_001));
    assert!(h.live(11));
    for t in 12..=14 {
        h.observe(t, Some(90_001));
    }
    assert!(!h.live(14));
    h.observe(15, Some(90_002));
    assert!(h.live(15));
    h.observe(2_000, Some(90_100)); // Both clocks changed while the source was unloaded.
    assert!(!h.live(2_000));
    h.observe(2_001, Some(90_101));
    assert!(h.live(2_001));
    h.observe(2_002, None);
    assert!(!h.live(2_002));
}
