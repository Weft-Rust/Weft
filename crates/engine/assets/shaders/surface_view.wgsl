struct ApertureVertex {
    point: vec4<f32>,
    uv: vec2<f32>,
    padding: vec2<f32>,
}

struct Surface {
    vertices: array<ApertureVertex, 10>,
    // Where the image of a view shown by the place on the screen lies among the pixels of the
    // picture this is drawn into: its corner and its size. It holds the part of the screen its
    // opening shows, not all of it.
    origin: vec2<f32>,
    size: vec2<f32>,
    // How far fog has closed over the view, 0 to 1, and the seconds its mist drifts by.
    veil: f32,
    time: f32,
    // How the veil looks: how fine its mist is and how fast it drifts; its colors where the
    // mist is thin and where it is thick; the color of the line along its edge, and in `a` the
    // line's width; over how much of the mist its edge thins out.
    drift: vec2<f32>,
    low: vec4<f32>,
    high: vec4<f32>,
    edge: vec4<f32>,
    soft: f32,
    spare: f32,
    image: u32,
    mapping: u32,
    mirror_x: u32,
    clear: vec4<f32>,
}

@group(1) @binding(0) var<storage, read> surface: Surface;

struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) clip_zw: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) vertex: u32) -> Vertex {
    let index = select(vertex / 3u + vertex % 3u, 0u, vertex % 3u == 0u);
    let corner = surface.vertices[index];
    let point = corner.point;
    return Vertex(vec4(point.xy, 0.5 * point.w, point.w), corner.uv, point.zw);
}

struct Fragment {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

fn mist_cell(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453);
}

fn mist_layer(p: vec2<f32>) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let low = mix(mist_cell(cell), mist_cell(cell + vec2(1.0, 0.0)), s.x);
    let high = mix(mist_cell(cell + vec2(0.0, 1.0)), mist_cell(cell + vec2(1.0, 1.0)), s.x);
    return mix(low, high, s.y);
}

// Slow drifting mist over the surface, 0 to 1.
fn mist(uv: vec2<f32>) -> f32 {
    let drift = surface.time * surface.drift.y * vec2(0.07, -0.04);
    let at = uv * surface.drift.x;
    return 0.65 * mist_layer(at * 3.0 + drift) + 0.35 * mist_layer(at * 7.0 - drift * 1.7);
}

// The veil here: its color, and in `a` how much of it shows. It closes in wisps, the thin
// places of the mist last, and clears the other way. Where it says so a line runs along the
// edge of what is closed, only while it closes or clears.
fn veil(uv: vec2<f32>) -> vec4<f32> {
    let thick = mist(uv);
    let body = mix(surface.low.rgb, surface.high.rgb, thick);
    if surface.veil <= 0.0 {
        return vec4(body, 0.0);
    }
    let soft = max(surface.soft, 0.0001);
    let line = surface.edge.a;
    // Past both ends by the edge and its line, so that closed is all of it and open none.
    let margin = 0.5 * soft + line;
    let inside = mix(-margin, 1.0 + margin, surface.veil) - thick;
    let cover = clamp(inside / soft + 0.5, 0.0, 1.0);
    let lit = clamp(1.0 - abs(inside) / max(line, 0.0001), 0.0, 1.0) * f32(line > 0.0);
    return vec4(mix(body, surface.edge.rgb, lit), max(cover, lit));
}

@fragment
fn fs_solid(input: Vertex) -> Fragment {
    return Fragment(surface.clear, clamp(input.clip_zw.x / input.clip_zw.y, 0.0, 1.0));
}

// A view the frame has no room for: its veil, closed.
@fragment
fn fs_mist(input: Vertex) -> Fragment {
    let body = mix(surface.low.rgb, surface.high.rgb, mist(input.uv));
    return Fragment(vec4(body, surface.clear.a), clamp(input.clip_zw.x / input.clip_zw.y, 0.0, 1.0));
}

@fragment
fn fs_clear(input: Vertex) -> Fragment {
    return Fragment(surface.clear, 0.0);
}

// The veil closing over a view drawn into the frame itself, or clearing from it.
@fragment
fn fs_veil(input: Vertex) -> @location(0) vec4<f32> {
    return veil(input.uv);
}

@fragment
fn fs(input: Vertex) -> Fragment {
    var uv = select(input.uv, (input.position.xy - surface.origin) / surface.size, surface.mapping == 1u);
    if surface.mirror_x != 0u { uv.x = 1.0 - uv.x; }
    // Recover the original projected depth after perspective interpolation.
    // clamping corners instead changes depth and occlusion across a tilted triangle.
    let depth = clamp(input.clip_zw.x / input.clip_zw.y, 0.0, 1.0);
    let seen = textureSampleLevel(textures[surface.image], linear_clamp, uv, 0.0);
    let over = veil(input.uv);
    return Fragment(mix(seen, vec4(over.rgb, seen.a), over.a), depth);
}