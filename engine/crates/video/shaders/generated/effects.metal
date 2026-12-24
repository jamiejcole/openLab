// SPDX-License-Identifier: GPL-3.0-or-later
// Generated from shaders/effects.wgsl by naga; do not edit.

// language: metal2.0
#include <metal_stdlib>
#include <simd/simd.h>

using metal::uint;

struct type_2 {
    metal::float4 inner[4];
};
struct type_3 {
    metal::float4 inner[2];
};
struct Quad {
    type_2 pos;
    type_3 uv;
    float opacity;
    float smoothed;
    float colour;
    float pad;
    metal::float2 covers;
    metal::float2 edge;
};
struct Op {
    metal::float4 head;
    metal::float4 a;
    metal::float4 b;
    metal::float4 c;
};
struct type_5 {
    Op inner[8];
};
struct Effects {
    float count;
    float mode;
    metal::float2 origin;
    metal::float4 place;
    type_5 ops;
};
struct Varying {
    metal::float4 pos;
    metal::float2 uv;
    char _pad2[8];
};
constant uint MAX_OPS = 8u;
constant float GREY = 0.0001;
constant int OP_AFFINE = 1;
constant int OP_POWER = 2;
constant int OP_KEY = 3;
constant int OP_SHUTTER = 4;
constant int MODE_NORMAL = 0;
constant int MODE_DARKEN = 1;
constant int MODE_MULTIPLY = 2;
constant int MODE_COLOR_BURN = 3;
constant int MODE_LINEAR_BURN = 4;
constant int MODE_LIGHTEN = 5;
constant int MODE_SCREEN = 6;
constant int MODE_COLOR_DODGE = 7;
constant int MODE_ADD = 8;
constant int MODE_OVERLAY = 9;
constant int MODE_SOFT_LIGHT = 10;
constant int MODE_HARD_LIGHT = 11;
constant int MODE_VIVID_LIGHT = 12;
constant int MODE_LINEAR_LIGHT = 13;
constant int MODE_PIN_LIGHT = 14;
constant int MODE_HARD_MIX = 15;
constant int MODE_DIFFERENCE = 16;
constant int MODE_EXCLUSION = 17;
constant int MODE_SUBTRACT = 18;
constant int MODE_DIVIDE = 19;
constant int MODE_HUE = 20;
constant int MODE_SATURATION = 21;
constant int MODE_COLOR = 22;
constant int MODE_LUMINOSITY = 23;

metal::float4 texel(
    metal::int2 at,
    metal::int2 size,
    metal::texture2d<float, metal::access::sample> picture
) {
    metal::float4 _e10 = picture.read(metal::uint2(metal::clamp(at, metal::int2(0), as_type<metal::int2>(as_type<metal::uint2>(size) - as_type<metal::uint2>(metal::int2(1))))), 0);
    return _e10;
}

metal::int2 naga_f2i32(metal::float2 value) {
    return static_cast<metal::int2>(metal::clamp(value, -2147483600.0, 2147483500.0));
}

metal::float4 sample_picture(
    metal::float2 uv,
    constant Quad& quad_,
    metal::texture2d<float, metal::access::sample> picture
) {
    metal::int2 size_1 = static_cast<metal::int2>(metal::uint2(picture.get_width(), picture.get_height()));
    metal::float2 _e6 = quad_.edge;
    metal::float2 at_1 = metal::min(uv, _e6) * static_cast<metal::float2>(size_1);
    float _e12 = quad_.smoothed;
    if (_e12 <= 0.5) {
        metal::float4 _e17 = texel(naga_f2i32(metal::floor(at_1)), size_1, picture);
        return _e17;
    }
    metal::float2 from_centre = at_1 - metal::float2(0.5);
    metal::int2 first = naga_f2i32(metal::floor(from_centre));
    metal::float2 f = from_centre - metal::floor(from_centre);
    metal::float4 _e25 = texel(first, size_1, picture);
    metal::float4 _e30 = texel(as_type<metal::int2>(as_type<metal::uint2>(first) + as_type<metal::uint2>(metal::int2(1, 0))), size_1, picture);
    metal::float4 top = metal::mix(_e25, _e30, f.x);
    metal::float4 _e37 = texel(as_type<metal::int2>(as_type<metal::uint2>(first) + as_type<metal::uint2>(metal::int2(0, 1))), size_1, picture);
    metal::float4 _e42 = texel(as_type<metal::int2>(as_type<metal::uint2>(first) + as_type<metal::uint2>(metal::int2(1, 1))), size_1, picture);
    metal::float4 bottom = metal::mix(_e37, _e42, f.x);
    return metal::mix(top, bottom, f.y);
}

