// Every draw of the canvas: one rectangle, its picture through one of these.

struct Draw {
    pos_x: vec4f,    // x = pos_x.x * u + pos_x.y * v + pos_x.z
    pos_y: vec4f,
    uv_rect: vec4f,  // texture uv = uv_rect.xy + uv * uv_rect.zw
    uv_clamp: vec4f, // the texture uv is kept between .xy and .zw
    texel: vec4f,    // .xy one pixel of the texture; .z = 1: the texture has no alpha; .z = 2: its colors are multiplied by its alpha
    p0: vec4f,
    p1: vec4f,
    p2: vec4f,
}

@group(0) @binding(0) var<uniform> d: Draw;
@group(0) @binding(1) var smp: sampler;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var mask: texture_2d<f32>;

struct V {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) quv: vec2f,
}

@vertex
fn vs(@builtin(vertex_index) id: u32) -> V {
    let q = vec2f(f32(id & 1u), f32(id >> 1u));
    var o: V;
    o.pos = vec4f(
        d.pos_x.x * q.x + d.pos_x.y * q.y + d.pos_x.z,
        d.pos_y.x * q.x + d.pos_y.y * q.y + d.pos_y.z,
        0.0,
        1.0,
    );
    o.uv = d.uv_rect.xy + q * d.uv_rect.zw;
    o.quv = q;
    return o;
}

fn take(uv: vec2f) -> vec4f {
    var c = textureSample(tex, smp, clamp(uv, d.uv_clamp.xy, d.uv_clamp.zw));
    if d.texel.z > 1.5 {
        // Blended between pixels as it is, then divided: the right order for a picture
        // whose colors are multiplied by its alpha.
        c = vec4f(c.rgb / max(c.a, 0.0001), c.a);
    } else if d.texel.z > 0.5 {
        c.a = 1.0;
    }
    return c;
}

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

@fragment
fn fs_copy(i: V) -> @location(0) vec4f {
    return take(i.uv);
}

// p0: brightness, contrast, saturation, hue (radians). p1: tint rgb, amount. p2.x: opacity.
@fragment
fn fs_color(i: V) -> @location(0) vec4f {
    var c = take(i.uv);
    var rgb = (c.rgb - 0.5) * d.p0.y + 0.5 + d.p0.x;
    rgb = mix(vec3f(luma(rgb)), rgb, d.p0.z);
    let k = vec3f(0.57735, 0.57735, 0.57735);
    let cs = cos(d.p0.w);
    let sn = sin(d.p0.w);
    rgb = rgb * cs + cross(k, rgb) * sn + k * dot(k, rgb) * (1.0 - cs);
    rgb = mix(rgb, rgb * d.p1.rgb, d.p1.a);
    return vec4f(saturate(rgb), c.a * d.p2.x);
}

// p0.x: amount.
@fragment
fn fs_sharpen(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    let around = take(i.uv + vec2f(d.texel.x, 0.0)).rgb + take(i.uv - vec2f(d.texel.x, 0.0)).rgb
        + take(i.uv + vec2f(0.0, d.texel.y)).rgb + take(i.uv - vec2f(0.0, d.texel.y)).rgb;
    return vec4f(saturate(c.rgb + (c.rgb * 4.0 - around) * d.p0.x), c.a);
}

// p0: shape (0 rectangle, 1 ellipse, 2 image), feather in pixels, radius in pixels, invert.
// p1.xy: the picture's size in pixels. p2: the mask's middle (xy) and size (zw), as shares
// of the picture.
@fragment
fn fs_mask(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    // Where this is in the mask's own square, 0 to 1 each way.
    let own = (i.quv - d.p2.xy) / max(d.p2.zw, vec2f(0.0001)) + 0.5;
    let within = step(0.0, own.x) * step(own.x, 1.0) * step(0.0, own.y) * step(own.y, 1.0);
    let image = textureSampleLevel(mask, smp, own, 0.0).r * within;
    let soft = max(d.p0.y, 1.0);
    let p = (i.quv - d.p2.xy) * d.p1.xy;
    let half = max(d.p2.zw * d.p1.xy * 0.5, vec2f(0.5));
    var m: f32;
    if d.p0.x > 1.5 {
        m = image;
    } else if d.p0.x > 0.5 {
        m = saturate(-(length(p / half) - 1.0) * min(half.x, half.y) / soft);
    } else {
        let r = min(d.p0.z, min(half.x, half.y));
        let q = abs(p) - (half - r);
        m = saturate(-(length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r) / soft);
    }
    if d.p0.w > 0.5 {
        m = 1.0 - m;
    }
    return vec4f(c.rgb, c.a * m);
}

