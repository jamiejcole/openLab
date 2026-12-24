// SPDX-License-Identifier: GPL-3.0-or-later
// Generated from shaders/area.wgsl by naga; do not edit.

struct Area {
    float op;
    float gaussian;
    float radius;
    float reach;
    float2 step_;
    float2 shift;
    float scale;
    float amount;
    float2 pad;
};

static const int OP_HALVE = int(1);
static const int OP_LINE = int(2);
static const int OP_DISC = int(3);
static const int OP_RAISE = int(4);
static const int OP_SHARPEN = int(5);
static const int OP_BLOOM = int(6);
static const int OP_SHADOW = int(7);
static const int MAX_REACH = int(12);

cbuffer area : register(b0) { Area area; }
Texture2D<float4> source : register(t0);
Texture2D<float4> own : register(t1);

struct FragmentInput_area_fragment {
    float4 pos_2 : SV_Position;
};

uint2 NagaDimensions2D(Texture2D<float4> tex)
{
    uint4 ret;
    tex.GetDimensions(0, ret.x, ret.y, ret.z);
    return ret.xy;
}

float4 texel(int2 at)
{
    bool local_4 = (bool)0;
    bool local_5 = (bool)0;
    bool local_6 = (bool)0;

    int2 size = int2(NagaDimensions2D(source));
    if (!((at.x < int(0)))) {
        local_4 = (at.y < int(0));
    } else {
        local_4 = true;
    }
    bool _e14 = local_4;
    if (!(_e14)) {
        local_5 = (at.x >= size.x);
    } else {
        local_5 = true;
    }
    bool _e22 = local_5;
    if (!(_e22)) {
        local_6 = (at.y >= size.y);
    } else {
        local_6 = true;
    }
    bool _e30 = local_6;
    if (_e30) {
        return (0.0).xxxx;
    }
    float4 _e35 = source.Load(int3(at, int(0)));
    return _e35;
}

float weight(float d)
{
    float _e3 = area.gaussian;
    if ((_e3 > 0.5)) {
        if ((d <= 0.0)) {
            return 1.0;
        }
        float _e13 = area.radius;
        float _e18 = area.radius;
        return exp((-((d * d)) / ((2.0 * _e13) * _e18)));
    }
    float _e24 = area.radius;
    return saturate(((_e24 + 1.0) - d));
}

int naga_neg(int val) {
    return asint(-asuint(val));
}

int naga_f2i32(float value) {
    return int(clamp(value, -2147483600.0, 2147483500.0));
}

int2 naga_f2i32(float2 value) {
    return int2(clamp(value, -2147483600.0, 2147483500.0));
}

float4 line_(int2 at_1)
{
    float4 sum = (0.0).xxxx;
    float total = 0.0;
    int i = (int)0;

    float _e3 = area.reach;
    int n_1 = min(naga_f2i32(_e3), MAX_REACH);
    float2 _e9 = area.step_;
    int2 along = naga_f2i32(_e9);
    i = naga_neg(n_1);
    uint2 loop_bound = uint2(4294967295u, 4294967295u);
    bool loop_init = true;
    while(true) {
        if (all(loop_bound == uint2(0u, 0u))) { break; }
        loop_bound -= uint2(loop_bound.y == 0u, 1u);
        if (!loop_init) {
            int _e33 = i;
            i = asint(asuint(_e33) + asuint(int(1)));
        }
        loop_init = false;
        int _e18 = i;
        if ((_e18 <= n_1)) {
        } else {
            break;
        }
        {
            int _e20 = i;
            const float _e23 = weight(abs(float(_e20)));
            float4 _e24 = sum;
            int _e25 = i;
            const float4 _e28 = texel(asint(asuint(at_1) + asuint(asint(asuint(along) * asuint(_e25)))));
            sum = (_e24 + (_e28 * _e23));
            float _e31 = total;
            total = (_e31 + _e23);
        }
    }
    float4 _e36 = sum;
    float _e37 = total;
    return (_e36 / (_e37).xxxx);
}

