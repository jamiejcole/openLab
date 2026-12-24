// SPDX-License-Identifier: GPL-3.0-or-later
// Generated from shaders/effects.wgsl by naga; do not edit.

struct Quad {
    float4 pos[4];
    float4 uv[2];
    float opacity;
    float smoothed;
    float colour;
    float pad;
    float2 covers;
    float2 edge;
};

struct Op {
    float4 head;
    float4 a;
    float4 b;
    float4 c;
};

struct Effects {
    float count;
    float mode;
    float2 origin;
    float4 place;
    Op ops[8];
};

struct Varying {
    float4 pos : SV_Position;
    float2 uv : LOC0;
};

static const uint MAX_OPS = 8u;
static const float GREY = 0.0001;
static const int OP_AFFINE = int(1);
static const int OP_POWER = int(2);
static const int OP_KEY = int(3);
static const int OP_SHUTTER = int(4);
static const int MODE_NORMAL = int(0);
static const int MODE_DARKEN = int(1);
static const int MODE_MULTIPLY = int(2);
static const int MODE_COLOR_BURN = int(3);
static const int MODE_LINEAR_BURN = int(4);
static const int MODE_LIGHTEN = int(5);
static const int MODE_SCREEN = int(6);
static const int MODE_COLOR_DODGE = int(7);
static const int MODE_ADD = int(8);
static const int MODE_OVERLAY = int(9);
static const int MODE_SOFT_LIGHT = int(10);
static const int MODE_HARD_LIGHT = int(11);
static const int MODE_VIVID_LIGHT = int(12);
static const int MODE_LINEAR_LIGHT = int(13);
static const int MODE_PIN_LIGHT = int(14);
static const int MODE_HARD_MIX = int(15);
static const int MODE_DIFFERENCE = int(16);
static const int MODE_EXCLUSION = int(17);
static const int MODE_SUBTRACT = int(18);
static const int MODE_DIVIDE = int(19);
static const int MODE_HUE = int(20);
static const int MODE_SATURATION = int(21);
static const int MODE_COLOR = int(22);
static const int MODE_LUMINOSITY = int(23);

cbuffer quad : register(b0) { Quad quad; }
cbuffer effects : register(b1) { Effects effects; }
Texture2D<float4> picture : register(t0);
Texture2D<float4> below : register(t1);

struct VertexOutput_effects_vertex {
    float2 uv_4 : LOC0;
    float4 pos : SV_Position;
};

struct FragmentInput_effects_fragment {
    float2 uv_5 : LOC0;
    float4 pos_1 : SV_Position;
};

float4 texel(int2 at, int2 size)
{
    float4 _e10 = picture.Load(int3(clamp(at, (int(0)).xx, asint(asuint(size) - asuint((int(1)).xx))), int(0)));
    return _e10;
}

int2 naga_f2i32(float2 value) {
    return int2(clamp(value, -2147483600.0, 2147483500.0));
}

uint2 NagaDimensions2D(Texture2D<float4> tex)
{
    uint4 ret;
    tex.GetDimensions(0, ret.x, ret.y, ret.z);
    return ret.xy;
}

float4 sample_picture(float2 uv)
{
    int2 size_1 = int2(NagaDimensions2D(picture));
    float2 _e6 = quad.edge;
    float2 at_1 = (min(uv, _e6) * float2(size_1));
    float _e12 = quad.smoothed;
    if ((_e12 <= 0.5)) {
        const float4 _e17 = texel(naga_f2i32(floor(at_1)), size_1);
        return _e17;
    }
    float2 from_centre = (at_1 - (0.5).xx);
    int2 first = naga_f2i32(floor(from_centre));
    float2 f = (from_centre - floor(from_centre));
    const float4 _e25 = texel(first, size_1);
    const float4 _e30 = texel(asint(asuint(first) + asuint(int2(int(1), int(0)))), size_1);
    float4 top = lerp(_e25, _e30, f.x);
    const float4 _e37 = texel(asint(asuint(first) + asuint(int2(int(0), int(1)))), size_1);
    const float4 _e42 = texel(asint(asuint(first) + asuint(int2(int(1), int(1)))), size_1);
    float4 bottom = lerp(_e37, _e42, f.x);
    return lerp(top, bottom, f.y);
}