fn chroma(c: vec3f) -> vec2f {
    let y = luma(c);
    return vec2f((c.b - y) / 1.8556, (c.r - y) / 1.5748);
}

// p0: key rgb, similarity. p1: smoothness, spill.
@fragment
fn fs_key(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    let base = distance(chroma(c.rgb), chroma(d.p0.rgb)) - d.p0.a;
    let keep = pow(saturate(base / max(d.p1.x, 0.0001)), 1.5);
    let clean = pow(saturate(base / max(d.p1.y, 0.0001)), 1.5);
    return vec4f(mix(vec3f(luma(c.rgb)), c.rgb, clean), c.a * keep);
}

// Grey squares, for what is see-through in a snapshot.
@fragment
fn fs_checker(i: V) -> @location(0) vec4f {
    let p = floor(i.pos.xy / 8.0);
    let c = select(0.24, 0.16, (p.x + p.y) % 2.0 < 1.0);
    return vec4f(c, c, c, 1.0);
}

// ---------------------------------------------------------------------------------
// More effects. `d.texel.w` is the time in seconds, for the ones that move.

fn hash(p: vec2f) -> f32 {
    let q = fract(vec3f(p.xyx) * 0.1031);
    let r = q + dot(q, q.yzx + 33.33);
    return fract((r.x + r.y) * r.z);
}

// The picture's own uv (0 to 1 over what is drawn) as the texture's.
fn at(quv: vec2f) -> vec2f {
    return d.uv_rect.xy + quv * d.uv_rect.zw;
}

// One step of a Kawase blur: four taps, p0.xy away on each diagonal. Colors are weighed
// by their alpha, so nothing see-through bleeds its color in.
@fragment
fn fs_blur(i: V) -> @location(0) vec4f {
    let o = d.p0.xy;
    let a = take(i.uv + o);
    let b = take(i.uv - o);
    let c = take(i.uv + vec2f(o.x, -o.y));
    let e = take(i.uv + vec2f(-o.x, o.y));
    let alpha = a.a + b.a + c.a + e.a;
    let rgb = a.rgb * a.a + b.rgb * b.a + c.rgb * c.a + e.rgb * e.a;
    return vec4f(rgb / max(alpha, 0.0001), alpha * 0.25);
}

// p0.xy: one block, in texture uv.
@fragment
fn fs_pixelate(i: V) -> @location(0) vec4f {
    let start = d.uv_rect.xy;
    let block = (floor((i.uv - start) / d.p0.xy) + 0.5) * d.p0.xy + start;
    return take(block);
}

// p0.x: amount.
@fragment
fn fs_gray(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    return vec4f(mix(c.rgb, vec3f(luma(c.rgb)), d.p0.x), c.a);
}

// p0: amount, radius, softness.
@fragment
fn fs_vignette(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    let far = length((i.quv - 0.5) * 2.0) * 0.7071;
    let v = smoothstep(d.p0.y, d.p0.y + max(d.p0.z, 0.001), far);
    return vec4f(c.rgb * (1.0 - d.p0.x * v), c.a);
}

// p0: exposure (stops), temperature, tint, gamma. p1: black, white, shadows, highlights.
@fragment
fn fs_levels(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    var rgb = (c.rgb - d.p1.x) / max(d.p1.y - d.p1.x, 0.001);
    rgb = rgb * exp2(d.p0.x);
    rgb = rgb * vec3f(1.0 + 0.3 * d.p0.y, 1.0 - 0.3 * d.p0.z, 1.0 - 0.3 * d.p0.y);
    rgb = saturate(rgb);
    let l = luma(rgb);
    let dark = 1.0 - smoothstep(0.0, 0.5, l);
    let light = smoothstep(0.5, 1.0, l);
    rgb = rgb + d.p1.z * 0.5 * dark * select(rgb, 1.0 - rgb, d.p1.z > 0.0);
    rgb = rgb + d.p1.w * 0.5 * light * select(rgb, 1.0 - rgb, d.p1.w > 0.0);
    rgb = pow(saturate(rgb), vec3f(1.0 / max(d.p0.w, 0.01)));
    return vec4f(rgb, c.a);
}