metal::float4 premultiplied(
    metal::float4 texel_colour,
    constant Quad& quad_
) {
    metal::float4 c = {};
    c = texel_colour;
    float _e4 = quad_.colour;
    if (_e4 > 2.5) {
        c.w = 1.0;
    } else {
        float _e11 = quad_.colour;
        if (_e11 > 1.5) {
            float _e15 = c.z;
            float scale = (_e15 * 31.875) + 1.0;
            float _e21 = c.x;
            float co = (_e21 - 0.5019608) / scale;
            float _e26 = c.y;
            float cg = (_e26 - 0.5019608) / scale;
            float y = c.w;
            c = metal::float4(metal::saturate(metal::float3((y + co) - cg, y + cg, (y - co) - cg)), 1.0);
        } else {
            float _e43 = quad_.colour;
            if (_e43 > 0.5) {
                metal::float4 _e46 = c;
                float _e49 = c.w;
                float _e52 = c.w;
                c = metal::float4(_e46.xyz * _e49, _e52);
            }
        }
    }
    metal::float4 _e54 = c;
    return _e54;
}

float soft(
    float inside,
    float softness
) {
    if (softness > 0.0) {
        return metal::saturate(inside / softness);
    }
    return (inside >= 0.0) ? 1.0 : 0.0;
}

float shutter(
    metal::float2 uv_1,
    float shape,
    float softness_1,
    metal::float4 inset
) {
    bool local = {};
    metal::float2 low = metal::float2(inset.x, inset.z);
    metal::float2 high = metal::float2(1.0 - inset.y, 1.0 - inset.w);
    if (!((high.x <= low.x))) {
        local = high.y <= low.y;
    } else {
        local = true;
    }
    bool _e24 = local;
    if (_e24) {
        return 0.0;
    }
    if (shape < 0.5) {
        float _e31 = soft(uv_1.x - low.x, softness_1);
        float _e35 = soft(high.x - uv_1.x, softness_1);
        float _e40 = soft(uv_1.y - low.y, softness_1);
        float _e45 = soft(high.y - uv_1.y, softness_1);
        return ((_e31 * _e35) * _e40) * _e45;
    }
    metal::float2 half_size = (high - low) * 0.5;
    metal::float2 from_centre_1 = (uv_1 - ((low + high) * 0.5)) / half_size;
    float _e62 = soft((1.0 - metal::length(from_centre_1)) * metal::min(half_size.x, half_size.y), softness_1);
    return _e62;
}

int naga_f2i32(float value) {
    return static_cast<int>(metal::clamp(value, -2147483600.0, 2147483500.0));
}

metal::float4 apply_op(
    metal::float4 c_1,
    Op op,
    metal::float2 uv_2
) {
    metal::float3 rgb = {};
    float a = {};
    rgb = c_1.xyz;
    a = c_1.w;
    switch(naga_f2i32(op.head.x)) {
        case 1: {
            metal::float3 _e10 = rgb;
            metal::float3 v = (_e10 * metal::float3(op.a.w, op.b.w, op.c.w)) + op.head.yzw;
            rgb = metal::saturate(metal::float3(metal::dot(op.a.xyz, v), metal::dot(op.b.xyz, v), metal::dot(op.c.xyz, v)));
            break;
        }
        case 2: {
            metal::float3 _e33 = rgb;
            metal::float3 raised = metal::pow(metal::max(_e33, metal::float3(0.0000000000000000000000000000000000001)), metal::float3(op.head.y));
            metal::float3 _e44 = rgb;
            rgb = metal::select(metal::saturate(raised), metal::float3(0.0), _e44 <= metal::float3(0.0));
            break;
        }
        case 3: {
            bool blue = op.head.y > 0.5;
            float _e54 = rgb.y;
            float _e56 = rgb.z;
            float screen = blue ? _e56 : _e54;
            float _e59 = rgb.x;
            float _e61 = rgb.z;
            float _e63 = rgb.y;
            float others = metal::max(_e59, blue ? _e63 : _e61);
            float _e66 = a;
            float _e76 = soft((op.head.z + op.head.w) - (screen - others), op.head.w);
            a = _e66 * _e76;
            float spill = metal::max(screen - others, 0.0) * op.a.x;
            if (blue) {
                float _e86 = rgb.z;
                rgb.z = _e86 - spill;
            } else {
                float _e90 = rgb.y;
                rgb.y = _e90 - spill;
            }
            break;
        }
        case 4: {
            float _e92 = a;
            float _e98 = shutter(uv_2, op.head.y, op.head.z, op.a);
            a = _e92 * _e98;
            break;
        }
        default: {
            break;
        }
    }
    metal::float3 _e100 = rgb;
    float _e101 = a;
    return metal::float4(_e100, _e101);
}

