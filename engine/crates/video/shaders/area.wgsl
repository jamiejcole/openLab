// SPDX-License-Identifier: GPL-3.0-or-later
//
// The passes of the effects that read a pixel's surroundings: blur, sharpen, bloom and shadow.
// The one source of the Metal and Direct3D texts in `generated/`; what each pass is for, and the
// same maths in Rust, is in `src/effects/area.rs`.
//
// Colour is premultiplied throughout. A texture is empty outside: every read is checked.

struct Area {
    op: f32,
    gaussian: f32,
    radius: f32,
    reach: f32,
    step: vec2<f32>,
    shift: vec2<f32>,
    scale: f32,
    amount: f32,
    pad: vec2<f32>,
}

@group(0) @binding(0) var<uniform> area: Area;
// What is blurred, or its blurred copy, and the picture as it was.
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var own: texture_2d<f32>;

const OP_HALVE: i32 = 1;
const OP_LINE: i32 = 2;
const OP_DISC: i32 = 3;
const OP_RAISE: i32 = 4;
const OP_SHARPEN: i32 = 5;
const OP_BLOOM: i32 = 6;
const OP_SHADOW: i32 = 7;

// The most texels read to each side of one, whatever the pass asks for.
const MAX_REACH: i32 = 12;

@vertex
fn area_vertex(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    // The whole target, as a strip of two triangles; the scissor cuts it to the pass's part.
    let right = f32(vid % 2u);
    let low = f32(vid / 2u);
    return vec4<f32>(right * 2.0 - 1.0, 1.0 - low * 2.0, 0.0, 1.0);
}

fn texel(at: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(source));
    if (at.x < 0 || at.y < 0 || at.x >= size.x || at.y >= size.y) {
        return vec4<f32>(0.0);
    }
    return textureLoad(source, at, 0);
}

fn weight(d: f32) -> f32 {
    if (area.gaussian > 0.5) {
        if (d <= 0.0) {
            return 1.0;
        }
        return exp(-(d * d) / (2.0 * area.radius * area.radius));
    }
    return saturate(area.radius + 1.0 - d);
}

fn line(at: vec2<i32>) -> vec4<f32> {
    let n = min(i32(area.reach), MAX_REACH);
    let along = vec2<i32>(area.step);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var i = -n; i <= n; i = i + 1) {
        let w = weight(abs(f32(i)));
        sum = sum + texel(at + along * i) * w;
        total = total + w;
    }
    return sum / total;
}

// The kernel's weight `i` texels along a side of the square, the picture `part` of a texel off:
// between two texels, both.
fn side(i: i32, n: i32, part: f32) -> f32 {
    let one = select(0.0, weight(abs(f32(i))), abs(i) <= n);
    let next = select(0.0, weight(abs(f32(i - 1))), abs(i - 1) <= n);
    return one * (1.0 - part) + next * part;
}

// A narrow kernel over a square at once, the picture moved by `shift`.
fn near(at: vec2<i32>) -> vec4<f32> {
    let n = min(i32(area.reach), MAX_REACH);
    let whole = floor(-area.shift);
    let part = -area.shift - whole;
    let from_here = at + vec2<i32>(whole);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var j = -n; j <= n + 1; j = j + 1) {
        let down = side(j, n, part.y);
        for (var i = -n; i <= n + 1; i = i + 1) {
            let w = side(i, n, part.x) * down;
            if (w > 0.0) {
                sum = sum + texel(from_here + vec2<i32>(i, j)) * w;
                total = total + w;
            }
        }
    }
    return sum / total;
}

fn disc(at: vec2<i32>) -> vec4<f32> {
    let n = min(i32(area.reach), MAX_REACH);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var j = -n; j <= n; j = j + 1) {
        for (var i = -n; i <= n; i = i + 1) {
            let w = weight(length(vec2<f32>(f32(i), f32(j))));
            if (w > 0.0) {
                sum = sum + texel(at + vec2<i32>(i, j)) * w;
                total = total + w;
            }
        }
    }
    return sum / total;
}

// Catmull-Rom's weights of four texels, `f` of the way from the second to the third.
fn cubic(f: f32) -> vec4<f32> {
    let two = f * f;
    let three = two * f;
    return vec4<f32>(
        -0.5 * f + two - 0.5 * three,
        1.0 - 2.5 * two + 1.5 * three,
        0.5 * f + 2.0 * two - 1.5 * three,
        -0.5 * two + 0.5 * three,
    );
}

// A halved copy at a place of the whole picture.
fn raised(pos: vec2<f32>) -> vec4<f32> {
    let at = (pos - area.shift) / area.scale - vec2<f32>(0.5);
    let first = vec2<i32>(floor(at)) - vec2<i32>(1);
    let f = at - floor(at);
    let across = cubic(f.x);
    let down = cubic(f.y);
    var sum = vec4<f32>(0.0);
    for (var j = 0; j < 4; j = j + 1) {
        let row = texel(first + vec2<i32>(0, j)) * across.x
            + texel(first + vec2<i32>(1, j)) * across.y
            + texel(first + vec2<i32>(2, j)) * across.z
            + texel(first + vec2<i32>(3, j)) * across.w;
        sum = sum + row * down[j];
    }
    // It may swing past a hard edge: no colour above its alpha.
    let alpha = saturate(sum.a);
    return clamp(sum, vec4<f32>(0.0), vec4<f32>(alpha));
}

fn luma(c: vec4<f32>) -> f32 {
    return dot(c.rgb / c.a, vec3<f32>(0.2126, 0.7152, 0.0722));
}

@fragment
fn area_fragment(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(floor(pos.xy));
    let op = i32(area.op);
    if (op == OP_HALVE) {
        let corner = at * 2;
        return (texel(corner) + texel(corner + vec2<i32>(1, 0)) + texel(corner + vec2<i32>(0, 1))
            + texel(corner + vec2<i32>(1, 1))) * 0.25;
    }
    if (op == OP_DISC) {
        return disc(at);
    }
    var soft = vec4<f32>(0.0);
    if (area.scale > 1.5 && op != OP_LINE) {
        soft = raised(pos.xy);
    } else if (op == OP_BLOOM || op == OP_SHADOW) {
        soft = near(at);
    } else {
        soft = line(at);
    }
    if (op == OP_LINE || op == OP_RAISE) {
        return soft;
    }
    // Always inside: both textures are of the target's size.
    let c = textureLoad(own, at, 0);
    switch op {
        case OP_SHARPEN: {
            if (c.a <= 0.0 || soft.a <= 0.0) {
                return c;
            }
            let more = area.amount * (luma(c) - luma(soft));
            return vec4<f32>(saturate(c.rgb / c.a + vec3<f32>(more)) * c.a, c.a);
        }
        case OP_BLOOM: {
            let glow = soft * area.amount;
            return c + glow - c * glow;
        }
        case OP_SHADOW: {
            return vec4<f32>(c.rgb, c.a + soft.a * area.amount * (1.0 - c.a));
        }
        default: { return c; }
    }
}