int naga_abs(int val) {
    return val >= 0 ? val : asint(-asuint(val));
}

float side(int i_1, int n, float part)
{
    const float _e5 = weight(abs(float(i_1)));
    float one = ((naga_abs(i_1) <= n) ? _e5 : 0.0);
    const float _e14 = weight(abs(float(asint(asuint(i_1) - asuint(int(1))))));
    float next = ((naga_abs(asint(asuint(i_1) - asuint(int(1)))) <= n) ? _e14 : 0.0);
    return ((one * (1.0 - part)) + (next * part));
}

float4 near(int2 at_2)
{
    float4 sum_1 = (0.0).xxxx;
    float total_1 = 0.0;
    int j = (int)0;
    int i_2 = (int)0;

    float _e3 = area.reach;
    int n_2 = min(naga_f2i32(_e3), MAX_REACH);
    float2 _e9 = area.shift;
    float2 whole = floor(-(_e9));
    float2 _e14 = area.shift;
    float2 part_1 = (-(_e14) - whole);
    int2 from_here = asint(asuint(at_2) + asuint(naga_f2i32(whole)));
    j = naga_neg(n_2);
    uint2 loop_bound_1 = uint2(4294967295u, 4294967295u);
    bool loop_init_1 = true;
    while(true) {
        if (all(loop_bound_1 == uint2(0u, 0u))) { break; }
        loop_bound_1 -= uint2(loop_bound_1.y == 0u, 1u);
        if (!loop_init_1) {
            int _e58 = j;
            j = asint(asuint(_e58) + asuint(int(1)));
        }
        loop_init_1 = false;
        int _e26 = j;
        if ((_e26 <= asint(asuint(n_2) + asuint(int(1))))) {
        } else {
            break;
        }
        {
            int _e30 = j;
            const float _e32 = side(_e30, n_2, part_1.y);
            i_2 = naga_neg(n_2);
            uint2 loop_bound_2 = uint2(4294967295u, 4294967295u);
            bool loop_init_2 = true;
            while(true) {
                if (all(loop_bound_2 == uint2(0u, 0u))) { break; }
                loop_bound_2 -= uint2(loop_bound_2.y == 0u, 1u);
                if (!loop_init_2) {
                    int _e55 = i_2;
                    i_2 = asint(asuint(_e55) + asuint(int(1)));
                }
                loop_init_2 = false;
                int _e35 = i_2;
                if ((_e35 <= asint(asuint(n_2) + asuint(int(1))))) {
                } else {
                    break;
                }
                {
                    int _e39 = i_2;
                    const float _e41 = side(_e39, n_2, part_1.x);
                    float w = (_e41 * _e32);
                    if ((w > 0.0)) {
                        float4 _e45 = sum_1;
                        int _e46 = i_2;
                        int _e47 = j;
                        const float4 _e50 = texel(asint(asuint(from_here) + asuint(int2(_e46, _e47))));
                        sum_1 = (_e45 + (_e50 * w));
                        float _e53 = total_1;
                        total_1 = (_e53 + w);
                    }
                }
            }
        }
    }
    float4 _e61 = sum_1;
    float _e62 = total_1;
    return (_e61 / (_e62).xxxx);
}

