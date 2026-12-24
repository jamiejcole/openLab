// SPDX-License-Identifier: GPL-3.0-or-later
// Generated from shaders/area.wgsl by naga; do not edit.

// language: metal2.0
#include <metal_stdlib>
#include <simd/simd.h>

using metal::uint;

struct Area {
    float op;
    float gaussian;
    float radius;
    float reach;
    metal::float2 step;
    metal::float2 shift;
    float scale;
    float amount;
    metal::float2 pad;
};
constant int OP_HALVE = 1;
constant int OP_LINE = 2;
constant int OP_DISC = 3;
constant int OP_RAISE = 4;
constant int OP_SHARPEN = 5;
constant int OP_BLOOM = 6;
constant int OP_SHADOW = 7;
constant int MAX_REACH = 12;

metal::float4 texel(
    metal::int2 at,
    metal::texture2d<float, metal::access::sample> source
) {
    bool local_4 = {};
    bool local_5 = {};
    bool local_6 = {};
    metal::int2 size = static_cast<metal::int2>(metal::uint2(source.get_width(), source.get_height()));
    if (!((at.x < 0))) {
        local_4 = at.y < 0;
    } else {
        local_4 = true;
    }
    bool _e14 = local_4;
    if (!(_e14)) {
        local_5 = at.x >= size.x;
    } else {
        local_5 = true;
    }
    bool _e22 = local_5;
    if (!(_e22)) {
        local_6 = at.y >= size.y;
    } else {
        local_6 = true;
    }
    bool _e30 = local_6;
    if (_e30) {
        return metal::float4(0.0);
    }
    metal::float4 _e35 = source.read(metal::uint2(at), 0);
    return _e35;
}

float weight(
    float d,
    constant Area& area
) {
    float _e3 = area.gaussian;
    if (_e3 > 0.5) {
        if (d <= 0.0) {
            return 1.0;
        }
        float _e13 = area.radius;
        float _e18 = area.radius;
        return metal::exp(-((d * d)) / ((2.0 * _e13) * _e18));
    }
    float _e24 = area.radius;
    return metal::saturate((_e24 + 1.0) - d);
}

int naga_f2i32(float value) {
    return static_cast<int>(metal::clamp(value, -2147483600.0, 2147483500.0));
}

metal::int2 naga_f2i32(metal::float2 value) {
    return static_cast<metal::int2>(metal::clamp(value, -2147483600.0, 2147483500.0));
}

int naga_neg(int val) {
    return as_type<int>(-as_type<uint>(val));
}

metal::float4 line(
    metal::int2 at_1,
    constant Area& area,
    metal::texture2d<float, metal::access::sample> source
) {
    metal::float4 sum = metal::float4(0.0);
    float total = 0.0;
    int i = {};
    float _e3 = area.reach;
    int n_1 = metal::min(naga_f2i32(_e3), MAX_REACH);
    metal::float2 _e9 = area.step;
    metal::int2 along = naga_f2i32(_e9);
    i = naga_neg(n_1);
    uint2 loop_bound = uint2(4294967295u);
    bool loop_init = true;
    while(true) {
        if (metal::all(loop_bound == uint2(0u))) { break; }
        loop_bound -= uint2(loop_bound.y == 0u, 1u);
        if (!loop_init) {
            int _e33 = i;
            i = as_type<int>(as_type<uint>(_e33) + as_type<uint>(1));
        }
        loop_init = false;
        int _e18 = i;
        if (_e18 <= n_1) {
        } else {
            break;
        }
        {
            int _e20 = i;
            float _e23 = weight(metal::abs(static_cast<float>(_e20)), area);
            metal::float4 _e24 = sum;
            int _e25 = i;
            metal::float4 _e28 = texel(as_type<metal::int2>(as_type<metal::uint2>(at_1) + as_type<metal::uint2>(as_type<metal::int2>(as_type<metal::uint2>(along) * as_type<uint>(_e25)))), source);
            sum = _e24 + (_e28 * _e23);
            float _e31 = total;
            total = _e31 + _e23;
        }
    }
    metal::float4 _e36 = sum;
    float _e37 = total;
    return _e36 / metal::float4(_e37);
}

int naga_abs(int val) {
    return metal::select(as_type<int>(-as_type<uint>(val)), val, val >= 0);
}

