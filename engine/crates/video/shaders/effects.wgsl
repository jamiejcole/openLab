// SPDX-License-Identifier: GPL-3.0-or-later
//
// A picture's draw with video effects and a blend mode. The one source of the Metal and
// Direct3D texts in `generated/`; the same maths is in `src/effects/` (Rust).
//
// The picture is filtered here from single texels, not by a sampler: naga writes samplers for
// Direct3D as a heap that shader model 5.0 does not have.

struct Quad {
    pos: array<vec4<f32>, 4>,
    // Two texture coordinates to a vector: corners 0 and 1, then 2 and 3.
    uv: array<vec4<f32>, 2>,
    opacity: f32,
    smoothed: f32,
    colour: f32,
    pad: f32,
    // The part of the texture the picture covers, and the last coordinate that may be read.
    covers: vec2<f32>,
    edge: vec2<f32>,
}

struct Op {
    head: vec4<f32>,
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
}

struct Effects {
    count: f32,
    mode: f32,
    // Where the copy of what is below begins on the target, in pixels.
    origin: vec2<f32>,
    // Where the picture is in its texture: x, y, width and height, in fractions of it.
    place: vec4<f32>,
    ops: array<Op, 8>,
}

@group(0) @binding(0) var<uniform> quad: Quad;
@group(0) @binding(1) var<uniform> effects: Effects;
@group(0) @binding(2) var picture: texture_2d<f32>;
@group(0) @binding(3) var below: texture_2d<f32>;

const MAX_OPS: u32 = 8u;
// Channels closer than this are grey, with no hue: far under one 8-bit step, far over the
// rounding that would otherwise give a grey any hue at all.
const GREY: f32 = 0.0001;

const OP_AFFINE: i32 = 1;
const OP_POWER: i32 = 2;
const OP_KEY: i32 = 3;
const OP_SHUTTER: i32 = 4;

const MODE_NORMAL: i32 = 0;
const MODE_DARKEN: i32 = 1;
const MODE_MULTIPLY: i32 = 2;
const MODE_COLOR_BURN: i32 = 3;
const MODE_LINEAR_BURN: i32 = 4;
const MODE_LIGHTEN: i32 = 5;
const MODE_SCREEN: i32 = 6;
const MODE_COLOR_DODGE: i32 = 7;
const MODE_ADD: i32 = 8;
const MODE_OVERLAY: i32 = 9;
const MODE_SOFT_LIGHT: i32 = 10;
const MODE_HARD_LIGHT: i32 = 11;
const MODE_VIVID_LIGHT: i32 = 12;
const MODE_LINEAR_LIGHT: i32 = 13;
const MODE_PIN_LIGHT: i32 = 14;
const MODE_HARD_MIX: i32 = 15;
const MODE_DIFFERENCE: i32 = 16;
const MODE_EXCLUSION: i32 = 17;
const MODE_SUBTRACT: i32 = 18;
const MODE_DIVIDE: i32 = 19;
const MODE_HUE: i32 = 20;
const MODE_SATURATION: i32 = 21;
const MODE_COLOR: i32 = 22;
const MODE_LUMINOSITY: i32 = 23;

struct Varying {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn effects_vertex(@builtin(vertex_index) vid: u32) -> Varying {
    var out: Varying;
    out.pos = quad.pos[vid];
    let pair = quad.uv[vid / 2u];
    out.uv = select(pair.zw, pair.xy, vid % 2u == 0u) * quad.covers;
    return out;
}

fn texel(at: vec2<i32>, size: vec2<i32>) -> vec4<f32> {
    return textureLoad(picture, clamp(at, vec2<i32>(0), size - vec2<i32>(1)), 0);
}

fn sample_picture(uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(picture));
    let at = min(uv, quad.edge) * vec2<f32>(size);
    if (quad.smoothed <= 0.5) {
        return texel(vec2<i32>(floor(at)), size);
    }
    let from_centre = at - vec2<f32>(0.5);
    let first = vec2<i32>(floor(from_centre));
    let f = from_centre - floor(from_centre);
    let top = mix(texel(first, size), texel(first + vec2<i32>(1, 0), size), f.x);
    let bottom = mix(texel(first + vec2<i32>(0, 1), size), texel(first + vec2<i32>(1, 1), size), f.x);
    return mix(top, bottom, f.y);
}

// The texel as premultiplied RGBA, by the texture's way of holding colour (as the plain draw).
fn premultiplied(texel_colour: vec4<f32>) -> vec4<f32> {
    var c = texel_colour;
    if (quad.colour > 2.5) {
        c.a = 1.0;
    } else if (quad.colour > 1.5) {
        let scale = c.b * (255.0 / 8.0) + 1.0;
        let co = (c.r - 128.0 / 255.0) / scale;
        let cg = (c.g - 128.0 / 255.0) / scale;
        let y = c.a;
        c = vec4<f32>(saturate(vec3<f32>(y + co - cg, y + cg, y - co - cg)), 1.0);
    } else if (quad.colour > 0.5) {
        c = vec4<f32>(c.rgb * c.a, c.a);
    }
    return c;
}