// p0: curvature, scanlines, vignette, noise. p1.xy: the picture's size in pixels.
@fragment
fn fs_crt(i: V) -> @location(0) vec4f {
    var q = i.quv * 2.0 - 1.0;
    q = q * (1.0 + d.p0.x * 0.18 * q.yx * q.yx);
    let quv = q * 0.5 + 0.5;
    let c = take(at(quv));
    let inside = step(0.0, quv.x) * step(quv.x, 1.0) * step(0.0, quv.y) * step(quv.y, 1.0);
    var rgb = c.rgb;
    let lines = min(d.p1.y, 480.0);
    let scan = 0.5 + 0.5 * cos(quv.y * lines * 6.2831853);
    rgb = rgb * (1.0 - d.p0.y * 0.6 * scan);
    let grain = hash(floor(quv * d.p1.xy) + fract(d.texel.w) * 97.0) - 0.5;
    rgb = rgb + grain * d.p0.w * 0.4;
    rgb = rgb * (1.0 + 0.02 * d.p0.y * sin(d.texel.w * 110.0));
    let far = length(q) * 0.7071;
    rgb = rgb * (1.0 - d.p0.z * smoothstep(0.4, 1.1, far));
    return vec4f(saturate(rgb) * inside, c.a * inside);
}

// p0: sepia, noise, scratches, vignette. p1.xy: the picture's size in pixels.
@fragment
fn fs_film(i: V) -> @location(0) vec4f {
    // Film moves 24 times a second.
    let frame = floor(d.texel.w * 24.0);
    let shake = (hash(vec2f(frame, 3.0)) - 0.5) * 0.004 * d.p0.z;
    let quv = i.quv + vec2f(0.0, shake);
    let c = take(at(quv));
    let grey = luma(c.rgb);
    let sepia = vec3f(grey * 1.2, grey * 1.0, grey * 0.8);
    var rgb = mix(c.rgb, sepia, d.p0.x);
    let grain = hash(floor(quv * d.p1.xy * 0.5) + frame * 13.0) - 0.5;
    rgb = rgb + grain * d.p0.y * 0.5;
    // A few scratches down the picture, somewhere else every frame.
    for (var n = 0.0; n < 3.0; n = n + 1.0) {
        let x = hash(vec2f(frame, n * 7.0 + 1.0));
        let there = step(hash(vec2f(frame * 1.7, n)), d.p0.z * 0.6);
        let scratch = 1.0 - smoothstep(0.0, 1.5 / max(d.p1.x, 1.0), abs(quv.x - x));
        rgb = rgb + scratch * there * 0.35;
    }
    rgb = rgb * (1.0 + (hash(vec2f(frame, 9.0)) - 0.5) * 0.12 * d.p0.y);
    let far = length((i.quv - 0.5) * 2.0) * 0.7071;
    rgb = rgb * (1.0 - d.p0.w * smoothstep(0.35, 1.0, far));
    return vec4f(saturate(rgb), c.a);
}

// p0: how far slices jump (share of the width), slices, color split, speed.
@fragment
fn fs_glitch(i: V) -> @location(0) vec4f {
    let beat = floor(d.texel.w * max(d.p0.w, 0.01) * 12.0);
    let slice = floor(i.quv.y * max(d.p0.y, 1.0));
    let roll = hash(vec2f(slice, beat));
    let jump = step(0.72, roll) * (hash(vec2f(beat, slice * 3.0)) - 0.5) * 2.0 * d.p0.x;
    let quv = vec2f(i.quv.x + jump, i.quv.y);
    let split = d.p0.z * 0.02 * (0.5 + hash(vec2f(beat, 5.0)));
    let r = take(at(quv + vec2f(split, 0.0)));
    let g = take(at(quv));
    let b = take(at(quv - vec2f(split, 0.0)));
    return vec4f(r.r, g.g, b.b, max(g.a, max(r.a, b.a)));
}

// The picture as characters: `mask` is a row of them, thinnest first.
// p0: one cell in texture uv (xy), how many characters, colored or not.
// p1.x: how many pixels wide a character is in the row.
@fragment
fn fs_ascii(i: V) -> @location(0) vec4f {
    let start = d.uv_rect.xy;
    let cell = (i.uv - start) / d.p0.xy;
    let c = take((floor(cell) + 0.5) * d.p0.xy + start);
    let count = max(d.p0.z, 1.0);
    let which = floor(saturate(luma(c.rgb)) * (count - 1.0) + 0.5);
    // Half a pixel inside its own cell of the row: its neighbours are not blended in.
    let edge = 0.5 / max(d.p1.x, 1.0);
    let inside = vec2f(clamp(fract(cell.x), edge, 1.0 - edge), fract(cell.y));
    let ink = textureSampleLevel(mask, smp, vec2f((which + inside.x) / count, inside.y), 0.0).r;
    let color = mix(vec3f(1.0), c.rgb / max(max(c.r, max(c.g, c.b)), 0.001), d.p0.w);
    return vec4f(color * ink, c.a);
}