float4 premultiplied(float4 texel_colour)
{
    float4 c = (float4)0;

    c = texel_colour;
    float _e4 = quad.colour;
    if ((_e4 > 2.5)) {
        c.w = 1.0;
    } else {
        float _e11 = quad.colour;
        if ((_e11 > 1.5)) {
            float _e15 = c.z;
            float scale = ((_e15 * 31.875) + 1.0);
            float _e21 = c.x;
            float co = ((_e21 - 0.5019608) / scale);
            float _e26 = c.y;
            float cg = ((_e26 - 0.5019608) / scale);
            float y = c.w;
            c = float4(saturate(float3(((y + co) - cg), (y + cg), ((y - co) - cg))), 1.0);
        } else {
            float _e43 = quad.colour;
            if ((_e43 > 0.5)) {
                float4 _e46 = c;
                float _e49 = c.w;
                float _e52 = c.w;
                c = float4((_e46.xyz * _e49), _e52);
            }
        }
    }
    float4 _e54 = c;
    return _e54;
}

float soft(float inside, float softness)
{
    if ((softness > 0.0)) {
        return saturate((inside / softness));
    }
    return ((inside >= 0.0) ? 1.0 : 0.0);
}

float shutter(float2 uv_1, float shape, float softness_1, float4 inset)
{
    bool local = (bool)0;

    float2 low = float2(inset.x, inset.z);
    float2 high = float2((1.0 - inset.y), (1.0 - inset.w));
    if (!((high.x <= low.x))) {
        local = (high.y <= low.y);
    } else {
        local = true;
    }
    bool _e24 = local;
    if (_e24) {
        return 0.0;
    }
    if ((shape < 0.5)) {
        const float _e31 = soft((uv_1.x - low.x), softness_1);
        const float _e35 = soft((high.x - uv_1.x), softness_1);
        const float _e40 = soft((uv_1.y - low.y), softness_1);
        const float _e45 = soft((high.y - uv_1.y), softness_1);
        return (((_e31 * _e35) * _e40) * _e45);
    }
    float2 half_size = ((high - low) * 0.5);
    float2 from_centre_1 = ((uv_1 - ((low + high) * 0.5)) / half_size);
    const float _e62 = soft(((1.0 - length(from_centre_1)) * min(half_size.x, half_size.y)), softness_1);
    return _e62;
}

int naga_f2i32(float value) {
    return int(clamp(value, -2147483600.0, 2147483500.0));
}

float4 apply_op(float4 c_1, Op op, float2 uv_2)
{
    float3 rgb = (float3)0;
    float a = (float)0;

    rgb = c_1.xyz;
    a = c_1.w;
    switch(naga_f2i32(op.head.x)) {
        case 1: {
            float3 _e10 = rgb;
            float3 v = ((_e10 * float3(op.a.w, op.b.w, op.c.w)) + op.head.yzw);
            rgb = saturate(float3(dot(op.a.xyz, v), dot(op.b.xyz, v), dot(op.c.xyz, v)));
            break;
        }
        case 2: {
            float3 _e33 = rgb;
            float3 raised = pow(max(_e33, (1e-37).xxx), (op.head.y).xxx);
            float3 _e44 = rgb;
            rgb = ((_e44 <= (0.0).xxx) ? (0.0).xxx : saturate(raised));
            break;
        }
        case 3: {
            bool blue = (op.head.y > 0.5);
            float _e54 = rgb.y;
            float _e56 = rgb.z;
            float screen = (blue ? _e56 : _e54);
            float _e59 = rgb.x;
            float _e61 = rgb.z;
            float _e63 = rgb.y;
            float others = max(_e59, (blue ? _e63 : _e61));
            float _e66 = a;
            const float _e76 = soft(((op.head.z + op.head.w) - (screen - others)), op.head.w);
            a = (_e66 * _e76);
            float spill = (max((screen - others), 0.0) * op.a.x);
            if (blue) {
                float _e86 = rgb.z;
                rgb.z = (_e86 - spill);
            } else {
                float _e90 = rgb.y;
                rgb.y = (_e90 - spill);
            }
            break;
        }
        case 4: {
            float _e92 = a;
            const float _e98 = shutter(uv_2, op.head.y, op.head.z, op.a);
            a = (_e92 * _e98);
            break;
        }
        default: {
            break;
        }
    }
    float3 _e100 = rgb;
    float _e101 = a;
    return float4(_e100, _e101);
}

