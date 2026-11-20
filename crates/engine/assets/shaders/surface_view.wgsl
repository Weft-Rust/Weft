struct ApertureVertex {
    point: vec4<f32>,
    uv: vec2<f32>,
    padding: vec2<f32>,
}

struct Surface {
    vertices: array<ApertureVertex, 10>,
    size: vec2<f32>,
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

@fragment
fn fs_solid(input: Vertex) -> Fragment {
    return Fragment(surface.clear, clamp(input.clip_zw.x / input.clip_zw.y, 0.0, 1.0));
}

@fragment
fn fs_clear(input: Vertex) -> Fragment {
    return Fragment(surface.clear, 0.0);
}

@fragment
fn fs(input: Vertex) -> Fragment {
    var uv = select(input.uv, input.position.xy / surface.size, surface.mapping == 1u);
    if surface.mirror_x != 0u { uv.x = 1.0 - uv.x; }
    // Recover the original projected depth after perspective interpolation.
    // clamping corners instead changes depth and occlusion across a tilted triangle.
    let depth = clamp(input.clip_zw.x / input.clip_zw.y, 0.0, 1.0);
    return Fragment(textureSampleLevel(textures[surface.image], linear_clamp, uv, 0.0), depth);
}