uint naga_f2u32(float value) {
    return static_cast<uint>(metal::clamp(value, 0.0, 4294967000.0));
}

metal::float4 apply_effects(
    metal::float4 c_2,
    metal::float2 uv_3,
    constant Effects& effects
) {
    metal::float4 straight = metal::float4(0.0);
    uint i = 0u;
    float _e4 = effects.count;
    uint count = metal::min(naga_f2u32(_e4), MAX_OPS);
    if (count == 0u) {
        return c_2;
    }
    if (c_2.w > 0.0) {
        straight = metal::float4(metal::saturate(c_2.xyz / metal::float3(c_2.w)), metal::saturate(c_2.w));
    }
    uint2 loop_bound = uint2(4294967295u);
    bool loop_init = true;
    while(true) {
        if (metal::all(loop_bound == uint2(0u))) { break; }
        loop_bound -= uint2(loop_bound.y == 0u, 1u);
        if (!loop_init) {
            uint _e35 = i;
            i = _e35 + 1u;
        }
        loop_init = false;
        uint _e26 = i;
        if (_e26 < count) {
        } else {
            break;
        }
        {
            metal::float4 _e28 = straight;
            uint _e31 = i;
            Op _e33 = effects.ops.inner[_e31];
            metal::float4 _e34 = apply_op(_e28, _e33, uv_3);
            straight = _e34;
        }
    }
    metal::float4 _e38 = straight;
    float _e41 = straight.w;
    float _e44 = straight.w;
    return metal::float4(_e38.xyz * _e41, _e44);
}

float color_dodge(
    float b,
    float s_1
) {
    if (b <= 0.0) {
        return 0.0;
    }
    if (s_1 >= 1.0) {
        return 1.0;
    }
    return metal::min(1.0, b / (1.0 - s_1));
}

float color_burn(
    float b_1,
    float s_2
) {
    if (b_1 >= 1.0) {
        return 1.0;
    }
    if (s_2 <= 0.0) {
        return 0.0;
    }
    return 1.0 - metal::min(1.0, (1.0 - b_1) / s_2);
}

float hard_light(
    float b_2,
    float s_3
) {
    if (s_3 <= 0.5) {
        return b_2 * (2.0 * s_3);
    }
    float t = (2.0 * s_3) - 1.0;
    return (b_2 + t) - (b_2 * t);
}

float soft_light(
    float b_3,
    float s_4
) {
    float d = 0.0;
    if (s_4 <= 0.5) {
        return b_3 - (((1.0 - (2.0 * s_4)) * b_3) * (1.0 - b_3));
    }
    if (b_3 <= 0.25) {
        d = ((((16.0 * b_3) - 12.0) * b_3) + 4.0) * b_3;
    } else {
        d = metal::sqrt(b_3);
    }
    float _e30 = d;
    return b_3 + (((2.0 * s_4) - 1.0) * (_e30 - b_3));
}