uint naga_f2u32(float value) {
    return uint(clamp(value, 0.0, 4294967000.0));
}

float4 apply_effects(float4 c_2, float2 uv_3)
{
    float4 straight = (0.0).xxxx;
    uint i = 0u;

    float _e4 = effects.count;
    uint count = min(naga_f2u32(_e4), MAX_OPS);
    if ((count == 0u)) {
        return c_2;
    }
    if ((c_2.w > 0.0)) {
        straight = float4(saturate((c_2.xyz / (c_2.w).xxx)), saturate(c_2.w));
    }
    uint2 loop_bound = uint2(4294967295u, 4294967295u);
    bool loop_init = true;
    while(true) {
        if (all(loop_bound == uint2(0u, 0u))) { break; }
        loop_bound -= uint2(loop_bound.y == 0u, 1u);
        if (!loop_init) {
            uint _e35 = i;
            i = (_e35 + 1u);
        }
        loop_init = false;
        uint _e26 = i;
        if ((_e26 < count)) {
        } else {
            break;
        }
        {
            float4 _e28 = straight;
            uint _e31 = i;
            Op _e33 = effects.ops[_e31];
            const float4 _e34 = apply_op(_e28, _e33, uv_3);
            straight = _e34;
        }
    }
    float4 _e38 = straight;
    float _e41 = straight.w;
    float _e44 = straight.w;
    return float4((_e38.xyz * _e41), _e44);
}

float color_dodge(float b, float s_1)
{
    if ((b <= 0.0)) {
        return 0.0;
    }
    if ((s_1 >= 1.0)) {
        return 1.0;
    }
    return min(1.0, (b / (1.0 - s_1)));
}

float color_burn(float b_1, float s_2)
{
    if ((b_1 >= 1.0)) {
        return 1.0;
    }
    if ((s_2 <= 0.0)) {
        return 0.0;
    }
    return (1.0 - min(1.0, ((1.0 - b_1) / s_2)));
}

float hard_light(float b_2, float s_3)
{
    if ((s_3 <= 0.5)) {
        return (b_2 * (2.0 * s_3));
    }
    float t = ((2.0 * s_3) - 1.0);
    return ((b_2 + t) - (b_2 * t));
}

float soft_light(float b_3, float s_4)
{
    float d = 0.0;

    if ((s_4 <= 0.5)) {
        return (b_3 - (((1.0 - (2.0 * s_4)) * b_3) * (1.0 - b_3)));
    }
    if ((b_3 <= 0.25)) {
        d = (((((16.0 * b_3) - 12.0) * b_3) + 4.0) * b_3);
    } else {
        d = sqrt(b_3);
    }
    float _e30 = d;
    return (b_3 + (((2.0 * s_4) - 1.0) * (_e30 - b_3)));
}