float side(
    int i_1,
    int n,
    float part,
    constant Area& area
) {
    float _e5 = weight(metal::abs(static_cast<float>(i_1)), area);
    float one = (naga_abs(i_1) <= n) ? _e5 : 0.0;
    float _e14 = weight(metal::abs(static_cast<float>(as_type<int>(as_type<uint>(i_1) - as_type<uint>(1)))), area);
    float next = (naga_abs(as_type<int>(as_type<uint>(i_1) - as_type<uint>(1))) <= n) ? _e14 : 0.0;
    return (one * (1.0 - part)) + (next * part);
}

metal::float4 near(
    metal::int2 at_2,
    constant Area& area,
    metal::texture2d<float, metal::access::sample> source
) {
    metal::float4 sum_1 = metal::float4(0.0);
    float total_1 = 0.0;
    int j = {};
    int i_2 = {};
    float _e3 = area.reach;
    int n_2 = metal::min(naga_f2i32(_e3), MAX_REACH);
    metal::float2 _e9 = area.shift;
    metal::float2 whole = metal::floor(-(_e9));
    metal::float2 _e14 = area.shift;
    metal::float2 part_1 = -(_e14) - whole;
    metal::int2 from_here = as_type<metal::int2>(as_type<metal::uint2>(at_2) + as_type<metal::uint2>(naga_f2i32(whole)));
    j = naga_neg(n_2);
    uint2 loop_bound_1 = uint2(4294967295u);
    bool loop_init_1 = true;
    while(true) {
        if (metal::all(loop_bound_1 == uint2(0u))) { break; }
        loop_bound_1 -= uint2(loop_bound_1.y == 0u, 1u);
        if (!loop_init_1) {
            int _e58 = j;
            j = as_type<int>(as_type<uint>(_e58) + as_type<uint>(1));
        }
        loop_init_1 = false;
        int _e26 = j;
        if (_e26 <= as_type<int>(as_type<uint>(n_2) + as_type<uint>(1))) {
        } else {
            break;
        }
        {
            int _e30 = j;
            float _e32 = side(_e30, n_2, part_1.y, area);
            i_2 = naga_neg(n_2);
            uint2 loop_bound_2 = uint2(4294967295u);
            bool loop_init_2 = true;
            while(true) {
                if (metal::all(loop_bound_2 == uint2(0u))) { break; }
                loop_bound_2 -= uint2(loop_bound_2.y == 0u, 1u);
                if (!loop_init_2) {
                    int _e55 = i_2;
                    i_2 = as_type<int>(as_type<uint>(_e55) + as_type<uint>(1));
                }
                loop_init_2 = false;
                int _e35 = i_2;
                if (_e35 <= as_type<int>(as_type<uint>(n_2) + as_type<uint>(1))) {
                } else {
                    break;
                }
                {
                    int _e39 = i_2;
                    float _e41 = side(_e39, n_2, part_1.x, area);
                    float w = _e41 * _e32;
                    if (w > 0.0) {
                        metal::float4 _e45 = sum_1;
                        int _e46 = i_2;
                        int _e47 = j;
                        metal::float4 _e50 = texel(as_type<metal::int2>(as_type<metal::uint2>(from_here) + as_type<metal::uint2>(metal::int2(_e46, _e47))), source);
                        sum_1 = _e45 + (_e50 * w);
                        float _e53 = total_1;
                        total_1 = _e53 + w;
                    }
                }
            }
        }
    }
    metal::float4 _e61 = sum_1;
    float _e62 = total_1;
    return _e61 / metal::float4(_e62);
}

metal::float4 disc(
    metal::int2 at_3,
    constant Area& area,
    metal::texture2d<float, metal::access::sample> source
) {
    metal::float4 sum_2 = metal::float4(0.0);
    float total_2 = 0.0;
    int j_1 = {};
    int i_3 = {};
    float _e3 = area.reach;
    int n_3 = metal::min(naga_f2i32(_e3), MAX_REACH);
    j_1 = naga_neg(n_3);
    uint2 loop_bound_3 = uint2(4294967295u);
    bool loop_init_3 = true;
    while(true) {
        if (metal::all(loop_bound_3 == uint2(0u))) { break; }
        loop_bound_3 -= uint2(loop_bound_3.y == 0u, 1u);
        if (!loop_init_3) {
            int _e42 = j_1;
            j_1 = as_type<int>(as_type<uint>(_e42) + as_type<uint>(1));
        }
        loop_init_3 = false;
        int _e14 = j_1;
        if (_e14 <= n_3) {
        } else {
            break;
        }
        {
            i_3 = naga_neg(n_3);
            uint2 loop_bound_4 = uint2(4294967295u);
            bool loop_init_4 = true;
            while(true) {
                if (metal::all(loop_bound_4 == uint2(0u))) { break; }
                loop_bound_4 -= uint2(loop_bound_4.y == 0u, 1u);
                if (!loop_init_4) {
                    int _e39 = i_3;
                    i_3 = as_type<int>(as_type<uint>(_e39) + as_type<uint>(1));
                }
                loop_init_4 = false;
                int _e18 = i_3;
                if (_e18 <= n_3) {
                } else {
                    break;
                }
                {
                    int _e20 = i_3;
                    int _e22 = j_1;
                    float _e26 = weight(metal::length(metal::float2(static_cast<float>(_e20), static_cast<float>(_e22))), area);
                    if (_e26 > 0.0) {
                        metal::float4 _e29 = sum_2;
                        int _e30 = i_3;
                        int _e31 = j_1;
                        metal::float4 _e34 = texel(as_type<metal::int2>(as_type<metal::uint2>(at_3) + as_type<metal::uint2>(metal::int2(_e30, _e31))), source);
                        sum_2 = _e29 + (_e34 * _e26);
                        float _e37 = total_2;
                        total_2 = _e37 + _e26;
                    }
                }
            }
        }
    }
    metal::float4 _e45 = sum_2;
    float _e46 = total_2;
    return _e45 / metal::float4(_e46);
}

