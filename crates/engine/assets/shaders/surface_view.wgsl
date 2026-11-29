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
    // line's width; the color of its motes, and in `a` their side in blocks.
    drift: vec2<f32>,
    low: vec4<f32>,
    high: vec4<f32>,
    edge: vec4<f32>,
    dust: vec4<f32>,
    // Where the surface is seen from, in blocks from its middle along its right, its up and
    // its front, and half its width and height.
    eye: vec4<f32>,
    half: vec2<f32>,
    // Over how much of the mist the edge of the veil thins out, and how much the mist billows.
    soft: f32,
    churn: f32,
    // Ripples on the surface: how far they bend the sight of what lies behind, the length of
    // the longest in blocks and its speed in blocks a second. In `w`, how far behind the
    // surface the mist lies, in blocks.
    waves: vec4<f32>,
    // How many of the motes' places hold one, and how far behind the surface their farthest
    // layer lies, in blocks.
    motes: vec2<f32>,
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

// A number of a cell, the same whoever asks: whole numbers alone go into it. One made of the
// sine of a large number is not the same twice where the compiler is free to round the sum
// under it differently, and the cells of the mist then meet at seams.
fn cell_hash(cell: vec2<i32>, salt: u32) -> u32 {
    var h = bitcast<u32>(cell.x) * 0x9E3779B1u + bitcast<u32>(cell.y) * 0x85EBCA77u + salt * 0xC2B2AE3Du;
    h = (h ^ (h >> 16u)) * 0x7FEB352Du;
    h = (h ^ (h >> 15u)) * 0x846CA68Bu;
    return h ^ (h >> 16u);
}

// The bits of `h` from `shift` up as a number from 0 to 1.
fn unit(h: u32, shift: u32) -> f32 {
    return f32((h >> shift) & 0xFFu) / 255.0;
}

fn mist_cell(cell: vec2<i32>) -> f32 {
    return f32(cell_hash(cell, 0u) >> 8u) / 16777215.0;
}

fn mist_layer(p: vec2<f32>) -> f32 {
    let cell = vec2<i32>(floor(p));
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let low = mix(mist_cell(cell), mist_cell(cell + vec2(1, 0)), s.x);
    let high = mix(mist_cell(cell + vec2(0, 1)), mist_cell(cell + vec2(1, 1)), s.x);
    return mix(low, high, s.y);
}

// Octaves of the mist, each half as strong and twice as fine as the one before, turned
// against it so that the cells of none line up, and sliding its own way by `t`.
fn clouds(start: vec2<f32>, octaves: u32, t: f32) -> f32 {
    var p = start;
    var strength = 0.5;
    var sum = 0.0;
    var whole = 0.0;
    for (var octave = 0u; octave < octaves; octave++) {
        let turn = f32(octave) * 1.7 + 0.3;
        sum += strength * mist_layer(p + t * vec2(cos(turn), sin(turn)));
        whole += strength;
        p = vec2(0.8 * p.x - 0.6 * p.y, 0.6 * p.x + 0.8 * p.y) * 2.03 + 19.19;
        strength *= 0.5;
    }
    return sum / whole;
}

// Slow drifting mist over the surface, 0 to 1. Calm unless the veil says it billows: then it
// is folded by itself as it drifts, and its thin and thick places are drawn well apart.
fn mist(uv: vec2<f32>) -> f32 {
    let drift = surface.time * surface.drift.y * vec2(0.07, -0.04);
    let at = uv * surface.drift.x;
    if surface.churn <= 0.0 {
        return 0.65 * mist_layer(at * 3.0 + drift) + 0.35 * mist_layer(at * 7.0 - drift * 1.7);
    }
    let t = surface.time * surface.drift.y * 0.05;
    let p = at * 3.0 + drift;
    let fold = vec2(clouds(p + vec2(1.7, 9.2), 3u, t), clouds(p + vec2(8.3, 2.8), 3u, t)) - 0.5;
    let rolled = clouds(p + fold * (2.0 * surface.churn), 4u, t * 0.7);
    let apart = clamp((rolled - 0.5) * (1.0 + 1.4 * surface.churn) + 0.5, 0.0, 1.0);
    return apart * apart * (3.0 - 2.0 * apart);
}