float blend_channel(int mode, float b_4, float s_5)
{
    switch(mode) {
        case 1: {
            return min(b_4, s_5);
        }
        case 2: {
            return (b_4 * s_5);
        }
        case 3: {
            const float _e5 = color_burn(b_4, s_5);
            return _e5;
        }
        case 4: {
            return max(0.0, ((b_4 + s_5) - 1.0));
        }
        case 5: {
            return max(b_4, s_5);
        }
        case 6: {
            return ((b_4 + s_5) - (b_4 * s_5));
        }
        case 7: {
            const float _e15 = color_dodge(b_4, s_5);
            return _e15;
        }
        case 8: {
            return min(1.0, (b_4 + s_5));
        }
        case 9: {
            const float _e19 = hard_light(s_5, b_4);
            return _e19;
        }
        case 10: {
            const float _e20 = soft_light(b_4, s_5);
            return _e20;
        }
        case 11: {
            const float _e21 = hard_light(b_4, s_5);
            return _e21;
        }
        case 12: {
            if ((s_5 <= 0.5)) {
                const float _e26 = color_burn(b_4, (2.0 * s_5));
                return _e26;
            }
            const float _e31 = color_dodge(b_4, ((2.0 * s_5) - 1.0));
            return _e31;
        }
        case 13: {
            return saturate(((b_4 + (2.0 * s_5)) - 1.0));
        }
        case 14: {
            if ((s_5 <= 0.5)) {
                return min(b_4, (2.0 * s_5));
            }
            return max(b_4, ((2.0 * s_5) - 1.0));
        }
        case 15: {
            return (((b_4 + s_5) >= 1.0) ? 1.0 : 0.0);
        }
        case 16: {
            return abs((b_4 - s_5));
        }
        case 17: {
            return ((b_4 + s_5) - ((2.0 * b_4) * s_5));
        }
        case 18: {
            return max(0.0, (b_4 - s_5));
        }
        case 19: {
            if ((s_5 <= 0.0)) {
                return ((b_4 <= 0.0) ? 0.0 : 1.0);
            }
            return min(1.0, (b_4 / s_5));
        }
        default: {
            return s_5;
        }
    }
}

float lum(float3 c_3)
{
    return dot(c_3, float3(0.3, 0.59, 0.11));
}

float3 set_lum(float3 c_4, float l)
{
    float3 out_1 = (float3)0;
    bool local_1 = (bool)0;
    bool local_2 = (bool)0;

    const float _e2 = lum(c_4);
    out_1 = (c_4 + ((l - _e2)).xxx);
    float3 _e7 = out_1;
    const float _e8 = lum(_e7);
    float _e10 = out_1.x;
    float _e12 = out_1.y;
    float _e14 = out_1.z;
    float low_1 = min(_e10, min(_e12, _e14));
    float _e18 = out_1.x;
    float _e20 = out_1.y;
    float _e22 = out_1.z;
    float high_1 = max(_e18, max(_e20, _e22));
    if ((low_1 < 0.0)) {
        local_1 = ((_e8 - low_1) > 0.0);
    } else {
        local_1 = false;
    }
    bool _e33 = local_1;
    if (_e33) {
        float3 _e35 = out_1;
        out_1 = ((_e8).xxx + ((_e35 - (_e8).xxx) * (_e8 / (_e8 - low_1))));
    }
    if ((high_1 > 1.0)) {
        local_2 = ((high_1 - _e8) > 0.0);
    } else {
        local_2 = false;
    }
    bool _e50 = local_2;
    if (_e50) {
        float3 _e52 = out_1;
        out_1 = ((_e8).xxx + ((_e52 - (_e8).xxx) * ((1.0 - _e8) / (high_1 - _e8))));
    }
    float3 _e61 = out_1;
    return saturate(_e61);
}

float3 set_sat(float3 c_5, float s_6)
{
    float low_2 = min(c_5.x, min(c_5.y, c_5.z));
    float high_2 = max(c_5.x, max(c_5.y, c_5.z));
    if (((high_2 - low_2) > GREY)) {
        return ((c_5 - (low_2).xxx) * (s_6 / (high_2 - low_2)));
    }
    return (0.0).xxx;
}