metal::float4 cubic(
    float f
) {
    float two = f * f;
    float three = two * f;
    return metal::float4(((-0.5 * f) + two) - (0.5 * three), (1.0 - (2.5 * two)) + (1.5 * three), ((0.5 * f) + (2.0 * two)) - (1.5 * three), (-0.5 * two) + (0.5 * three));
}

metal::float4 raised(
    metal::float2 pos_1,
    constant Area& area,
    metal::texture2d<float, metal::access::sample> source
) {
    metal::float4 sum_3 = metal::float4(0.0);
    int j_2 = 0;
    metal::float2 _e3 = area.shift;
    float _e7 = area.scale;
    metal::float2 at_4 = ((pos_1 - _e3) / metal::float2(_e7)) - metal::float2(0.5);
    metal::int2 first = as_type<metal::int2>(as_type<metal::uint2>(naga_f2i32(metal::floor(at_4))) - as_type<metal::uint2>(metal::int2(1)));
    metal::float2 f_1 = at_4 - metal::floor(at_4);
    metal::float4 _e21 = cubic(f_1.x);
    metal::float4 _e23 = cubic(f_1.y);
    uint2 loop_bound_5 = uint2(4294967295u);
    bool loop_init_5 = true;
    while(true) {
        if (metal::all(loop_bound_5 == uint2(0u))) { break; }
        loop_bound_5 -= uint2(loop_bound_5.y == 0u, 1u);
        if (!loop_init_5) {
            int _e68 = j_2;
            j_2 = as_type<int>(as_type<uint>(_e68) + as_type<uint>(1));
        }
        loop_init_5 = false;
        int _e29 = j_2;
        if (_e29 < 4) {
        } else {
            break;
        }
        {
            int _e32 = j_2;
            metal::float4 _e36 = texel(as_type<metal::int2>(as_type<metal::uint2>(first) + as_type<metal::uint2>(metal::int2(0, _e32))), source);
            int _e39 = j_2;
            metal::float4 _e43 = texel(as_type<metal::int2>(as_type<metal::uint2>(first) + as_type<metal::uint2>(metal::int2(1, _e39))), source);
            int _e47 = j_2;
            metal::float4 _e51 = texel(as_type<metal::int2>(as_type<metal::uint2>(first) + as_type<metal::uint2>(metal::int2(2, _e47))), source);
            int _e55 = j_2;
            metal::float4 _e59 = texel(as_type<metal::int2>(as_type<metal::uint2>(first) + as_type<metal::uint2>(metal::int2(3, _e55))), source);
            metal::float4 row = (((_e36 * _e21.x) + (_e43 * _e21.y)) + (_e51 * _e21.z)) + (_e59 * _e21.w);
            metal::float4 _e63 = sum_3;
            int _e64 = j_2;
            sum_3 = _e63 + (row * _e23[_e64]);
        }
    }
    float _e72 = sum_3.w;
    float alpha = metal::saturate(_e72);
    metal::float4 _e74 = sum_3;
    return metal::clamp(_e74, metal::float4(0.0), metal::float4(alpha));
}

float luma(
    metal::float4 c
) {
    return metal::dot(c.xyz / metal::float3(c.w), metal::float3(0.2126, 0.7152, 0.0722));
}
uint naga_mod(uint lhs, uint rhs) {
    return lhs % metal::select(rhs, 1u, rhs == 0u);
}