// How much of the picture shows `inside` a soft edge `softness` wide.
fn soft(inside: f32, softness: f32) -> f32 {
    if (softness > 0.0) {
        return saturate(inside / softness);
    }
    return select(0.0, 1.0, inside >= 0.0);
}

fn shutter(uv: vec2<f32>, shape: f32, softness: f32, inset: vec4<f32>) -> f32 {
    // inset: left, right, top, bottom.
    let low = vec2<f32>(inset.x, inset.z);
    let high = vec2<f32>(1.0 - inset.y, 1.0 - inset.w);
    if (high.x <= low.x || high.y <= low.y) {
        return 0.0;
    }
    if (shape < 0.5) {
        return soft(uv.x - low.x, softness) * soft(high.x - uv.x, softness)
            * soft(uv.y - low.y, softness) * soft(high.y - uv.y, softness);
    }
    let half_size = (high - low) * 0.5;
    let from_centre = (uv - (low + high) * 0.5) / half_size;
    return soft((1.0 - length(from_centre)) * min(half_size.x, half_size.y), softness);
}

// One operation on straight colour.
fn apply_op(c: vec4<f32>, op: Op, uv: vec2<f32>) -> vec4<f32> {
    var rgb = c.rgb;
    var a = c.a;
    switch i32(op.head.x) {
        case OP_AFFINE: {
            let v = rgb * vec3<f32>(op.a.w, op.b.w, op.c.w) + op.head.yzw;
            rgb = saturate(vec3<f32>(dot(op.a.xyz, v), dot(op.b.xyz, v), dot(op.c.xyz, v)));
        }
        case OP_POWER: {
            // The floor only keeps `pow` off zero: a higher one would lift what an earlier
            // operation made very dark.
            let raised = pow(max(rgb, vec3<f32>(1.0e-37)), vec3<f32>(op.head.y));
            rgb = select(saturate(raised), vec3<f32>(0.0), rgb <= vec3<f32>(0.0));
        }
        case OP_KEY: {
            let blue = op.head.y > 0.5;
            let screen = select(rgb.g, rgb.b, blue);
            let others = max(rgb.r, select(rgb.b, rgb.g, blue));
            a = a * soft(op.head.z + op.head.w - (screen - others), op.head.w);
            let spill = max(screen - others, 0.0) * op.a.x;
            if (blue) {
                rgb.b = rgb.b - spill;
            } else {
                rgb.g = rgb.g - spill;
            }
        }
        case OP_SHUTTER: {
            a = a * shutter(uv, op.head.y, op.head.z, op.a);
        }
        default: {}
    }
    return vec4<f32>(rgb, a);
}

// The effects on premultiplied colour. With none, the colour is not touched.
fn apply_effects(c: vec4<f32>, uv: vec2<f32>) -> vec4<f32> {
    let count = min(u32(effects.count), MAX_OPS);
    if (count == 0u) {
        return c;
    }
    var straight = vec4<f32>(0.0);
    if (c.a > 0.0) {
        straight = vec4<f32>(saturate(c.rgb / c.a), saturate(c.a));
    }
    for (var i = 0u; i < count; i = i + 1u) {
        straight = apply_op(straight, effects.ops[i], uv);
    }
    return vec4<f32>(straight.rgb * straight.a, straight.a);
}

fn color_dodge(b: f32, s: f32) -> f32 {
    if (b <= 0.0) {
        return 0.0;
    }
    if (s >= 1.0) {
        return 1.0;
    }
    return min(1.0, b / (1.0 - s));
}

fn color_burn(b: f32, s: f32) -> f32 {
    if (b >= 1.0) {
        return 1.0;
    }
    if (s <= 0.0) {
        return 0.0;
    }
    return 1.0 - min(1.0, (1.0 - b) / s);
}

fn hard_light(b: f32, s: f32) -> f32 {
    if (s <= 0.5) {
        return b * (2.0 * s);
    }
    let t = 2.0 * s - 1.0;
    return b + t - b * t;
}

fn soft_light(b: f32, s: f32) -> f32 {
    if (s <= 0.5) {
        return b - (1.0 - 2.0 * s) * b * (1.0 - b);
    }
    var d = 0.0;
    if (b <= 0.25) {
        d = ((16.0 * b - 12.0) * b + 4.0) * b;
    } else {
        d = sqrt(b);
    }
    return b + (2.0 * s - 1.0) * (d - b);
}

