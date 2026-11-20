// Every instance of an actor classifies the same material point in its own view space.
// A point on a shared edge belongs to the first matching aperture in stable holder order.
fn section_visible(world: vec3<f32>, range: vec4<u32>, distance: f32) -> bool {
    if range.y == 0u { return distance >= 0.0; }
    let p = vec4(world, 1.0);
    for (var i = 0u; i < range.y; i++) {
        let at = range.x + 3u * i;
        if dot(section_rows[at], p) < 0.0 &&
           abs(dot(section_rows[at + 1u], p)) <= 1.0 &&
           abs(dot(section_rows[at + 2u], p)) <= 1.0 {
            return i >= range.z && i < range.w;
        }
    }
    return range.w == 0u;
}