float4 disc(int2 at_3)
{
    float4 sum_2 = (0.0).xxxx;
    float total_2 = 0.0;
    int j_1 = (int)0;
    int i_3 = (int)0;

    float _e3 = area.reach;
    int n_3 = min(naga_f2i32(_e3), MAX_REACH);
    j_1 = naga_neg(n_3);
    uint2 loop_bound_3 = uint2(4294967295u, 4294967295u);
    bool loop_init_3 = true;
    while(true) {
        if (all(loop_bound_3 == uint2(0u, 0u))) { break; }
        loop_bound_3 -= uint2(loop_bound_3.y == 0u, 1u);
        if (!loop_init_3) {
            int _e42 = j_1;
            j_1 = asint(asuint(_e42) + asuint(int(1)));
        }
        loop_init_3 = false;
        int _e14 = j_1;
        if ((_e14 <= n_3)) {
        } else {
            break;
        }
        {
            i_3 = naga_neg(n_3);
            uint2 loop_bound_4 = uint2(4294967295u, 4294967295u);
            bool loop_init_4 = true;
            while(true) {
                if (all(loop_bound_4 == uint2(0u, 0u))) { break; }
                loop_bound_4 -= uint2(loop_bound_4.y == 0u, 1u);
                if (!loop_init_4) {
                    int _e39 = i_3;
                    i_3 = asint(asuint(_e39) + asuint(int(1)));
                }
                loop_init_4 = false;
                int _e18 = i_3;
                if ((_e18 <= n_3)) {
                } else {
                    break;
                }
                {
                    int _e20 = i_3;
                    int _e22 = j_1;
                    const float _e26 = weight(length(float2(float(_e20), float(_e22))));
                    if ((_e26 > 0.0)) {
                        float4 _e29 = sum_2;
                        int _e30 = i_3;
                        int _e31 = j_1;
                        const float4 _e34 = texel(asint(asuint(at_3) + asuint(int2(_e30, _e31))));
                        sum_2 = (_e29 + (_e34 * _e26));
                        float _e37 = total_2;
                        total_2 = (_e37 + _e26);
                    }
                }
            }
        }
    }
    float4 _e45 = sum_2;
    float _e46 = total_2;
    return (_e45 / (_e46).xxxx);
}

float4 cubic(float f)
{
    float two = (f * f);
    float three = (two * f);
    return float4((((-0.5 * f) + two) - (0.5 * three)), ((1.0 - (2.5 * two)) + (1.5 * three)), (((0.5 * f) + (2.0 * two)) - (1.5 * three)), ((-0.5 * two) + (0.5 * three)));
}

float4 raised(float2 pos_1)
{
    float4 sum_3 = (0.0).xxxx;
    int j_2 = int(0);

    float2 _e3 = area.shift;
    float _e7 = area.scale;
    float2 at_4 = (((pos_1 - _e3) / (_e7).xx) - (0.5).xx);
    int2 first = asint(asuint(naga_f2i32(floor(at_4))) - asuint((int(1)).xx));
    float2 f_1 = (at_4 - floor(at_4));
    const float4 _e21 = cubic(f_1.x);
    const float4 _e23 = cubic(f_1.y);
    uint2 loop_bound_5 = uint2(4294967295u, 4294967295u);
    bool loop_init_5 = true;
    while(true) {
        if (all(loop_bound_5 == uint2(0u, 0u))) { break; }
        loop_bound_5 -= uint2(loop_bound_5.y == 0u, 1u);
        if (!loop_init_5) {
            int _e68 = j_2;
            j_2 = asint(asuint(_e68) + asuint(int(1)));
        }
        loop_init_5 = false;
        int _e29 = j_2;
        if ((_e29 < int(4))) {
        } else {
            break;
        }
        {
            int _e32 = j_2;
            const float4 _e36 = texel(asint(asuint(first) + asuint(int2(int(0), _e32))));
            int _e39 = j_2;
            const float4 _e43 = texel(asint(asuint(first) + asuint(int2(int(1), _e39))));
            int _e47 = j_2;
            const float4 _e51 = texel(asint(asuint(first) + asuint(int2(int(2), _e47))));
            int _e55 = j_2;
            const float4 _e59 = texel(asint(asuint(first) + asuint(int2(int(3), _e55))));
            float4 row = ((((_e36 * _e21.x) + (_e43 * _e21.y)) + (_e51 * _e21.z)) + (_e59 * _e21.w));
            float4 _e63 = sum_3;
            int _e64 = j_2;
            sum_3 = (_e63 + (row * _e23[min(uint(_e64), 3u)]));
        }
    }
    float _e72 = sum_3.w;
    float alpha = saturate(_e72);
    float4 _e74 = sum_3;
    return clamp(_e74, (0.0).xxxx, (alpha).xxxx);
}