// The ripples at a place on the surface, in blocks from its middle: which way they slope
// there, at most 1 at their steepest, and in `z` their height, -1 to 1. A few waves of
// lengths that never fall in step, the longer the faster, all running much the same way, as
// on water under a wind.
fn ripples(at: vec2<f32>) -> vec3<f32> {
    let longest = 6.2831853 / max(surface.waves.y, 0.001);
    var slope = vec2(0.0);
    var height = 0.0;
    var whole = 0.0;
    for (var wave = 0u; wave < 4u; wave++) {
        let n = f32(wave);
        let turn = 0.5 + (n - 1.5) * 0.22;
        let toward = vec2(cos(turn), sin(turn));
        let shorter = 1.0 + 0.37 * n;
        let strength = 1.0 / (shorter * shorter);
        let phase = longest * shorter * (dot(toward, at) - surface.time * surface.waves.z / sqrt(shorter)) + n * 2.1;
        height += strength * sin(phase);
        slope += strength * cos(phase) * toward;
        whole += strength * strength;
    }
    // By what they come to together most of the time, not by all of them in step at once.
    let together = vec3(slope, height) / (1.4 * sqrt(whole));
    return together / max(1.0, length(together.xy));
}

// The layers the motes of a veil lie in: close together near the surface and far apart
// behind, the farthest at the depth the veil says.
const DUST_LAYERS: u32 = 5u;

// The veil here: its color, and how thick its mist is, by which it closes and clears.
struct Look {
    color: vec3<f32>,
    thick: f32,
}

// What a `shift` in blocks along the surface is in `uv`.
fn uv_shift(shift: vec2<f32>) -> vec2<f32> {
    return shift * vec2(0.5, -0.5) / max(surface.half, vec2(0.001));
}