// One channel of a mode that works channel by channel.
fn blend_channel(mode: i32, b: f32, s: f32) -> f32 {
    switch mode {
        case MODE_DARKEN: { return min(b, s); }
        case MODE_MULTIPLY: { return b * s; }
        case MODE_COLOR_BURN: { return color_burn(b, s); }
        case MODE_LINEAR_BURN: { return max(0.0, b + s - 1.0); }
        case MODE_LIGHTEN: { return max(b, s); }
        case MODE_SCREEN: { return b + s - b * s; }
        case MODE_COLOR_DODGE: { return color_dodge(b, s); }
        case MODE_ADD: { return min(1.0, b + s); }
        case MODE_OVERLAY: { return hard_light(s, b); }
        case MODE_SOFT_LIGHT: { return soft_light(b, s); }
        case MODE_HARD_LIGHT: { return hard_light(b, s); }
        case MODE_VIVID_LIGHT: {
            if (s <= 0.5) {
                return color_burn(b, 2.0 * s);
            }
            return color_dodge(b, 2.0 * s - 1.0);
        }
        case MODE_LINEAR_LIGHT: { return saturate(b + 2.0 * s - 1.0); }
        case MODE_PIN_LIGHT: {
            if (s <= 0.5) {
                return min(b, 2.0 * s);
            }
            return max(b, 2.0 * s - 1.0);
        }
        case MODE_HARD_MIX: { return select(0.0, 1.0, b + s >= 1.0); }
        case MODE_DIFFERENCE: { return abs(b - s); }
        case MODE_EXCLUSION: { return b + s - 2.0 * b * s; }
        case MODE_SUBTRACT: { return max(0.0, b - s); }
        case MODE_DIVIDE: {
            if (s <= 0.0) {
                return select(1.0, 0.0, b <= 0.0);
            }
            return min(1.0, b / s);
        }
        default: { return s; }
    }
}

fn lum(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.3, 0.59, 0.11));
}

fn set_lum(c: vec3<f32>, l: f32) -> vec3<f32> {
    var out = c + vec3<f32>(l - lum(c));
    let now = lum(out);
    let low = min(out.r, min(out.g, out.b));
    let high = max(out.r, max(out.g, out.b));
    if (low < 0.0 && now - low > 0.0) {
        out = vec3<f32>(now) + (out - vec3<f32>(now)) * (now / (now - low));
    }
    if (high > 1.0 && high - now > 0.0) {
        out = vec3<f32>(now) + (out - vec3<f32>(now)) * ((1.0 - now) / (high - now));
    }
    return saturate(out);
}

// W3C's SetSat, written for all three channels at once: the least becomes 0, the most `s`.
fn set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    let low = min(c.r, min(c.g, c.b));
    let high = max(c.r, max(c.g, c.b));
    if (high - low > GREY) {
        return (c - vec3<f32>(low)) * (s / (high - low));
    }
    return vec3<f32>(0.0);
}

fn sat(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
}

// What `mode` makes of a source colour `s` over an opaque backdrop `b`.
fn blend(mode: i32, b: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    switch mode {
        case MODE_HUE: { return set_lum(set_sat(s, sat(b)), lum(b)); }
        case MODE_SATURATION: { return set_lum(set_sat(b, sat(s)), lum(b)); }
        case MODE_COLOR: { return set_lum(s, lum(b)); }
        case MODE_LUMINOSITY: { return set_lum(b, lum(s)); }
        default: {
            return vec3<f32>(
                blend_channel(mode, b.r, s.r),
                blend_channel(mode, b.g, s.g),
                blend_channel(mode, b.b, s.b),
            );
        }
    }
}

// What goes to the premultiplied "over" of the target. For a mode other than Normal the colour
// is already blended with the backdrop, so "over" gives below + (B - below) x alpha x opacity.
@fragment
fn effects_fragment(in: Varying) -> @location(0) vec4<f32> {
    let of_texture = in.uv / max(quad.covers, vec2<f32>(0.000001));
    let uv = (of_texture - effects.place.xy) / max(effects.place.zw, vec2<f32>(0.000001));
    let c = apply_effects(premultiplied(sample_picture(in.uv)), uv);
    let mode = i32(effects.mode);
    if (mode == MODE_NORMAL) {
        return c * quad.opacity;
    }
    var s = vec3<f32>(0.0);
    if (c.a > 0.0) {
        s = saturate(c.rgb / c.a);
    }
    let size = vec2<i32>(textureDimensions(below));
    let at = vec2<i32>(floor(in.pos.xy - effects.origin));
    let b = saturate(textureLoad(below, clamp(at, vec2<i32>(0), size - vec2<i32>(1)), 0).rgb);
    let a = c.a * quad.opacity;
    return vec4<f32>(blend(mode, b, s) * a, a);
}
