// Blurred backdrop behind a magnified block (backdrop.rs).
//
// `blur`: one direction of a separable Gaussian blur from `src` into a (smaller) target.
// `present`: composes the blurred image, darkened, with its opacity (into a window-size
// texture); `show` copies that into the egui render pass.

struct Params {
    // xy: step between two taps in source uv; z: sigma in taps; w: number of taps per side.
    a: vec4<f32>,
    // xy: 1 / size of the render target in pixels; z: brightness factor, w: opacity of the
    // image (present only).
    b: vec4<f32>,
    // Present only (translucent window): the magnified block in window pixels (min xy,
    // max xy) ...
    c: vec4<f32>,
    // ... x: bottom of its header, y: corner radius, z: opacity of the image under its body,
    // w: under its header.
    d: vec4<f32>,
};

// Signed distance to a rounded rectangle (negative inside).
fn rounded_box(q: vec2<f32>, lo: vec2<f32>, hi: vec2<f32>, r: f32) -> f32 {
    let half = (hi - lo) * 0.5;
    let rr = max(min(r, min(half.x, half.y)), 0.0);
    let v = abs(q - (lo + hi) * 0.5) - half + vec2<f32>(rr);
    return length(max(v, vec2<f32>(0.0))) + min(max(v.x, v.y), 0.0) - rr;
}

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> p: Params;

// One triangle that covers the whole viewport.
@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

@fragment
fn fs_blur(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * p.b.xy;
    let step = p.a.xy;
    let sigma = max(p.a.z, 0.0001);
    let n = i32(p.a.w);
    var sum = textureSampleLevel(src, samp, uv, 0.0);
    var weight = 1.0;
    for (var i = 1; i <= n; i = i + 1) {
        let f = f32(i);
        let w = exp(-(f * f) / (2.0 * sigma * sigma));
        sum = sum + w * textureSampleLevel(src, samp, uv + step * f, 0.0);
        sum = sum + w * textureSampleLevel(src, samp, uv - step * f, 0.0);
        weight = weight + 2.0 * w;
    }
    return vec4<f32>((sum / weight).rgb, 1.0);
}

@fragment
fn fs_present(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * p.b.xy;
    let c = textureSampleLevel(src, samp, uv, 0.0);
    let inside = clamp(0.5 - rounded_box(pos.xy, p.c.xy, p.c.zw, p.d.y), 0.0, 1.0);
    let under = select(p.d.z, p.d.w, pos.y < p.d.x);
    let a = mix(p.b.w, under, inside);
    // Premultiplied: the image is opaque, so colour and alpha scale alike.
    return vec4<f32>(c.rgb * p.b.z * a, a);
}

// `show`: the composed image (`present` into a window-size texture of the target
// format) unchanged into the egui render pass, one texel per pixel. Unfiltered loads keep it
// bit-identical to drawing `present` there directly and are cheap on a software adapter.
@fragment
fn fs_show(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(src, vec2<i32>(pos.xy), 0);
}
