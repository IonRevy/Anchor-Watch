// What is drawn over a scene while it changes for another: the other scene, a color, or
// a picture, each over the whole canvas and as strong as it is asked for.

struct Over {
    rect: vec4f,  // texture uv = rect.zw + corner * rect.xy
    color: vec4f, // .rgb the color (for a color); .a how strong whatever is drawn is
    mode: vec4f,  // .x > 0.5: the color, not the texture; .y > 0.5: the texture has no alpha
}

@group(0) @binding(0) var<uniform> o: Over;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var tex: texture_2d<f32>;

struct V {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs(@builtin(vertex_index) id: u32) -> V {
    let q = vec2f(f32(id & 1u), f32(id >> 1u));
    var v: V;
    v.pos = vec4f(q.x * 2.0 - 1.0, 1.0 - q.y * 2.0, 0.0, 1.0);
    v.uv = o.rect.zw + q * o.rect.xy;
    return v;
}

@fragment
fn fs(i: V) -> @location(0) vec4f {
    let c = textureSample(tex, smp, i.uv);
    if o.mode.x > 0.5 {
        return o.color;
    }
    var a = c.a;
    if o.mode.y > 0.5 {
        a = 1.0;
    }
    return vec4f(c.rgb, a * o.color.a);
}