float blend_channel(
    int mode,
    float b_4,
    float s_5
) {
    switch(mode) {
        case 1: {
            return metal::min(b_4, s_5);
        }
        case 2: {
            return b_4 * s_5;
        }
        case 3: {
            float _e5 = color_burn(b_4, s_5);
            return _e5;
        }
        case 4: {
            return metal::max(0.0, (b_4 + s_5) - 1.0);
        }
        case 5: {
            return metal::max(b_4, s_5);
        }
        case 6: {
            return (b_4 + s_5) - (b_4 * s_5);
        }
        case 7: {
            float _e15 = color_dodge(b_4, s_5);
            return _e15;
        }
        case 8: {
            return metal::min(1.0, b_4 + s_5);
        }
        case 9: {
            float _e19 = hard_light(s_5, b_4);
            return _e19;
        }
        case 10: {
            float _e20 = soft_light(b_4, s_5);
            return _e20;
        }
        case 11: {
            float _e21 = hard_light(b_4, s_5);
            return _e21;
        }
        case 12: {
            if (s_5 <= 0.5) {
                float _e26 = color_burn(b_4, 2.0 * s_5);
                return _e26;
            }
            float _e31 = color_dodge(b_4, (2.0 * s_5) - 1.0);
            return _e31;
        }
        case 13: {
            return metal::saturate((b_4 + (2.0 * s_5)) - 1.0);
        }
        case 14: {
            if (s_5 <= 0.5) {
                return metal::min(b_4, 2.0 * s_5);
            }
            return metal::max(b_4, (2.0 * s_5) - 1.0);
        }
        case 15: {
            return ((b_4 + s_5) >= 1.0) ? 1.0 : 0.0;
        }
        case 16: {
            return metal::abs(b_4 - s_5);
        }
        case 17: {
            return (b_4 + s_5) - ((2.0 * b_4) * s_5);
        }
        case 18: {
            return metal::max(0.0, b_4 - s_5);
        }
        case 19: {
            if (s_5 <= 0.0) {
                return (b_4 <= 0.0) ? 0.0 : 1.0;
            }
            return metal::min(1.0, b_4 / s_5);
        }
        default: {
            return s_5;
        }
    }
}

float lum(
    metal::float3 c_3
) {
    return metal::dot(c_3, metal::float3(0.3, 0.59, 0.11));
}

metal::float3 set_lum(
    metal::float3 c_4,
    float l
) {
    metal::float3 out_1 = {};
    bool local_1 = {};
    bool local_2 = {};
    float _e2 = lum(c_4);
    out_1 = c_4 + metal::float3(l - _e2);
    metal::float3 _e7 = out_1;
    float _e8 = lum(_e7);
    float _e10 = out_1.x;
    float _e12 = out_1.y;
    float _e14 = out_1.z;
    float low_1 = metal::min(_e10, metal::min(_e12, _e14));
    float _e18 = out_1.x;
    float _e20 = out_1.y;
    float _e22 = out_1.z;
    float high_1 = metal::max(_e18, metal::max(_e20, _e22));
    if (low_1 < 0.0) {
        local_1 = (_e8 - low_1) > 0.0;
    } else {
        local_1 = false;
    }
    bool _e33 = local_1;
    if (_e33) {
        metal::float3 _e35 = out_1;
        out_1 = metal::float3(_e8) + ((_e35 - metal::float3(_e8)) * (_e8 / (_e8 - low_1)));
    }
    if (high_1 > 1.0) {
        local_2 = (high_1 - _e8) > 0.0;
    } else {
        local_2 = false;
    }
    bool _e50 = local_2;
    if (_e50) {
        metal::float3 _e52 = out_1;
        out_1 = metal::float3(_e8) + ((_e52 - metal::float3(_e8)) * ((1.0 - _e8) / (high_1 - _e8)));
    }
    metal::float3 _e61 = out_1;
    return metal::saturate(_e61);
}

metal::float3 set_sat(
    metal::float3 c_5,
    float s_6
) {
    float low_2 = metal::min(c_5.x, metal::min(c_5.y, c_5.z));
    float high_2 = metal::max(c_5.x, metal::max(c_5.y, c_5.z));
    if ((high_2 - low_2) > GREY) {
        return (c_5 - metal::float3(low_2)) * (s_6 / (high_2 - low_2));
    }
    return metal::float3(0.0);
}

float sat(
    metal::float3 c_6
) {
    return metal::max(c_6.x, metal::max(c_6.y, c_6.z)) - metal::min(c_6.x, metal::min(c_6.y, c_6.z));
}