float luma(float4 c)
{
    return dot((c.xyz / (c.w).xxx), float3(0.2126, 0.7152, 0.0722));
}

uint naga_mod(uint lhs, uint rhs) {
    return lhs % (rhs == 0u ? 1u : rhs);
}

uint naga_div(uint lhs, uint rhs) {
    return lhs / (rhs == 0u ? 1u : rhs);
}

float4 area_vertex(uint vid : SV_VertexID) : SV_Position
{
    float right = float(naga_mod(vid, 2u));
    float low = float(naga_div(vid, 2u));
    return float4(((right * 2.0) - 1.0), (1.0 - (low * 2.0)), 0.0, 1.0);
}

float4 area_fragment(FragmentInput_area_fragment fragmentinput_area_fragment) : SV_Target0
{
    float4 pos = fragmentinput_area_fragment.pos_2;
    float4 soft = (0.0).xxxx;
    bool local = (bool)0;
    bool local_1 = (bool)0;
    bool local_2 = (bool)0;
    bool local_3 = (bool)0;

    int2 at_5 = naga_f2i32(floor(pos.xy));
    float _e6 = area.op;
    int op = naga_f2i32(_e6);
    if ((op == OP_HALVE)) {
        int2 corner = asint(asuint(at_5) * asuint(int(2)));
        const float4 _e12 = texel(corner);
        const float4 _e17 = texel(asint(asuint(corner) + asuint(int2(int(1), int(0)))));
        const float4 _e23 = texel(asint(asuint(corner) + asuint(int2(int(0), int(1)))));
        const float4 _e29 = texel(asint(asuint(corner) + asuint(int2(int(1), int(1)))));
        return ((((_e12 + _e17) + _e23) + _e29) * 0.25);
    }
    if ((op == OP_DISC)) {
        const float4 _e35 = disc(at_5);
        return _e35;
    }
    float _e41 = area.scale;
    if ((_e41 > 1.5)) {
        local = (op != OP_LINE);
    } else {
        local = false;
    }
    bool _e49 = local;
    if (_e49) {
        const float4 _e51 = raised(pos.xy);
        soft = _e51;
    } else {
        if (!((op == OP_BLOOM))) {
            local_1 = (op == OP_SHADOW);
        } else {
            local_1 = true;
        }
        bool _e60 = local_1;
        if (_e60) {
            const float4 _e61 = near(at_5);
            soft = _e61;
        } else {
            const float4 _e62 = line_(at_5);
            soft = _e62;
        }
    }
    if (!((op == OP_LINE))) {
        local_2 = (op == OP_RAISE);
    } else {
        local_2 = true;
    }
    bool _e71 = local_2;
    if (_e71) {
        float4 _e72 = soft;
        return _e72;
    }
    float4 c_1 = own.Load(int3(at_5, int(0)));
    switch(op) {
        case 5: {
            if (!((c_1.w <= 0.0))) {
                float _e83 = soft.w;
                local_3 = (_e83 <= 0.0);
            } else {
                local_3 = true;
            }
            bool _e87 = local_3;
            if (_e87) {
                return c_1;
            }
            float _e90 = area.amount;
            const float _e91 = luma(c_1);
            float4 _e92 = soft;
            const float _e93 = luma(_e92);
            float more = (_e90 * (_e91 - _e93));
            return float4((saturate(((c_1.xyz / (c_1.w).xxx) + (more).xxx)) * c_1.w), c_1.w);
        }
        case 6: {
            float4 _e107 = soft;
            float _e110 = area.amount;
            float4 glow = (_e107 * _e110);
            return ((c_1 + glow) - (c_1 * glow));
        }
        case 7: {
            float _e118 = soft.w;
            float _e121 = area.amount;
            return float4(c_1.xyz, (c_1.w + ((_e118 * _e121) * (1.0 - c_1.w))));
        }
        default: {
            return c_1;
        }
    }
}