uint naga_div(uint lhs, uint rhs) {
    return lhs / metal::select(rhs, 1u, rhs == 0u);
}


struct area_vertexInput {
};
struct area_vertexOutput {
    metal::float4 member [[position]];
};
vertex area_vertexOutput area_vertex(
  uint vid [[vertex_id]]
) {
    float right = static_cast<float>(naga_mod(vid, 2u));
    float low = static_cast<float>(naga_div(vid, 2u));
    return area_vertexOutput { metal::float4((right * 2.0) - 1.0, 1.0 - (low * 2.0), 0.0, 1.0) };
}


struct area_fragmentInput {
};
struct area_fragmentOutput {
    metal::float4 member_1 [[color(0)]];
};
fragment area_fragmentOutput area_fragment(
  metal::float4 pos [[position]]
, constant Area& area [[buffer(0)]]
, metal::texture2d<float, metal::access::sample> source [[texture(0)]]
, metal::texture2d<float, metal::access::sample> own [[texture(1)]]
) {
    metal::float4 soft = metal::float4(0.0);
    bool local = {};
    bool local_1 = {};
    bool local_2 = {};
    bool local_3 = {};
    metal::int2 at_5 = naga_f2i32(metal::floor(pos.xy));
    float _e6 = area.op;
    int op = naga_f2i32(_e6);
    if (op == OP_HALVE) {
        metal::int2 corner = as_type<metal::int2>(as_type<metal::uint2>(at_5) * as_type<uint>(2));
        metal::float4 _e12 = texel(corner, source);
        metal::float4 _e17 = texel(as_type<metal::int2>(as_type<metal::uint2>(corner) + as_type<metal::uint2>(metal::int2(1, 0))), source);
        metal::float4 _e23 = texel(as_type<metal::int2>(as_type<metal::uint2>(corner) + as_type<metal::uint2>(metal::int2(0, 1))), source);
        metal::float4 _e29 = texel(as_type<metal::int2>(as_type<metal::uint2>(corner) + as_type<metal::uint2>(metal::int2(1, 1))), source);
        return area_fragmentOutput { (((_e12 + _e17) + _e23) + _e29) * 0.25 };
    }
    if (op == OP_DISC) {
        metal::float4 _e35 = disc(at_5, area, source);
        return area_fragmentOutput { _e35 };
    }
    float _e41 = area.scale;
    if (_e41 > 1.5) {
        local = op != OP_LINE;
    } else {
        local = false;
    }
    bool _e49 = local;
    if (_e49) {
        metal::float4 _e51 = raised(pos.xy, area, source);
        soft = _e51;
    } else {
        if (!((op == OP_BLOOM))) {
            local_1 = op == OP_SHADOW;
        } else {
            local_1 = true;
        }
        bool _e60 = local_1;
        if (_e60) {
            metal::float4 _e61 = near(at_5, area, source);
            soft = _e61;
        } else {
            metal::float4 _e62 = line(at_5, area, source);
            soft = _e62;
        }
    }
    if (!((op == OP_LINE))) {
        local_2 = op == OP_RAISE;
    } else {
        local_2 = true;
    }
    bool _e71 = local_2;
    if (_e71) {
        metal::float4 _e72 = soft;
        return area_fragmentOutput { _e72 };
    }
    metal::float4 c_1 = own.read(metal::uint2(at_5), 0);
    switch(op) {
        case 5: {
            if (!((c_1.w <= 0.0))) {
                float _e83 = soft.w;
                local_3 = _e83 <= 0.0;
            } else {
                local_3 = true;
            }
            bool _e87 = local_3;
            if (_e87) {
                return area_fragmentOutput { c_1 };
            }
            float _e90 = area.amount;
            float _e91 = luma(c_1);
            metal::float4 _e92 = soft;
            float _e93 = luma(_e92);
            float more = _e90 * (_e91 - _e93);
            return area_fragmentOutput { metal::float4(metal::saturate((c_1.xyz / metal::float3(c_1.w)) + metal::float3(more)) * c_1.w, c_1.w) };
        }
        case 6: {
            metal::float4 _e107 = soft;
            float _e110 = area.amount;
            metal::float4 glow = _e107 * _e110;
            return area_fragmentOutput { (c_1 + glow) - (c_1 * glow) };
        }
        case 7: {
            float _e118 = soft.w;
            float _e121 = area.amount;
            return area_fragmentOutput { metal::float4(c_1.xyz, c_1.w + ((_e118 * _e121) * (1.0 - c_1.w))) };
        }
        default: {
            return area_fragmentOutput { c_1 };
        }
    }
}