metal::float3 blend(
    int mode_1,
    metal::float3 b_5,
    metal::float3 s_7
) {
    switch(mode_1) {
        case 20: {
            float _e3 = sat(b_5);
            metal::float3 _e4 = set_sat(s_7, _e3);
            float _e5 = lum(b_5);
            metal::float3 _e6 = set_lum(_e4, _e5);
            return _e6;
        }
        case 21: {
            float _e7 = sat(s_7);
            metal::float3 _e8 = set_sat(b_5, _e7);
            float _e9 = lum(b_5);
            metal::float3 _e10 = set_lum(_e8, _e9);
            return _e10;
        }
        case 22: {
            float _e11 = lum(b_5);
            metal::float3 _e12 = set_lum(s_7, _e11);
            return _e12;
        }
        case 23: {
            float _e13 = lum(s_7);
            metal::float3 _e14 = set_lum(b_5, _e13);
            return _e14;
        }
        default: {
            float _e17 = blend_channel(mode_1, b_5.x, s_7.x);
            float _e20 = blend_channel(mode_1, b_5.y, s_7.y);
            float _e23 = blend_channel(mode_1, b_5.z, s_7.z);
            return metal::float3(_e17, _e20, _e23);
        }
    }
}
uint naga_div(uint lhs, uint rhs) {
    return lhs / metal::select(rhs, 1u, rhs == 0u);
}

uint naga_mod(uint lhs, uint rhs) {
    return lhs % metal::select(rhs, 1u, rhs == 0u);
}


struct effects_vertexInput {
};
struct effects_vertexOutput {
    metal::float4 pos [[position]];
    metal::float2 uv [[user(loc0), center_perspective]];
};
vertex effects_vertexOutput effects_vertex(
  uint vid [[vertex_id]]
, constant Quad& quad_ [[buffer(0)]]
) {
    Varying out = {};
    metal::float4 _e6 = quad_.pos.inner[vid];
    out.pos = _e6;
    metal::float4 pair = quad_.uv.inner[naga_div(vid, 2u)];
    metal::float2 _e23 = quad_.covers;
    out.uv = ((naga_mod(vid, 2u) == 0u) ? pair.xy : pair.zw) * _e23;
    Varying _e25 = out;
    const auto _tmp = _e25;
    return effects_vertexOutput { _tmp.pos, _tmp.uv };
}


struct effects_fragmentInput {
    metal::float2 uv_4 [[user(loc0), center_perspective]];
};
struct effects_fragmentOutput {
    metal::float4 member_1 [[color(0)]];
};
fragment effects_fragmentOutput effects_fragment(
  effects_fragmentInput varyings_1 [[stage_in]]
, metal::float4 pos [[position]]
, constant Quad& quad_ [[buffer(0)]]
, constant Effects& effects [[buffer(1)]]
, metal::texture2d<float, metal::access::sample> picture [[texture(0)]]
, metal::texture2d<float, metal::access::sample> below [[texture(1)]]
) {
    const Varying in = { pos, varyings_1.uv_4 };
    metal::float3 s = metal::float3(0.0);
    metal::float2 _e4 = quad_.covers;
    metal::float2 of_texture = in.uv / metal::max(_e4, metal::float2(0.000001));
    metal::float4 _e11 = effects.place;
    metal::float4 _e16 = effects.place;
    metal::float2 uv_4 = (of_texture - _e11.xy) / metal::max(_e16.zw, metal::float2(0.000001));
    metal::float4 _e23 = sample_picture(in.uv, quad_, picture);
    metal::float4 _e24 = premultiplied(_e23, quad_);
    metal::float4 _e25 = apply_effects(_e24, uv_4, effects);
    float _e28 = effects.mode;
    int mode_2 = naga_f2i32(_e28);
    if (mode_2 == MODE_NORMAL) {
        float _e34 = quad_.opacity;
        return effects_fragmentOutput { _e25 * _e34 };
    }
    if (_e25.w > 0.0) {
        s = metal::saturate(_e25.xyz / metal::float3(_e25.w));
    }
    metal::int2 size_2 = static_cast<metal::int2>(metal::uint2(below.get_width(), below.get_height()));
    metal::float2 _e54 = effects.origin;
    metal::int2 at_2 = naga_f2i32(metal::floor(in.pos.xy - _e54));
    metal::float4 _e66 = below.read(metal::uint2(metal::clamp(at_2, metal::int2(0), as_type<metal::int2>(as_type<metal::uint2>(size_2) - as_type<metal::uint2>(metal::int2(1))))), 0);
    metal::float3 b_6 = metal::saturate(_e66.xyz);
    float _e72 = quad_.opacity;
    float a_1 = _e25.w * _e72;
    metal::float3 _e74 = s;
    metal::float3 _e75 = blend(mode_2, b_6, _e74);
    return effects_fragmentOutput { metal::float4(_e75 * a_1, a_1) };
}