float sat(float3 c_6)
{
    return (max(c_6.x, max(c_6.y, c_6.z)) - min(c_6.x, min(c_6.y, c_6.z)));
}

float3 blend(int mode_1, float3 b_5, float3 s_7)
{
    switch(mode_1) {
        case 20: {
            const float _e3 = sat(b_5);
            const float3 _e4 = set_sat(s_7, _e3);
            const float _e5 = lum(b_5);
            const float3 _e6 = set_lum(_e4, _e5);
            return _e6;
        }
        case 21: {
            const float _e7 = sat(s_7);
            const float3 _e8 = set_sat(b_5, _e7);
            const float _e9 = lum(b_5);
            const float3 _e10 = set_lum(_e8, _e9);
            return _e10;
        }
        case 22: {
            const float _e11 = lum(b_5);
            const float3 _e12 = set_lum(s_7, _e11);
            return _e12;
        }
        case 23: {
            const float _e13 = lum(s_7);
            const float3 _e14 = set_lum(b_5, _e13);
            return _e14;
        }
        default: {
            const float _e17 = blend_channel(mode_1, b_5.x, s_7.x);
            const float _e20 = blend_channel(mode_1, b_5.y, s_7.y);
            const float _e23 = blend_channel(mode_1, b_5.z, s_7.z);
            return float3(_e17, _e20, _e23);
        }
    }
}

uint naga_div(uint lhs, uint rhs) {
    return lhs / (rhs == 0u ? 1u : rhs);
}

uint naga_mod(uint lhs, uint rhs) {
    return lhs % (rhs == 0u ? 1u : rhs);
}

VertexOutput_effects_vertex effects_vertex(uint vid : SV_VertexID)
{
    Varying out_ = (Varying)0;

    float4 _e6 = quad.pos[vid];
    out_.pos = _e6;
    float4 pair = quad.uv[naga_div(vid, 2u)];
    float2 _e23 = quad.covers;
    out_.uv = (((naga_mod(vid, 2u) == 0u) ? pair.xy : pair.zw) * _e23);
    Varying _e25 = out_;
    const Varying varying = _e25;
    const VertexOutput_effects_vertex varying_1 = { varying.uv, varying.pos };
    return varying_1;
}

float4 effects_fragment(FragmentInput_effects_fragment fragmentinput_effects_fragment) : SV_Target0
{
    Varying in_ = { fragmentinput_effects_fragment.pos_1, fragmentinput_effects_fragment.uv_5 };
    float3 s = (0.0).xxx;

    float2 _e4 = quad.covers;
    float2 of_texture = (in_.uv / max(_e4, (1e-6).xx));
    float4 _e11 = effects.place;
    float4 _e16 = effects.place;
    float2 uv_6 = ((of_texture - _e11.xy) / max(_e16.zw, (1e-6).xx));
    const float4 _e23 = sample_picture(in_.uv);
    const float4 _e24 = premultiplied(_e23);
    const float4 _e25 = apply_effects(_e24, uv_6);
    float _e28 = effects.mode;
    int mode_2 = naga_f2i32(_e28);
    if ((mode_2 == MODE_NORMAL)) {
        float _e34 = quad.opacity;
        return (_e25 * _e34);
    }
    if ((_e25.w > 0.0)) {
        s = saturate((_e25.xyz / (_e25.w).xxx));
    }
    int2 size_2 = int2(NagaDimensions2D(below));
    float2 _e54 = effects.origin;
    int2 at_2 = naga_f2i32(floor((in_.pos.xy - _e54)));
    float4 _e66 = below.Load(int3(clamp(at_2, (int(0)).xx, asint(asuint(size_2) - asuint((int(1)).xx))), int(0)));
    float3 b_6 = saturate(_e66.xyz);
    float _e72 = quad.opacity;
    float a_1 = (_e25.w * _e72);
    float3 _e74 = s;
    const float3 _e75 = blend(mode_2, b_6, _e74);
    return float4((_e75 * a_1), a_1);
}