// Dots, as print is made of. p0: how many pixels a dot takes, angle (radians), grey or not.
// p1.xy: the picture's size in pixels.
@fragment
fn fs_dot(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    let s = sin(d.p0.y);
    let k = cos(d.p0.y);
    let at_px = (i.quv - 0.5) * d.p1.xy;
    let turned = vec2f(k * at_px.x - s * at_px.y, s * at_px.x + k * at_px.y) * (3.14159265 / max(d.p0.x, 1.0));
    let pattern = sin(turned.x) * sin(turned.y) * 4.0;
    let grey = vec3f(luma(c.rgb) * 10.0 - 5.0 + pattern);
    let colored = c.rgb * 10.0 - 5.0 + pattern;
    return vec4f(saturate(mix(colored, grey, d.p0.z)), c.a);
}

// Colors looked up in a table: `mask` holds it as p0.y squares side by side, one for
// each step of blue, red across and green down. p0.x: how much of it.
@fragment
fn fs_lut(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    let n = max(d.p0.y, 2.0);
    let blue = saturate(c.b) * (n - 1.0);
    let low = floor(blue);
    let high = min(low + 1.0, n - 1.0);
    let inside = vec2f((saturate(c.r) * (n - 1.0) + 0.5) / n, (saturate(c.g) * (n - 1.0) + 0.5) / n);
    let a = textureSampleLevel(mask, smp, vec2f((low + inside.x) / n, inside.y), 0.0).rgb;
    let b = textureSampleLevel(mask, smp, vec2f((high + inside.x) / n, inside.y), 0.0).rgb;
    return vec4f(mix(c.rgb, mix(a, b, blue - low), d.p0.x), c.a);
}

// A shadow or a glow under the picture: `tex` is the picture blurred, `mask` the picture.
// p0: its color and opacity. p1.xy: how far it is moved, in texture uv; p1.z: strength.
@fragment
fn fs_shadow(i: V) -> @location(0) vec4f {
    let thrown = saturate(take(i.uv - d.p1.xy).a * d.p1.z) * d.p0.a;
    let own = textureSampleLevel(mask, smp, clamp(i.uv, d.uv_clamp.xy, d.uv_clamp.zw), 0.0);
    let under = thrown * (1.0 - own.a);
    let alpha = own.a + under;
    return vec4f((own.rgb * own.a + d.p0.rgb * under) / max(alpha, 0.0001), alpha);
}

// A line round the picture's shape. p0: its color and opacity. p1.xy: how thick, in
// texture uv.
@fragment
fn fs_outline(i: V) -> @location(0) vec4f {
    let own = take(i.uv);
    var near = 0.0;
    for (var n = 0; n < 16; n = n + 1) {
        let turn = f32(n) * 0.39269908;
        let way = vec2f(cos(turn), sin(turn)) * d.p1.xy;
        near = max(near, take(i.uv + way).a);
        near = max(near, take(i.uv + way * 0.5).a);
    }
    let edge = near * d.p0.a * (1.0 - own.a);
    let alpha = own.a + edge;
    return vec4f((own.rgb * own.a + d.p0.rgb * edge) / max(alpha, 0.0001), alpha);
}

// An effect kept to an area: `tex` is the picture before it, `mask` the picture after.
// p0: shape (0 rectangle, 1 ellipse), soft edge in pixels, corner radius in pixels,
// invert. p1: the area's middle (xy) and size (zw), as shares of the picture.
// p2.xy: the picture's size in pixels.
@fragment
fn fs_area(i: V) -> @location(0) vec4f {
    let before = take(i.uv);
    let after = textureSampleLevel(mask, smp, clamp(i.uv, d.uv_clamp.xy, d.uv_clamp.zw), 0.0);
    let p = (i.quv - d.p1.xy) * d.p2.xy;
    let half = max(d.p1.zw * d.p2.xy * 0.5, vec2f(0.5));
    let soft = max(d.p0.y, 1.0);
    var m: f32;
    if d.p0.x > 0.5 {
        m = saturate(-(length(p / half) - 1.0) * min(half.x, half.y) / soft);
    } else {
        let r = min(d.p0.z, min(half.x, half.y));
        let q = abs(p) - (half - r);
        m = saturate(-(length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r) / soft);
    }
    if d.p0.w > 0.5 {
        m = 1.0 - m;
    }
    return mix(before, after, m);
}

// Nothing at all: what a picture's margin starts as.
@fragment
fn fs_clear(i: V) -> @location(0) vec4f {
    return vec4f(0.0);
}