// The veil as it is seen from the eye. What lies behind the plane of the surface (the mist,
// where the veil gives it a depth, and the motes) is drawn where the ray from the eye through
// this place meets it, so layers at different depths shift against each other as the eye
// moves. Ripples on the plane bend that ray by their slope and glint on their crests. `wide`:
// how far `uv` goes across a pixel, for the side of a mote to be drawn a pixel soft and a mote
// smaller than a pixel to fade.
fn veil_look(uv: vec2<f32>, wide: vec2<f32>) -> Look {
    // The place on the plane in blocks from its middle, and how far the ray goes aside for
    // each block it goes in.
    let at = (uv * 2.0 - 1.0) * vec2(1.0, -1.0) * surface.half;
    let above = max(abs(surface.eye.z), 0.05);
    let ray = (at - surface.eye.xy) / above;
    var bend = vec2(0.0);
    var glint = 0.0;
    var shade = 1.0;
    if surface.waves.x > 0.0 {
        let ripple = ripples(at);
        bend = ripple.xy * surface.waves.x;
        // The faces turned to a light from the side glint: thin streaks along the crests.
        // and the faces turned from it are a little darker, by which the waves have a shape.
        let strength = clamp(surface.waves.x * 30.0, 0.0, 1.0);
        let turned = dot(ripple.xy, vec2(0.6, 0.8));
        let bright = smoothstep(0.3, 0.8, turned);
        glint = bright * bright * 0.25 * strength;
        shade = 1.0 + 0.3 * turned * strength;
    }
    // Deep things are not bent out of all shape: the bend counts for two blocks at most.
    let deep = surface.waves.w;
    let thick = mist(uv + uv_shift(ray * deep + bend * min(deep + 0.5, 2.0)));
    var color = mix(surface.low.rgb, surface.high.rgb, thick);
    // How much the mist hides of what is behind it.
    var hides = 0.0;
    if deep > 0.0 {
        let far = mist(uv + uv_shift(ray * (deep * 3.0) + bend * 2.0) + vec2(37.3, 11.9));
        let back = mix(surface.low.rgb * 0.4, mix(surface.low.rgb, surface.high.rgb, 0.35), far);
        hides = 0.9 * smoothstep(0.35, 0.9, thick);
        color = mix(back, mix(mix(surface.low.rgb, surface.high.rgb, 0.55), surface.high.rgb, thick), hides);
    }
    let side = surface.dust.a;
    let share = surface.motes.x;
    if side > 0.0 && share > 0.0 {
        // A cell holds one mote at most and is three of the largest across.
        let cell_side = side * 3.0;
        for (var behind = 0u; behind < DUST_LAYERS; behind++) {
            // From the farthest layer to the nearest.
            let layer = DUST_LAYERS - 1u - behind;
            let n = f32(layer);
            let nearness = (n + 1.0) / f32(DUST_LAYERS);
            let depth = surface.motes.y * nearness * nearness;
            let turn = n * 2.4 + 0.7;
            let wander = surface.time * surface.drift.y * 0.02 * vec2(cos(turn), sin(turn));
            let p = (at + ray * depth + bend * min(depth + 0.5, 2.0)) / cell_side + wander + n * 17.31;
            let cell = floor(p);
            let h = cell_hash(vec2<i32>(cell), layer + 1u);
            let reach = (0.5 + 0.5 * unit(h, 24u)) / 6.0;
            let center = 1.0 / 6.0 + vec2(unit(h, 8u), unit(h, 16u)) * (2.0 / 3.0);
            let off = abs(p - cell - center);
            // A pixel in cells: the layer is seen through the plane, farther by its depth.
            let pixel = max(wide * 2.0 * surface.half * (1.0 + depth / above) / cell_side, vec2(0.00001));
            let inside = min((reach - off.x) / pixel.x, (reach - off.y) / pixel.y);
            let small = clamp(2.0 * reach / max(pixel.x, pixel.y) - 0.5, 0.0, 1.0);
            // The far ones are fainter, and the mist before them hides them.
            let faint = mix(1.0, 0.3, n / f32(DUST_LAYERS - 1u)) * (1.0 - hides * f32(depth > deep));
            let mote = clamp(inside + 0.5, 0.0, 1.0) * small * faint * step(unit(h, 0u), share);
            color = mix(color, surface.dust.rgb, mote);
        }
    }
    return Look(color * shade + surface.edge.rgb * glint, thick);
}

// The veil here: its color, and in `a` how much of it shows. It closes in wisps, the thin
// places of the mist last, and clears the other way. Where it says so a line runs along the
// edge of what is closed, only while it closes or clears.
fn veil(uv: vec2<f32>) -> vec4<f32> {
    let wide = fwidth(uv);
    if surface.veil <= 0.0 {
        return vec4(0.0);
    }
    let look = veil_look(uv, wide);
    let soft = max(surface.soft, 0.0001);
    let line = surface.edge.a;
    // Past both ends by the edge and its line, so that closed is all of it and open none.
    let margin = 0.5 * soft + line;
    let inside = mix(-margin, 1.0 + margin, surface.veil) - look.thick;
    let cover = clamp(inside / soft + 0.5, 0.0, 1.0);
    let lit = (1.0 - smoothstep(0.0, max(line, 0.0001), abs(inside))) * f32(line > 0.0);
    return vec4(mix(look.color, surface.edge.rgb, lit), max(cover, lit));
}

@fragment
fn fs_solid(input: Vertex) -> Fragment {
    return Fragment(surface.clear, clamp(input.clip_zw.x / input.clip_zw.y, 0.0, 1.0));
}

// A view the frame has no room for: its veil, closed.
@fragment
fn fs_mist(input: Vertex) -> Fragment {
    let look = veil_look(input.uv, fwidth(input.uv));
    return Fragment(vec4(look.color, surface.clear.a), clamp(input.clip_zw.x / input.clip_zw.y, 0.0, 1.0));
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