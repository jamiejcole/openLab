// SPDX-License-Identifier: GPL-3.0-or-later

//! Drawing a stage with Metal: clear to black, then each picture on it as a textured quad.
//! The same draw goes to an output window's drawable or to an offscreen texture a probe reads.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
#[cfg(feature = "test-support")]
use objc2_metal::MTLBlitCommandEncoder;
use objc2_metal::{
    MTLBlendFactor, MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
    MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary, MTLLoadAction, MTLOrigin, MTLPixelFormat,
    MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLScissorRect, MTLSize, MTLStoreAction,
    MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use objc2_metal::{MTLBuffer, MTLResourceOptions, MTLStorageMode};

#[cfg(all(test, feature = "test-support"))]
use openlab_core::VideoGeometry;
use openlab_core::{Quad, RouteScaling, StageId, WarpVertex, quad};

use crate::hap::Variant;
use crate::host::{CuePicture, Guide, Layer, Picture, Placement, WHOLE_DISPLAY, grid_bars};
use openlab_core::stage_link::GridShade;

/// A texture the stage drawing samples.
pub type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

/// How a texture holds its colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Colour {
    /// BGRA premultiplied by its alpha, or opaque.
    #[default]
    Premultiplied,
    /// Colour alone (HAP's DXT1, an RGB format): drawn opaque, whatever alpha the texture
    /// samples (a DXT1 block in its three-colour mode samples one of its colours as
    /// transparent black).
    Opaque,
    /// Colour and straight alpha (HAP Alpha): premultiplied as it is drawn.
    Straight,
    /// HAP Q's scaled YCoCg: Co, Cg and the block's scale in red, green and blue, luma in
    /// alpha; turned into opaque RGB as it is drawn.
    ScaledYCoCg,
}

impl Colour {
    /// The shader's `mode` for it.
    fn mode(self) -> f32 {
        match self {
            Self::Premultiplied => 0.0,
            Self::Straight => 1.0,
            Self::ScaledYCoCg => 2.0,
            Self::Opaque => 3.0,
        }
    }
}

/// The texture format and colour a HAP flavour's frames are drawn from.
pub fn hap_texture(variant: Variant) -> (MTLPixelFormat, Colour) {
    match variant {
        Variant::Hap => (MTLPixelFormat::BC1_RGBA, Colour::Opaque),
        Variant::HapAlpha => (MTLPixelFormat::BC3_RGBA, Colour::Straight),
        Variant::HapQ => (MTLPixelFormat::BC3_RGBA, Colour::ScaledYCoCg),
    }
}

/// Where a cue's picture comes from when a stage is drawn: its texture, pixel size and how the
/// texture holds its colour at the picture's position, or `None` (not drawn; the source has
/// noted why).
pub type Pictures<'a> = dyn FnMut(&CuePicture) -> Option<(Texture, (u32, u32), Colour)> + 'a;

/// One quad: four corners (top left, top right, bottom left, bottom right; normalised device
/// coordinates, homogeneous: a turned picture's corners carry their depth, so the texture is
/// spread over it in perspective and what lies behind the eye is clipped) and the texture
/// coordinates at each, sampled smooth or nearest-neighbour. The
/// colour sampled is made premultiplied RGBA first (`mode`, [`Colour`]): straight alpha is
/// multiplied in, colour alone is made opaque, and HAP Q's scaled YCoCg (the format's published
/// conversion) becomes opaque RGB. The whole colour is then scaled by the opacity and blended "over": a pixel the file
/// leaves transparent stays so.
const SHADER: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct Quad { float4 pos[4]; float2 uv[4]; float opacity; float smooth; float mode; float pad; };
struct V { float4 pos [[position]]; float2 uv; };
vertex V quad_vertex(uint vid [[vertex_id]], constant Quad& q [[buffer(0)]]) {
    V o;
    o.pos = q.pos[vid];
    o.uv = q.uv[vid];
    return o;
}
fragment float4 quad_fragment(V in [[stage_in]], texture2d<float> tex [[texture(0)]],
                              constant Quad& q [[buffer(0)]]) {
    constexpr sampler nearest(filter::nearest, address::clamp_to_edge);
    constexpr sampler linear(filter::linear, address::clamp_to_edge);
    float4 c = q.smooth > 0.5 ? tex.sample(linear, in.uv) : tex.sample(nearest, in.uv);
    if (q.mode > 2.5) {
        c.a = 1.0;
    } else if (q.mode > 1.5) {
        float scale = c.b * (255.0 / 8.0) + 1.0;
        float co = (c.r - 128.0 / 255.0) / scale;
        float cg = (c.g - 128.0 / 255.0) / scale;
        float y = c.a;
        c = float4(saturate(float3(y + co - cg, y + cg, y - co - cg)), 1.0);
    } else if (q.mode > 0.5) {
        c.rgb *= c.a;
    }
    return c * q.opacity;
}
struct MeshV { float4 pos; float2 uv; float2 pad; };
vertex V mesh_vertex(uint vid [[vertex_id]], const device MeshV* v [[buffer(0)]]) {
    V o;
    o.pos = v[vid].pos;
    o.uv = v[vid].uv;
    return o;
}
fragment float4 mesh_fragment(V in [[stage_in]], texture2d<float> tex [[texture(0)]]) {
    constexpr sampler linear(filter::linear, address::clamp_to_edge);
    return tex.sample(linear, in.uv);
}

// A region with edge blends or its stage's mask: drawn as a warped region is (unwarped into a
// texture, then through its triangles, two for an unwarped one), each texel scaled by the
// region's blend share at its stage point and the mask's grey there. The blend is
// `openlab_core::blend_factor`'s maths. `region` is the region in stage pixels (x, y, w, h).
struct Blend { float4 edges[16]; float4 widths[16]; float4 autos[4]; float4 region; float2 stage;
               float count; float own; float gamma; float blended; float2 pad; };
static float side(float d, float w) { return w > 0.0 ? clamp(d / w, 0.0, 1.0) : 1.0; }
static bool covers(float4 e, float2 p) { return p.x >= e.x && p.x <= e.z && p.y >= e.y && p.y <= e.w; }
static bool is_auto(constant Blend& b, int i) { return b.autos[i / 4][i % 4] > 0.5; }
static bool blends(constant Blend& b, int i) { return any(b.widths[i] > 0.0); }
static float ramp(float4 e, float4 w, float2 p) {
    if (!covers(e, p)) { return 0.0; }
    return side(p.y - e.y, w.x) * side(p.x - e.x, w.y) * side(e.z - p.x, w.z) * side(e.w - p.y, w.w);
}
// How far `p` is, across `depth`, from the part of `e`'s side `s` that `o` reaches past
// (`crossed` in the blend maths); 1 where `o` does not cross that side.
static float crossed(float4 e, float4 o, int s, float2 p) {
    float lx = max(e.x, o.x), hx = min(e.z, o.z), ly = max(e.y, o.y), hy = min(e.w, o.w);
    float2 a, z; float depth;
    if (s == 0 && o.y < e.y && e.y < o.w) { a = float2(lx, e.y); z = float2(hx, e.y); depth = min(e.w, o.w) - e.y; }
    else if (s == 1 && o.x < e.x && e.x < o.z) { a = float2(e.x, ly); z = float2(e.x, hy); depth = min(e.z, o.z) - e.x; }
    else if (s == 2 && o.x < e.z && e.z < o.z) { a = float2(e.z, ly); z = float2(e.z, hy); depth = e.z - max(e.x, o.x); }
    else if (s == 3 && o.y < e.w && e.w < o.w) { a = float2(lx, e.w); z = float2(hx, e.w); depth = e.w - max(e.y, o.y); }
    else { return 1.0; }
    if ((z.x - a.x) + (z.y - a.y) <= 0.0 || depth <= 0.0) { return 1.0; }
    float2 d = max(max(a - p, p - z), float2(0.0));
    return clamp(length(d) / depth, 0.0, 1.0);
}
static float weight(constant Blend& b, int i, float2 p) {
    if (!is_auto(b, i)) { return ramp(b.edges[i], b.widths[i], p); }
    if (!covers(b.edges[i], p)) { return 0.0; }
    float w = 1.0;
    for (int j = 0; j < int(b.count) && j < 16; j++) {
        if (j == i || !blends(b, j)) { continue; }
        for (int s = 0; s < 4; s++) { w = min(w, crossed(b.edges[i], b.edges[j], s, p)); }
    }
    return w;
}
fragment float4 effect_fragment(V in [[stage_in]], texture2d<float> tex [[texture(0)]],
                                texture2d<float> mask [[texture(1)]],
                                constant Blend& b [[buffer(1)]]) {
    constexpr sampler linear(filter::linear, address::clamp_to_edge);
    float4 c = tex.sample(linear, in.uv);
    float2 p = b.region.xy + in.uv * b.region.zw;
    float f = 1.0;
    int own = int(b.own);
    if (b.blended > 0.5) {
        float share;
        if (!covers(b.edges[own], p)) {
            share = 0.0;
        } else {
            float mine = weight(b, own, p);
            float sum = 0.0;
            bool others = false;
            for (int i = 0; i < int(b.count) && i < 16; i++) {
                if (i != own && blends(b, i) && covers(b.edges[i], p)) {
                    others = true;
                    sum += weight(b, i, p);
                }
            }
            share = others ? (mine + sum > 0.0 ? mine / (mine + sum) : 0.0)
                           : (is_auto(b, own) ? 1.0 : mine);
        }
        f = pow(share, b.gamma);
    }
    float m = mask.sample(linear, p / b.stage).r;
    return c * (f * m);
}
"#;

/// The bytes of the shader's `Quad`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct QuadBytes {
    pos: [[f32; 4]; 4],
    uv: [[f32; 2]; 4],
    opacity: f32,
    smooth: f32,
    mode: f32,
    pad: f32,
}

impl QuadBytes {
    /// `quad` (stage pixels from the top left, y down: top left, top right, bottom left, bottom
    /// right) placed on a target of `target` pixels by `place`.
    fn placed(
        quad: &Quad,
        place: &Placement,
        target: (u32, u32),
        opacity: f32,
        smooth: bool,
        colour: Colour,
    ) -> Self {
        let ndc = |point: [f64; 2]| {
            let [x, y] = place.map(target, point);
            [(x * 2.0 - 1.0) as f32, (1.0 - y * 2.0) as f32]
        };
        let [u0, v0, u1, v1] = quad.uv.map(|v| v as f32);
        let mut pos = [[0.0; 4]; 4];
        for (p, (corner, w)) in pos.iter_mut().zip(quad.corners.iter().zip(quad.w)) {
            let [x, y] = ndc(*corner);
            let w = w as f32;
            *p = [x * w, y * w, 0.0, w];
        }
        Self {
            pos,
            uv: [[u0, v0], [u1, v0], [u0, v1], [u1, v1]],
            opacity,
            smooth: if smooth { 1.0 } else { 0.0 },
            mode: colour.mode(),
            pad: 0.0,
        }
    }
}

/// The bytes of the shader's `MeshV`: one corner of a warped region's triangle.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct MeshBytes {
    pos: [f32; 4],
    uv: [f32; 2],
    pad: [f32; 2],
}

/// The bytes of the shader's `Blend`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct BlendBytes {
    edges: [[f32; 4]; 16],
    widths: [[f32; 4]; 16],
    /// 1 where that region's blend is automatic, four regions to a vector.
    autos: [[f32; 4]; 4],
    region: [f32; 4],
    stage: [f32; 2],
    count: f32,
    own: f32,
    gamma: f32,
    blended: f32,
    pad: [f32; 2],
}

impl BlendBytes {
    fn of(layer: &Layer) -> Self {
        let mut out = Self {
            edges: [[0.0; 4]; 16],
            widths: [[0.0; 4]; 16],
            autos: [[0.0; 4]; 4],
            region: layer.place.region.map(|v| v as f32),
            stage: [layer.width.max(1) as f32, layer.height.max(1) as f32],
            count: 0.0,
            own: 0.0,
            gamma: 1.0,
            blended: 0.0,
            pad: [0.0; 2],
        };
        if let Some(b) = &layer.blend {
            let n = b.rects.len().min(16);
            for (i, r) in b.rects.iter().take(n).enumerate() {
                if let (Some(e), Some(w)) = (out.edges.get_mut(i), out.widths.get_mut(i)) {
                    *e = r.edges.map(|v| v as f32);
                    *w = r.widths.map(|v| v as f32);
                }
                if let Some(a) = out.autos.get_mut(i / 4).and_then(|v| v.get_mut(i % 4)) {
                    *a = if r.auto { 1.0 } else { 0.0 };
                }
            }
            out.count = n as f32;
            out.own = b.own.min(15) as f32;
            out.gamma = b.gamma as f32;
            out.blended = 1.0;
        }
        out
    }
}

/// Masks kept as textures, by generation.
const MAX_MASK_TEXTURES: usize = 16;

/// The two triangles of an unwarped region (route fractions), drawn as a mesh when the region
/// is blended or masked.
const WHOLE_REGION: [WarpVertex; 6] = {
    const fn v(u: f64, v: f64) -> WarpVertex {
        WarpVertex {
            uv: [u, v],
            at: [u, v],
            q: 1.0,
        }
    }
    [
        v(0.0, 0.0),
        v(1.0, 0.0),
        v(0.0, 1.0),
        v(1.0, 0.0),
        v(1.0, 1.0),
        v(0.0, 1.0),
    ]
};

/// One thing a render pass draws, in order.
enum Item {
    /// A quad of a texture, cut to a scissor.
    Quad(QuadBytes, Texture, MTLScissorRect),
    /// A warped region: what it shows drawn unwarped into `texture`, then drawn through the
    /// `count` corners (triangles) in `buffer`, cut to a scissor.
    Mesh {
        buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
        count: usize,
        texture: Texture,
        clip: MTLScissorRect,
        /// Its blend and its stage's mask (`effect_fragment`); `None`: drawn as it is.
        effect: Option<(Box<BlendBytes>, Texture)>,
    },
}

/// The largest side of the texture a warped region is drawn into before it is warped.
const MAX_WARP_TARGET_SIDE: u32 = 8192;
/// Most pixels the textures of one draw's warped regions hold together (128 MiB): past it every
/// one of them is drawn smaller, so many warped regions on one display never take more.
const MAX_WARP_DRAW_PIXELS: u64 = 1 << 25;
/// Most pixels of warp textures kept between draws, every display's together (256 MiB): past
/// it the oldest not used by the draw going on are dropped.
const MAX_WARP_KEPT_PIXELS: u64 = 1 << 26;

/// The pixel size a warped region is drawn at before it is warped: the region's own pixels, or
/// fewer where its route lands smaller on a target of `size` (turned back to the route's own
/// way up), at most [`MAX_WARP_TARGET_SIDE`] a side.
fn warp_target_size(place: &Placement, (w, h): (u32, u32)) -> (u32, u32) {
    let [l, t, r, b] = place.dest((w, h));
    let (across, down) = ((r - l) * f64::from(w), (b - t) * f64::from(h));
    let (across, down) = if matches!(place.rotation, 90 | 270) {
        (down, across)
    } else {
        (across, down)
    };
    let side = |lands: f64, own: u32| {
        lands
            .round()
            .clamp(1.0, f64::from(own.clamp(1, MAX_WARP_TARGET_SIDE))) as u32
    };
    (side(across, place.region[2]), side(down, place.region[3]))
}

/// `sizes` (one draw's warp textures) each made smaller in the same proportion when together
/// they hold more than [`MAX_WARP_DRAW_PIXELS`].
fn fit_warp_targets(sizes: &mut [(u32, u32)]) {
    let total: u64 = sizes.iter().map(|&(w, h)| pixels(w, h)).sum();
    if total <= MAX_WARP_DRAW_PIXELS {
        return;
    }
    let scale = (MAX_WARP_DRAW_PIXELS as f64 / total as f64).sqrt();
    for (w, h) in sizes.iter_mut() {
        *w = ((f64::from(*w) * scale).floor() as u32).max(1);
        *h = ((f64::from(*h) * scale).floor() as u32).max(1);
    }
}

fn pixels(w: u32, h: u32) -> u64 {
    u64::from(w) * u64::from(h)
}

/// Which kept warp texture to drop (the oldest not `used` by the draw going on) while those
/// `kept` hold more than [`MAX_WARP_KEPT_PIXELS`]; `None` when they fit.
fn spare_warp_target(kept: &[(u32, u32)], used: &[usize]) -> Option<usize> {
    let total: u64 = kept.iter().map(|&(w, h)| pixels(w, h)).sum();
    if total <= MAX_WARP_KEPT_PIXELS {
        return None;
    }
    (0..kept.len()).find(|i| !used.contains(i))
}

/// A warped region's triangles placed on a target of `size` by `place`, in normalised device
/// coordinates; a Perspective cell's weight `q` goes in as `w = 1 / q`, so the texture is read
/// in the cell's true perspective.
fn mesh_bytes(mesh: &[WarpVertex], place: &Placement, size: (u32, u32)) -> Vec<MeshBytes> {
    mesh.iter()
        .map(|v| {
            let [x, y] = place.map_route(size, v.at);
            let (x, y) = ((x * 2.0 - 1.0) as f32, (1.0 - y * 2.0) as f32);
            let w = if v.q.is_finite() && v.q > 1e-6 {
                (1.0 / v.q) as f32
            } else {
                1.0
            };
            MeshBytes {
                pos: [x * w, y * w, 0.0, w],
                uv: [v.uv[0] as f32, v.uv[1] as f32],
                pad: [0.0; 2],
            }
        })
        .collect()
}

/// Where `place`'s region lands on its part of the display, in normalised device coordinates:
/// `Placement::dest` (past the target where the scaling overhangs it) cut at the part's edges (a scissor never lets a route drawn on one part of a
/// splitter's display onto its neighbour's).
fn lands_ndc(place: &Placement, target: (u32, u32)) -> [f32; 4] {
    ndc(place.lands(target))
}

fn ndc([l, t, r, b]: [f64; 4]) -> [f32; 4] {
    [
        (l * 2.0 - 1.0) as f32,
        (1.0 - b * 2.0) as f32,
        (r * 2.0 - 1.0) as f32,
        (1.0 - t * 2.0) as f32,
    ]
}

/// The pixels of a target of `size` that `ndc` (normalised device coordinates) covers, as a
/// scissor rect: a region's pictures never draw outside where the region lands.
fn scissor(ndc: [f32; 4], (w, h): (u32, u32)) -> MTLScissorRect {
    let (w, h) = (f64::from(w), f64::from(h));
    let px = |v: f32, side: f64| ((f64::from(v) + 1.0) / 2.0 * side).round().clamp(0.0, side);
    let (x0, x1) = (px(ndc[0], w), px(ndc[2], w));
    // Device y is up; the scissor's rows count down from the top.
    let (y0, y1) = (h - px(ndc[3], h), h - px(ndc[1], h));
    MTLScissorRect {
        x: x0 as usize,
        y: y0 as usize,
        width: (x1 - x0).max(0.0) as usize,
        height: (y1 - y0).max(0.0) as usize,
    }
}

/// The largest offscreen probe target, in pixels a side.
#[cfg(feature = "test-support")]
const MAX_PROBE_SIDE: u32 = 1024;

/// Test cards kept, by frame number.
#[cfg(feature = "test-support")]
const MAX_CARDS: usize = 8;

/// Guide colours and names kept: as many as a workspace has routes, so every guide up at once
/// is drawn from what was made for it, not made again each frame.
const MAX_GUIDE_TEXTURES: usize = openlab_core::MAX_ROUTES;

/// A guide's name as drawn: its text, colour and height in pixels.
type LabelKey = (String, [u8; 3], u32);

pub struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// Draws a warped region's triangles from the texture it was drawn into.
    mesh_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// Draws a blended or masked region's triangles (`effect_fragment`).
    effect_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// One white grey pixel: the mask of a stage without one.
    unmasked: Texture,
    /// Each stage's mask drawn lately, by its generation, oldest first.
    masks: Vec<(StageId, u64, Texture)>,
    /// Textures warped regions were drawn into lately, with their sizes, oldest first (at most
    /// [`MAX_WARP_KEPT_PIXELS`] together, past those one draw uses).
    warp_targets: Vec<((u32, u32), Texture)>,
    /// One black pixel: a stage keeping black is a black quad over what is below it.
    black: Retained<ProtocolObject<dyn MTLTexture>>,
    /// Test cards drawn lately, by frame number.
    #[cfg(feature = "test-support")]
    cards: Vec<(u16, Retained<ProtocolObject<dyn MTLTexture>>)>,
    /// One pixel of each guide colour drawn lately, oldest first.
    solids: Vec<([u8; 3], Texture)>,
    /// Guide names drawn lately, oldest first, with their size in pixels.
    labels: Vec<(LabelKey, Texture, (u32, u32))>,
}

impl Gpu {
    /// The system's Metal device with the stage pipeline built.
    pub fn new() -> Result<Self, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("this computer has no Metal device")?;
        let queue = device
            .newCommandQueue()
            .ok_or("could not create a Metal command queue")?;
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
            .map_err(|e| format!("could not build the stage shader: {e}"))?;
        let function = |name: &str| {
            library
                .newFunctionWithName(&NSString::from_str(name))
                .ok_or_else(|| format!("stage shader has no {name}"))
        };
        let pipeline = |vertex: &str, fragment: &str| {
            let desc = MTLRenderPipelineDescriptor::new();
            let vertex = function(vertex)?;
            let fragment = function(fragment)?;
            desc.setVertexFunction(Some(&vertex));
            desc.setFragmentFunction(Some(&fragment));
            // SAFETY: colour attachment 0 always exists on a pipeline descriptor.
            let attachment = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
            attachment.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
            // Premultiplied "over": the shader has scaled the whole colour by the opacity.
            attachment.setBlendingEnabled(true);
            attachment.setSourceRGBBlendFactor(MTLBlendFactor::One);
            attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
            attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            device
                .newRenderPipelineStateWithDescriptor_error(&desc)
                .map_err(|e| format!("could not build the stage pipeline: {e}"))
        };
        let quads = pipeline("quad_vertex", "quad_fragment")?;
        let mesh_pipeline = pipeline("mesh_vertex", "mesh_fragment")?;
        let effect_pipeline = pipeline("mesh_vertex", "effect_fragment")?;
        let unmasked = grey_texture(&device, 1, 1, &[255])?;
        let black = texture(&device, 1, 1, &mut [0, 0, 0, 255])?;
        Ok(Self {
            device,
            queue,
            pipeline: quads,
            mesh_pipeline,
            effect_pipeline,
            unmasked,
            masks: Vec::new(),
            warp_targets: Vec::new(),
            black,
            #[cfg(feature = "test-support")]
            cards: Vec::new(),
            solids: Vec::new(),
            labels: Vec::new(),
        })
    }

    pub fn device(&self) -> &ProtocolObject<dyn MTLDevice> {
        &self.device
    }

    /// The device, held apart from `self` (drawing borrows `self`).
    pub fn device_owned(&self) -> Retained<ProtocolObject<dyn MTLDevice>> {
        self.device.clone()
    }

    /// Encodes a clear to black and then `layers` (bottom first) into `target`, each stage's
    /// part placed by the layer's placement (its region filling its route, turned and scaled),
    /// and on each its cues' pictures (bottom first), each placed by its geometry, clipped to
    /// where the region lands, at its opacity; then `guides` over all of it, each placed as its
    /// route's whole raster. With `see_through` the clear is transparent instead of black (a
    /// window that shows only guides lets what is behind it show between the lines).
    pub fn draw(
        &mut self,
        target: &ProtocolObject<dyn MTLTexture>,
        layers: &[Layer],
        guides: &[Guide],
        see_through: bool,
        pictures: &mut Pictures<'_>,
    ) -> Result<Retained<ProtocolObject<dyn MTLCommandBuffer>>, String> {
        let size = (
            u32::try_from(target.width()).unwrap_or(u32::MAX),
            u32::try_from(target.height()).unwrap_or(u32::MAX),
        );
        let mut items = Vec::with_capacity(layers.len());
        // Warped, blended or masked regions: each drawn unwarped into its own texture first (one
        // pass each), every one of them counted in the draw's texture bound.
        let mut passes: Vec<(Texture, Vec<Item>)> = Vec::new();
        let mut used: Vec<usize> = Vec::new();
        let own_pass = |l: &&Layer| {
            l.warp.as_deref().is_some_and(|m| !m.is_empty())
                || l.blend.is_some()
                || l.mask.is_some()
        };
        let mut sizes: Vec<(u32, u32)> = (layers.iter().filter(own_pass))
            .map(|l| warp_target_size(&l.place, size))
            .collect();
        fit_warp_targets(&mut sizes);
        let mut sizes = sizes.into_iter();
        for layer in layers {
            let place = &layer.place;
            let clip = scissor(lands_ndc(place, size), size);
            let effect = layer.blend.is_some() || layer.mask.is_some();
            let mesh = match layer.warp.as_deref().filter(|m| !m.is_empty()) {
                Some(mesh) => mesh,
                None if effect => &WHOLE_REGION[..],
                None => {
                    self.layer_items(layer, place, size, clip, pictures, &mut items)?;
                    continue;
                }
            };
            let inner_size = sizes
                .next()
                .ok_or("a warped, blended or masked layer without its texture size")?;
            // The region filling the texture, not turned or mirrored: the turn, the mirror and
            // the scaling are the triangles' (placed by `place` below).
            let inner = Placement {
                region: place.region,
                route: inner_size,
                rotation: 0,
                scaling: RouteScaling::Stretch,
                mirror: false,
                screen: None,
                part: WHOLE_DISPLAY,
            };
            let whole = MTLScissorRect {
                x: 0,
                y: 0,
                width: inner_size.0 as usize,
                height: inner_size.1 as usize,
            };
            let mut inside = Vec::new();
            self.layer_items(layer, &inner, inner_size, whole, pictures, &mut inside)?;
            if let Some(shade) = layer.grid {
                self.grid_items(layer, shade, &inner, inner_size, whole, &mut inside)?;
            }
            let texture = self.warp_target(inner_size, &mut used)?;
            let corners = mesh_bytes(mesh, place, size);
            let bytes = NonNull::new(corners.as_ptr().cast_mut().cast::<c_void>())
                .ok_or("no warp corners")?;
            // SAFETY: `corners` is `MeshBytes`, plain `repr(C)` floats laid out as the shader's
            // `MeshV` (32 bytes: a float4 and two float2), alive for the call; Metal copies the
            // bytes into the new buffer before returning.
            let buffer = unsafe {
                self.device.newBufferWithBytes_length_options(
                    bytes,
                    size_of_val(corners.as_slice()),
                    MTLResourceOptions::StorageModeShared,
                )
            }
            .ok_or("could not create a warp buffer")?;
            let effect = if effect {
                let mask = match &layer.mask {
                    Some(m) => self.mask_texture(layer.stage, m)?,
                    None => self.unmasked.clone(),
                };
                Some((Box::new(BlendBytes::of(layer)), mask))
            } else {
                None
            };
            items.push(Item::Mesh {
                buffer,
                count: corners.len(),
                texture: texture.clone(),
                clip,
                effect,
            });
            passes.push((texture, inside));
        }
        for layer in layers {
            let Some(shade) = layer.grid else { continue };
            // Drawn inside its own texture with the region (warped, blended or masked).
            if layer.warp.as_deref().is_some_and(|m| !m.is_empty())
                || layer.blend.is_some()
                || layer.mask.is_some()
            {
                continue;
            }
            let place = &layer.place;
            let clip = scissor(lands_ndc(place, size), size);
            self.grid_items(layer, shade, place, size, clip, &mut items)?;
        }
        for guide in guides {
            self.guide_quads(guide, size, &mut items)?;
        }
        let cb = self
            .queue
            .commandBuffer()
            .ok_or("could not create a Metal command buffer")?;
        for (texture, inside) in &passes {
            self.encode(&cb, texture, true, inside)?;
        }
        self.encode(&cb, target, see_through, &items)?;
        Ok(cb)
    }

    /// Encodes a pass into `target`: a clear to black (transparent when `clear`), then `items`.
    fn encode(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        target: &ProtocolObject<dyn MTLTexture>,
        clear: bool,
        items: &[Item],
    ) -> Result<(), String> {
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: colour attachment 0 always exists on a render pass descriptor.
        let a = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        a.setTexture(Some(target));
        a.setLoadAction(MTLLoadAction::Clear);
        a.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: if clear { 0.0 } else { 1.0 },
        });
        a.setStoreAction(MTLStoreAction::Store);
        let enc = cb
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or("could not create a Metal render encoder")?;
        // Which pipeline is set: 0 quads, 1 meshes, 2 meshes with an effect.
        let mut set = 0;
        enc.setRenderPipelineState(&self.pipeline);
        for item in items {
            match item {
                Item::Quad(quad, texture, clip) => {
                    if clip.width == 0 || clip.height == 0 {
                        continue;
                    }
                    if set != 0 {
                        enc.setRenderPipelineState(&self.pipeline);
                        set = 0;
                    }
                    let bytes = NonNull::from(quad).cast::<c_void>();
                    // SAFETY: `quad` is `QuadBytes`, plain `repr(C)` floats laid out as the
                    // shader's `Quad` (112 bytes: four float4, four float2, four floats), alive
                    // for the call (Metal copies inline bytes); texture index 0 is the shader's
                    // `tex`; a strip of 4 vertices is the shader's quad; the scissor rect lies
                    // within the target (`scissor` clamps it).
                    unsafe {
                        enc.setScissorRect(*clip);
                        enc.setVertexBytes_length_atIndex(bytes, size_of::<QuadBytes>(), 0);
                        enc.setFragmentBytes_length_atIndex(bytes, size_of::<QuadBytes>(), 0);
                        enc.setFragmentTexture_atIndex(Some(texture), 0);
                        enc.drawPrimitives_vertexStart_vertexCount(
                            MTLPrimitiveType::TriangleStrip,
                            0,
                            4,
                        );
                    }
                }
                Item::Mesh {
                    buffer,
                    count,
                    texture,
                    clip,
                    effect,
                } => {
                    if clip.width == 0 || clip.height == 0 || *count == 0 {
                        continue;
                    }
                    let want = if effect.is_some() { 2 } else { 1 };
                    if set != want {
                        enc.setRenderPipelineState(if want == 2 {
                            &self.effect_pipeline
                        } else {
                            &self.mesh_pipeline
                        });
                        set = want;
                    }
                    if let Some((blend, mask)) = effect {
                        let bytes = NonNull::from(&**blend).cast::<c_void>();
                        // SAFETY: `blend` is `BlendBytes`, plain `repr(C)` floats laid out as
                        // the shader's `Blend` (560 bytes: 33 float4, two float2, four floats),
                        // alive for the call (Metal copies inline bytes); buffer 1 is the
                        // shader's `Blend`, texture 1 its `mask`.
                        unsafe {
                            enc.setFragmentBytes_length_atIndex(bytes, size_of::<BlendBytes>(), 1);
                            enc.setFragmentTexture_atIndex(Some(mask), 1);
                        }
                    }
                    // SAFETY: `buffer` holds `count` `MeshBytes` (the shader's `MeshV`), made
                    // from them just before; texture index 0 is the shader's `tex`; the
                    // scissor lies within the target (`scissor` clamps it); a triangle list of
                    // `count` vertices (a multiple of three) reads only those.
                    unsafe {
                        enc.setScissorRect(*clip);
                        enc.setVertexBuffer_offset_atIndex(Some(buffer), 0, 0);
                        enc.setFragmentTexture_atIndex(Some(texture), 0);
                        enc.drawPrimitives_vertexStart_vertexCount(
                            MTLPrimitiveType::Triangle,
                            0,
                            *count,
                        );
                    }
                }
            }
        }
        enc.endEncoding();
        Ok(())
    }

    /// `mask` as a texture, made once per generation.
    fn mask_texture(
        &mut self,
        stage: StageId,
        mask: &crate::mask::Mask,
    ) -> Result<Texture, String> {
        if let Some((_, _, t)) =
            (self.masks.iter()).find(|(s, g, _)| *s == stage && *g == mask.generation)
        {
            return Ok(t.clone());
        }
        let t = grey_texture(
            &self.device,
            mask.width as usize,
            mask.height as usize,
            &mask.pixels,
        )?;
        // A stage's older mask is used no more.
        self.masks.retain(|(s, _, _)| *s != stage);
        if self.masks.len() >= MAX_MASK_TEXTURES {
            self.masks.remove(0);
        }
        self.masks.push((stage, mask.generation, t.clone()));
        Ok(t)
    }

    /// A texture of `size` to draw a warped region into, one not yet `used` by this draw: kept
    /// from an earlier frame if one of that size is, else made (the oldest not used dropped while
    /// those kept hold more than [`MAX_WARP_KEPT_PIXELS`]).
    fn warp_target(&mut self, size: (u32, u32), used: &mut Vec<usize>) -> Result<Texture, String> {
        if let Some(at) = (self.warp_targets.iter().enumerate())
            .position(|(i, (s, _))| *s == size && !used.contains(&i))
            && let Some((_, t)) = self.warp_targets.get(at)
        {
            used.push(at);
            return Ok(t.clone());
        }
        // SAFETY: a plain 2D descriptor; `warp_target_size` keeps the size within Metal's
        // limits.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                size.0 as usize,
                size.1 as usize,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Private);
        let t = self
            .device
            .newTextureWithDescriptor(&desc)
            .ok_or("could not create a warp texture")?;
        self.warp_targets.push((size, t.clone()));
        used.push(self.warp_targets.len() - 1);
        let mut kept: Vec<(u32, u32)> = self.warp_targets.iter().map(|(s, _)| *s).collect();
        while let Some(at) = spare_warp_target(&kept, used) {
            // A texture a command buffer in flight still draws stays alive in it.
            self.warp_targets.remove(at);
            kept.remove(at);
            for i in used.iter_mut() {
                if *i > at {
                    *i -= 1;
                }
            }
        }
        Ok(t)
    }

    /// What `layer` shows behind and in its cues' pictures, placed by `place` on a target of
    /// `size`, cut to `clip`: its picture (black, or the test card), then each cue's picture.
    fn layer_items(
        &mut self,
        layer: &Layer,
        place: &Placement,
        size: (u32, u32),
        clip: MTLScissorRect,
        pictures: &mut Pictures<'_>,
        items: &mut Vec<Item>,
    ) -> Result<(), String> {
        let (w, h) = (f64::from(layer.width), f64::from(layer.height));
        let whole = Quad::flat(
            [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]],
            [0.0, 0.0, 1.0, 1.0],
        );
        items.push(Item::Quad(
            QuadBytes::placed(&whole, place, size, 1.0, false, Colour::Premultiplied),
            self.texture_for(layer.picture)?,
            clip,
        ));
        for cue in &layer.cues {
            let Some((texture, picture, colour)) = pictures(cue) else {
                continue;
            };
            let g = &cue.geometry;
            let Some(quad) = quad(g, picture, (layer.width, layer.height)) else {
                continue;
            };
            let opacity = (cue.opacity * g.opacity as f32).clamp(0.0, 1.0);
            items.push(Item::Quad(
                QuadBytes::placed(&quad, place, size, opacity, g.smooth, colour),
                texture,
                clip,
            ));
        }
        Ok(())
    }

    /// `layer`'s grid in `shade`, placed by `place` on a target of `size`, cut to `clip`.
    fn grid_items(
        &mut self,
        layer: &Layer,
        shade: GridShade,
        place: &Placement,
        size: (u32, u32),
        clip: MTLScissorRect,
        items: &mut Vec<Item>,
    ) -> Result<(), String> {
        let solid = self.solid(match shade {
            GridShade::Dark => [255, 255, 255],
            GridShade::Light => [0, 0, 0],
        })?;
        for corners in grid_bars((layer.width, layer.height), place.region) {
            let bar = Quad::flat(corners, [0.0, 0.0, 1.0, 1.0]);
            items.push(Item::Quad(
                QuadBytes::placed(&bar, place, size, 1.0, false, Colour::Premultiplied),
                solid.clone(),
                clip,
            ));
        }
        Ok(())
    }

    /// `guide`'s lines and name on a target of `size` pixels, added to `quads`. A name that
    /// cannot be drawn leaves the lines (one log line from the caller's failure would repeat
    /// every frame, so it is simply not drawn).
    fn guide_quads(
        &mut self,
        guide: &Guide,
        size: (u32, u32),
        quads: &mut Vec<Item>,
    ) -> Result<(), String> {
        let place = &guide.place;
        let clip = scissor(lands_ndc(place, size), size);
        let solid = self.solid(guide.colour)?;
        for corners in guide.quads(size) {
            let bar = Quad::flat(corners, [0.0, 0.0, 1.0, 1.0]);
            quads.push(Item::Quad(
                QuadBytes::placed(&bar, place, size, 1.0, false, Colour::Premultiplied),
                solid.clone(),
                clip,
            ));
        }
        if let Some((texture, drawn)) = self.label(guide, size) {
            let name = Quad::flat(guide.label_quad(size, drawn), [0.0, 0.0, 1.0, 1.0]);
            quads.push(Item::Quad(
                QuadBytes::placed(&name, place, size, 1.0, true, Colour::Premultiplied),
                texture,
                clip,
            ));
        }
        Ok(())
    }

    /// One pixel of `colour`, opaque.
    fn solid(&mut self, colour: [u8; 3]) -> Result<Texture, String> {
        if let Some((_, t)) = self.solids.iter().find(|(c, _)| *c == colour) {
            return Ok(t.clone());
        }
        let [r, g, b] = colour;
        let t = texture(&self.device, 1, 1, &mut [b, g, r, 255])?;
        if self.solids.len() >= MAX_GUIDE_TEXTURES {
            self.solids.remove(0);
        }
        self.solids.push((colour, t.clone()));
        Ok(t)
    }

    /// `guide`'s name drawn at its height on a target of `size`, and its size in pixels; `None`
    /// when it cannot be drawn.
    fn label(&mut self, guide: &Guide, size: (u32, u32)) -> Option<(Texture, (u32, u32))> {
        let key = (guide.name.clone(), guide.colour, guide.label_height(size));
        if let Some((_, t, drawn)) = self.labels.iter().find(|(k, ..)| *k == key) {
            return Some((t.clone(), *drawn));
        }
        let (drawn, mut px) = super::label::label(&key.0, key.2, key.1).ok()?;
        let t = texture(&self.device, drawn.0 as usize, drawn.1 as usize, &mut px).ok()?;
        if self.labels.len() >= MAX_GUIDE_TEXTURES {
            self.labels.remove(0);
        }
        self.labels.push((key, t.clone(), drawn));
        Some((t, drawn))
    }

    /// The texture `picture` is drawn from.
    fn texture_for(
        &mut self,
        picture: Picture,
    ) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, String> {
        match picture {
            Picture::Black => Ok(self.black.clone()),
            #[cfg(feature = "test-support")]
            Picture::TestCard(frame) => {
                if let Some((_, t)) = self.cards.iter().find(|(f, _)| *f == frame) {
                    return Ok(t.clone());
                }
                let mut px = crate::card::pixels(frame);
                // The card is RGBA; the texture is BGRA (the drawable's format).
                for p in px.as_chunks_mut::<4>().0 {
                    p.swap(0, 2);
                }
                let t = texture(
                    &self.device,
                    crate::card::WIDTH,
                    crate::card::HEIGHT,
                    &mut px,
                )?;
                if self.cards.len() >= MAX_CARDS {
                    self.cards.remove(0);
                }
                self.cards.push((frame, t.clone()));
                Ok(t)
            }
        }
    }

    /// Draws `layers` offscreen on a target of `size` (scaled down to at most
    /// [`MAX_PROBE_SIDE`] a side) and reads the colour (RGBA) at `points` (fractions of the
    /// target from the top left). Waits for the GPU: tests only.
    #[cfg(feature = "test-support")]
    pub fn probe(
        &mut self,
        size: (u32, u32),
        layers: &[Layer],
        guides: &[Guide],
        points: &[[f32; 2]],
        pictures: &mut Pictures<'_>,
    ) -> Result<Vec<[u8; 4]>, String> {
        self.probe_clear(size, layers, guides, false, points, pictures)
    }

    /// [`Gpu::probe`] with the clear transparent when `see_through` (as a window of guides only
    /// is drawn).
    #[cfg(feature = "test-support")]
    pub fn probe_clear(
        &mut self,
        size: (u32, u32),
        layers: &[Layer],
        guides: &[Guide],
        see_through: bool,
        points: &[[f32; 2]],
        pictures: &mut Pictures<'_>,
    ) -> Result<Vec<[u8; 4]>, String> {
        let (w, h) = probe_size(size);
        // SAFETY: a plain 2D descriptor within Metal's size limits (probe_size caps it).
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                w,
                h,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::RenderTarget);
        desc.setStorageMode(MTLStorageMode::Private);
        let target = self
            .device
            .newTextureWithDescriptor(&desc)
            .ok_or("could not create the probe target")?;
        let bytes = w * h * 4;
        let buffer = self
            .device
            .newBufferWithLength_options(bytes, MTLResourceOptions::StorageModeShared)
            .ok_or("could not create the probe buffer")?;
        let cb = self.draw(&target, layers, guides, see_through, pictures)?;
        let blit = cb
            .blitCommandEncoder()
            .ok_or("could not create a Metal blit encoder")?;
        // SAFETY: copies the whole w x h BGRA target into a buffer of exactly w*h*4 bytes,
        // rows of w*4 bytes.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                &target,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize { width: w, height: h, depth: 1 },
                &buffer,
                0,
                w * 4,
                bytes,
            );
        }
        blit.endEncoding();
        cb.commit();
        cb.waitUntilCompleted();
        if let Some(e) = cb.error() {
            return Err(format!("the GPU failed the probe: {e}"));
        }
        // SAFETY: a shared buffer of `bytes` bytes the finished command buffer wrote; nothing
        // else writes it while this slice lives.
        let px =
            unsafe { std::slice::from_raw_parts(buffer.contents().as_ptr().cast::<u8>(), bytes) };
        Ok(points
            .iter()
            .map(|&[x, y]| {
                let col = ((x * w as f32) as usize).min(w - 1);
                let row = ((y * h as f32) as usize).min(h - 1);
                let i = (row * w + col) * 4;
                match px.get(i..i + 4) {
                    Some(&[b, g, r, a]) => [r, g, b, a],
                    _ => [0, 0, 0, 0],
                }
            })
            .collect())
    }
}

/// The offscreen size a probe draws a stage at: the stage's shape, at most
/// [`MAX_PROBE_SIDE`] a side, at least 1.
#[cfg(feature = "test-support")]
fn probe_size((w, h): (u32, u32)) -> (usize, usize) {
    let (w, h) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let scale = (f64::from(MAX_PROBE_SIDE) / w.max(h)).min(1.0);
    (
        ((w * scale).round() as usize).max(1),
        ((h * scale).round() as usize).max(1),
    )
}

/// The bytes of one row of `width` pixels (of 4 x 4 blocks, for a block-compressed format)
/// and the rows in `height`, in `format`.
fn rows_of(format: MTLPixelFormat, width: usize, height: usize) -> (usize, usize) {
    let blocks = |block_bytes: usize| (width.div_ceil(4) * block_bytes, height.div_ceil(4));
    if format == MTLPixelFormat::BC1_RGBA {
        blocks(8)
    } else if format == MTLPixelFormat::BC3_RGBA {
        blocks(16)
    } else {
        (width * 4, height)
    }
}

/// Replaces `texture`'s pixels (of `size`) with `px`, rows of `stride` bytes (rows of 4 x 4
/// blocks for a block-compressed texture), in the texture's own format.
pub fn replace(
    texture: &Texture,
    size: (u32, u32),
    px: &mut [u8],
    stride: usize,
) -> Result<(), String> {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let (row, rows) = rows_of(texture.pixelFormat(), w, h);
    let fits = stride
        .checked_mul(rows)
        .is_some_and(|need| px.len() >= need);
    if texture.width() != w || texture.height() != h || stride < row || !fits {
        return Err("a frame of the wrong size".into());
    }
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: w,
            height: h,
            depth: 1,
        },
    };
    let bytes = NonNull::new(px.as_mut_ptr().cast::<c_void>()).ok_or("no pixels")?;
    // SAFETY: `px` holds at least `rows` rows of `stride` bytes, each starting with a row of
    // the texture's format at its width (checked above: w BGRA pixels, or w / 4 blocks rounded
    // up), the texture's size; Metal copies them before returning. The region is the whole
    // texture, so a block-compressed one's last blocks may run past its edge.
    unsafe { texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, stride) };
    Ok(())
}

/// A shader-readable texture of `width` x `height` in `format` (BGRA, or a HAP frame's
/// block-compressed one), its pixels not yet written.
pub fn empty_texture(
    device: &ProtocolObject<dyn MTLDevice>,
    width: usize,
    height: usize,
    format: MTLPixelFormat,
) -> Result<Texture, String> {
    if width == 0 || height == 0 {
        return Err("a texture of no size".into());
    }
    let compressed = format == MTLPixelFormat::BC1_RGBA || format == MTLPixelFormat::BC3_RGBA;
    if compressed && !device.supportsBCTextureCompression() {
        return Err("this computer's graphics cannot draw HAP movies".into());
    }
    // SAFETY: a plain 2D descriptor; the sizes were checked against the picture limits.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, width, height, false,
        )
    };
    desc.setUsage(MTLTextureUsage::ShaderRead);
    device
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| "could not create a texture".into())
}

/// A one-byte grey texture of `width` x `height` from `px` (rows of `width` bytes).
fn grey_texture(
    device: &ProtocolObject<dyn MTLDevice>,
    width: usize,
    height: usize,
    px: &[u8],
) -> Result<Texture, String> {
    if px.len() != width * height || width == 0 || height == 0 {
        return Err("mask pixels of the wrong size".into());
    }
    // SAFETY: a plain 2D descriptor; a mask is at most `MAX_MASK_SIDE` a side.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::R8Unorm,
            width,
            height,
            false,
        )
    };
    desc.setUsage(MTLTextureUsage::ShaderRead);
    let texture = device
        .newTextureWithDescriptor(&desc)
        .ok_or("could not create a mask texture")?;
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height,
            depth: 1,
        },
    };
    let bytes = NonNull::from(px).cast::<c_void>();
    // SAFETY: `px` holds exactly width x height one-byte pixels in rows of `width` bytes
    // (checked above), the texture's size and format; Metal only reads them, copying them
    // before returning.
    unsafe { texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, width) };
    Ok(texture)
}

fn texture(
    device: &ProtocolObject<dyn MTLDevice>,
    width: usize,
    height: usize,
    px: &mut [u8],
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, String> {
    if px.len() != width * height * 4 {
        return Err("texture pixels of the wrong size".into());
    }
    // SAFETY: a plain 2D descriptor of a small size.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::BGRA8Unorm,
            width,
            height,
            false,
        )
    };
    desc.setUsage(MTLTextureUsage::ShaderRead);
    let texture = device
        .newTextureWithDescriptor(&desc)
        .ok_or("could not create a texture")?;
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height,
            depth: 1,
        },
    };
    let bytes = NonNull::new(px.as_mut_ptr().cast::<c_void>()).ok_or("no pixels")?;
    // SAFETY: `px` holds exactly width x height BGRA pixels in rows of width*4 bytes (checked
    // above), the texture's size and format; Metal copies them before returning.
    unsafe { texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, width * 4) };
    Ok(texture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::WHOLE_DISPLAY;

    #[test]
    fn a_whole_stage_fits_its_target_keeping_its_shape() {
        let fit = |stage: (u32, u32), target| ndc(Placement::whole(stage.0, stage.1).dest(target));
        assert_eq!(fit((1920, 1080), (1920, 1080)), [-1.0, -1.0, 1.0, 1.0]);
        assert_eq!(
            fit((1080, 1080), (1920, 1080)),
            [-0.5625, -1.0, 0.5625, 1.0]
        );
        assert_eq!(fit((3840, 1080), (1920, 1080)), [-1.0, -0.5, 1.0, 0.5]);
        assert_eq!(fit((0, 0), (0, 0)), [-1.0, -1.0, 1.0, 1.0]);
    }

    /// Stacked on one target the top stage covers the one below it where it lies; a black
    /// stage on top covers everything below with black.
    #[cfg(feature = "test-support")]
    #[test]
    fn the_gpu_stacks_stages_bottom_first() {
        use crate::card;
        let mut gpu = Gpu::new().unwrap();
        let layer = |n: u128, picture| Layer {
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::from_u128(n)),
            width: 1920,
            height: 1080,
            place: Placement::whole(1920, 1080),
            picture,
            cues: Vec::new(),
            grid: None,
            warp: None,
        };
        let points = card::barcode_points();
        let read = |gpu: &mut Gpu, layers: &[Layer]| {
            card::read_frame(
                &gpu.probe((1920, 1080), layers, &[], &points, &mut |_| None)
                    .unwrap(),
            )
        };
        let a = layer(1, Picture::TestCard(1));
        let b = layer(2, Picture::TestCard(2));
        assert_eq!(read(&mut gpu, &[a.clone(), b.clone()]), Some(2));
        assert_eq!(read(&mut gpu, &[b, a.clone()]), Some(1));
        assert_eq!(read(&mut gpu, &[a, layer(3, Picture::Black)]), None);
    }

    /// VID-08: a warped region is drawn into a texture of its own pixels, or of where its route
    /// lands when that is smaller (turned back to the route's way up), never more than the
    /// largest side.
    #[test]
    fn a_warp_texture_is_the_regions_own_size_or_where_it_lands() {
        let place = |region: [u32; 4], route, rotation| Placement {
            region,
            route,
            rotation,
            scaling: openlab_core::RouteScaling::Stretch,
            mirror: false,
            screen: None,
            part: WHOLE_DISPLAY,
        };
        let target = (1920, 1080);
        assert_eq!(
            warp_target_size(&place([0, 0, 100, 50], (1920, 1080), 0), target),
            (100, 50)
        );
        assert_eq!(
            warp_target_size(&place([0, 0, 16_384, 8192], (1920, 1080), 0), target),
            (1920, 1080)
        );
        assert_eq!(
            warp_target_size(&place([0, 0, 1080, 1920], (1080, 1920), 90), target),
            (1080, 1920)
        );
        assert_eq!(
            warp_target_size(
                &place([0, 0, 16_384, 16_384], (16_384, 16_384), 0),
                (30_000, 30_000)
            ),
            (MAX_WARP_TARGET_SIDE, MAX_WARP_TARGET_SIDE)
        );
    }

    /// VID-08: however many warped regions one display shows, their textures together hold at
    /// most `MAX_WARP_DRAW_PIXELS`; and however displays and frames vary the regions drawn, the
    /// textures kept between draws hold at most `MAX_WARP_KEPT_PIXELS`, never dropping one the
    /// draw going on uses.
    #[test]
    fn warp_textures_are_bounded_per_draw_and_kept() {
        let most = openlab_core::stage_link::MAX_LINK_WARPED_REGIONS;
        let mut sizes = vec![(MAX_WARP_TARGET_SIDE, MAX_WARP_TARGET_SIDE); most];
        fit_warp_targets(&mut sizes);
        let total: u64 = sizes.iter().map(|&(w, h)| pixels(w, h)).sum();
        assert!(total <= MAX_WARP_DRAW_PIXELS, "{total} pixels");
        assert!(sizes.iter().all(|&(w, h)| w >= 1 && h >= 1 && w == h));
        let mut few = vec![(1920, 1080), (100, 50)];
        fit_warp_targets(&mut few);
        assert_eq!(
            few,
            [(1920, 1080), (100, 50)],
            "within the bound: as they are"
        );
        // Draws of many sizes, as `Gpu::warp_target` keeps them.
        let mut kept: Vec<(u32, u32)> = Vec::new();
        for draw in 0..64u32 {
            let mut sizes: Vec<(u32, u32)> = (0..1 + draw % 40)
                .map(|i| (4000 + draw * 7 + i, 2000 + i))
                .collect();
            fit_warp_targets(&mut sizes);
            let mut used = Vec::new();
            for size in sizes {
                if let Some(at) = (0..kept.len()).find(|&i| kept[i] == size && !used.contains(&i)) {
                    used.push(at);
                    continue;
                }
                kept.push(size);
                used.push(kept.len() - 1);
                while let Some(at) = spare_warp_target(&kept, &used) {
                    assert!(!used.contains(&at));
                    kept.remove(at);
                    for i in &mut used {
                        if *i > at {
                            *i -= 1;
                        }
                    }
                }
            }
            let total: u64 = kept.iter().map(|&(w, h)| pixels(w, h)).sum();
            assert!(
                total <= MAX_WARP_KEPT_PIXELS,
                "draw {draw}: {total} pixels kept"
            );
        }
    }

    /// On this machine's GPU: more warped regions than were once kept (forty) each draw through
    /// a texture of where they land, and an unmoved mesh shows the picture as it was.
    #[cfg(feature = "test-support")]
    #[test]
    fn many_warped_regions_draw_each_through_a_texture_of_where_it_lands() {
        use crate::card;
        let mut gpu = Gpu::new().unwrap();
        let mesh: std::sync::Arc<[WarpVertex]> = openlab_core::Warp::identity(2, 2)
            .triangles(openlab_core::WarpKind::Linear)
            .into();
        let layer = |warp: Option<std::sync::Arc<[WarpVertex]>>| Layer {
            blend: None,
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 1920,
            height: 1080,
            place: Placement::whole(1920, 1080),
            picture: Picture::TestCard(5),
            cues: Vec::new(),
            grid: None,
            warp,
        };
        let points = card::barcode_points();
        let target = (960, 540);
        let plain = gpu
            .probe(target, &[layer(None)], &[], &points, &mut |_| None)
            .unwrap();
        let layers = vec![layer(Some(mesh)); 40];
        let warped = gpu
            .probe(target, &layers, &[], &points, &mut |_| None)
            .unwrap();
        assert_eq!(card::read_frame(&plain), Some(5));
        assert_eq!(card::read_frame(&warped), Some(5));
        assert_eq!(gpu.warp_targets.len(), 40);
        assert!(gpu.warp_targets.iter().all(|(s, _)| *s == target));
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn probes_draw_at_most_the_largest_side_in_the_stage_shape() {
        assert_eq!(probe_size((1920, 1080)), (1024, 576));
        assert_eq!(probe_size((16, 9)), (16, 9));
        assert_eq!(probe_size((16_384, 1)), (1024, 1));
    }

    /// On this machine's GPU: a region draws only its part of the stage, filling where its
    /// route lands; a quarter turn is clockwise (the card's red top left lands top right); fit
    /// leaves black where the route does not reach.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_region_draws_its_part_turned_and_scaled_by_its_route() {
        use crate::card::{BLUE, GREEN, RED, YELLOW};
        let mut gpu = Gpu::new().unwrap();
        let corners = [[0.1, 0.4], [0.9, 0.4], [0.1, 0.9], [0.9, 0.9]];
        let draw = |gpu: &mut Gpu, place: Placement, target: (u32, u32)| {
            let layer = Layer {
                blend: Default::default(),
                mask: None,
                stage: openlab_core::StageId(uuid::Uuid::nil()),
                width: 1920,
                height: 1080,
                place,
                picture: Picture::TestCard(1),
                cues: Vec::new(),
                grid: None,
                warp: None,
            };
            gpu.probe(target, &[layer], &[], &corners, &mut |_| None)
                .unwrap()
        };
        let place = |region, route, rotation, scaling| Placement {
            region,
            route,
            rotation,
            scaling,
            mirror: false,
            screen: None,
            part: WHOLE_DISPLAY,
        };
        // The stage's left half alone, filling a route of its own shape: red above, blue below.
        let left = draw(
            &mut gpu,
            place(
                [0, 0, 960, 1080],
                (960, 1080),
                0,
                openlab_core::RouteScaling::Fill,
            ),
            (960, 1080),
        );
        assert_eq!(left, [RED, RED, BLUE, BLUE]);
        // The whole stage turned a quarter clockwise on a portrait target.
        let turned = draw(
            &mut gpu,
            place(
                [0, 0, 1920, 1080],
                (1920, 1080),
                90,
                openlab_core::RouteScaling::Fill,
            ),
            (1080, 1920),
        );
        let probe = |gpu: &mut Gpu, points: &[[f32; 2]]| {
            let layer = Layer {
                blend: Default::default(),
                mask: None,
                stage: openlab_core::StageId(uuid::Uuid::nil()),
                width: 1920,
                height: 1080,
                place: place(
                    [0, 0, 1920, 1080],
                    (1920, 1080),
                    90,
                    openlab_core::RouteScaling::Fill,
                ),
                picture: Picture::TestCard(1),
                cues: Vec::new(),
                grid: None,
                warp: None,
            };
            gpu.probe((1080, 1920), &[layer], &[], points, &mut |_| None)
                .unwrap()
        };
        assert_eq!(turned.len(), 4);
        // Below the barcode band (now down the right edge): top left blue, top right red,
        // bottom left yellow, bottom right green.
        assert_eq!(
            probe(
                &mut gpu,
                &[[0.3, 0.25], [0.6, 0.25], [0.3, 0.75], [0.6, 0.75]]
            ),
            [BLUE, RED, YELLOW, GREEN]
        );
        // Fit on a square target: black above and below the route.
        let fit = draw(
            &mut gpu,
            place(
                [0, 0, 1920, 1080],
                (1920, 1080),
                0,
                openlab_core::RouteScaling::Fit,
            ),
            (1000, 1000),
        );
        assert_eq!(fit[0], RED);
        let edges = {
            let layer = Layer {
                blend: Default::default(),
                mask: None,
                stage: openlab_core::StageId(uuid::Uuid::nil()),
                width: 1920,
                height: 1080,
                place: place(
                    [0, 0, 1920, 1080],
                    (1920, 1080),
                    0,
                    openlab_core::RouteScaling::Fit,
                ),
                picture: Picture::TestCard(1),
                cues: Vec::new(),
                grid: None,
                warp: None,
            };
            gpu.probe(
                (1000, 1000),
                &[layer],
                &[],
                &[[0.5, 0.05], [0.5, 0.95]],
                &mut |_| None,
            )
            .unwrap()
        };
        assert_eq!(edges, [[0, 0, 0, 255], [0, 0, 0, 255]]);
    }

    /// The draw itself, on this machine's GPU: a black stage reads black; the test card reads
    /// its frame number and its four colours. (Fails, not skips, on a Mac without Metal.)
    #[cfg(feature = "test-support")]
    #[test]
    fn the_gpu_draws_black_and_the_test_card_as_they_read_back() {
        use crate::card;
        let mut gpu = Gpu::new().unwrap();
        let quads = card::quadrant_points();
        let layer = |picture| Layer {
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 1280,
            height: 720,
            place: Placement::whole(1280, 720),
            picture,
            cues: Vec::new(),
            grid: None,
            warp: None,
        };
        let black = gpu
            .probe(
                (1920, 1080),
                &[layer(Picture::Black)],
                &[],
                &quads,
                &mut |_| None,
            )
            .unwrap();
        assert_eq!(black, vec![[0, 0, 0, 255]; 4]);
        let mut points = card::barcode_points().to_vec();
        points.extend_from_slice(&quads);
        let read = gpu
            .probe(
                (1280, 720),
                &[layer(Picture::TestCard(4242))],
                &[],
                &points,
                &mut |_| None,
            )
            .unwrap();
        assert_eq!(card::read_frame(&read[..card::CELLS]), Some(4242));
        assert_eq!(
            read[card::CELLS..],
            [card::RED, card::GREEN, card::BLUE, card::YELLOW]
        );
    }

    /// #821 GD1, GD4, GD5: on this machine's GPU a route's guides are drawn over the stage
    /// in the guide's colour: the outline on the route's edges as its scaling puts it on the
    /// display (fill on a display of another shape cuts the sides off, so only the top and
    /// bottom lines show), the centre lines, and the name in the top left quarter; everything
    /// else is the stage as drawn without guides. Turned a quarter, the outline and the name turn
    /// with the route.
    #[cfg(feature = "test-support")]
    #[test]
    fn guides_draw_their_outline_centre_lines_and_name_over_the_stage_as_the_route_is_placed() {
        use openlab_core::RouteScaling;
        const CYAN: [u8; 4] = [0, 200, 255, 255];
        let mut gpu = Gpu::new().unwrap();
        let display = (1280, 1024);
        let place = |rotation, scaling| Placement {
            region: [0, 0, 1920, 1080],
            route: (1920, 1080),
            rotation,
            scaling,
            mirror: false,
            screen: Some(display),
            part: WHOLE_DISPLAY,
        };
        let layer = |rotation, scaling| Layer {
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 1920,
            height: 1080,
            place: place(rotation, scaling),
            picture: Picture::TestCard(1),
            cues: Vec::new(),
            grid: None,
            warp: None,
        };
        let guide = |rotation, scaling| Guide {
            route: openlab_core::RouteId(uuid::Uuid::nil()),
            name: "Output 1".into(),
            colour: [0, 200, 255],
            place: place(rotation, scaling),
        };
        let mut read = |rotation, scaling, guided: bool, points: &[[f32; 2]]| {
            let guides = if guided {
                vec![guide(rotation, scaling)]
            } else {
                Vec::new()
            };
            gpu.probe(
                display,
                &[layer(rotation, scaling)],
                &guides,
                points,
                &mut |_| None,
            )
            .unwrap()
        };
        // Fill: top and bottom outline, centre lines; the sides are cut off, so the card shows
        // at the display's left and right edges.
        let lines = [[0.3, 0.001], [0.3, 0.999], [0.5, 0.8], [0.2, 0.5]];
        let fill = RouteScaling::Fill;
        assert_eq!(read(0, fill, true, &lines), [CYAN; 4]);
        let clear = [[0.001, 0.75], [0.999, 0.75], [0.75, 0.75], [0.62, 0.62]];
        assert_eq!(read(0, fill, true, &clear), read(0, fill, false, &clear));
        assert!(read(0, fill, true, &clear).iter().all(|c| *c != CYAN));
        // The name: some of its pixels in the colour, in the top left quarter of the route.
        let grid = |x0: f32, y0: f32, x1: f32, y1: f32| -> Vec<[f32; 2]> {
            (0..24)
                .flat_map(|i| (0..8).map(move |j| (i, j)))
                .map(|(i, j)| {
                    [
                        x0 + (x1 - x0) * i as f32 / 23.0,
                        y0 + (y1 - y0) * j as f32 / 7.0,
                    ]
                })
                .collect()
        };
        // The route's top left quarter at fill: placed 1820 pixels wide from x -270, the name
        // centred a quarter across (x 0.14) and a quarter down.
        let name = grid(0.08, 0.225, 0.2, 0.275);
        assert!(
            read(0, fill, true, &name).contains(&CYAN),
            "the name is drawn"
        );
        assert!(!read(0, fill, false, &name).contains(&CYAN));
        // Turned a quarter clockwise and fitted: the route's top edge runs down the right of
        // its place, so the outline's lines stand left and right, and the name moves to the
        // top right quarter of the turned route.
        let fit = RouteScaling::Fit;
        // Fitted, the turned route is 576 x 1024, centred: from x 0.275 to 0.725.
        assert_eq!(
            read(
                90,
                fit,
                true,
                &[[0.277, 0.3], [0.723, 0.3], [0.5, 0.001], [0.5, 0.999]]
            ),
            [CYAN; 4]
        );
        assert_eq!(
            read(90, fit, true, &[[0.1, 0.5]]),
            [[0, 0, 0, 255]],
            "fit: black beside it"
        );
        let turned = grid(0.6, 0.16, 0.66, 0.34);
        assert!(
            read(90, fit, true, &turned).contains(&CYAN),
            "the name turned with the route"
        );
        let unturned = grid(0.3, 0.225, 0.45, 0.275);
        assert!(!read(90, fit, true, &unturned).contains(&CYAN));
        // The name is not turned with the route (#887): it is wider than high on the display,
        // so it reaches left and right of its centre (x 0.61) where a turned name, a narrow
        // column, would not.
        let wide = grid(0.53, 0.22, 0.57, 0.28);
        let tall = grid(0.605, 0.12, 0.62, 0.17);
        assert!(read(90, fit, true, &wide).contains(&CYAN), "reads sideways");
        assert!(
            !read(90, fit, true, &tall).contains(&CYAN),
            "not up and down"
        );
        // Guides alone are drawn see-through (#887): the lines opaque in their colour, between
        // them nothing at all (the window shows what is behind it), the name in its colour.
        let mut see = |points: &[[f32; 2]]| {
            gpu.probe_clear(display, &[], &[guide(0, fill)], true, points, &mut |_| None)
                .unwrap()
        };
        assert_eq!(see(&[[0.3, 0.001], [0.5, 0.8]]), [CYAN; 2], "the lines");
        assert_eq!(
            see(&[[0.75, 0.75], [0.62, 0.62]]),
            [[0, 0, 0, 0]; 2],
            "between the lines: transparent"
        );
        assert!(see(&name).contains(&CYAN), "the name over nothing");
    }

    /// Draws stage-sized pictures over black on a stage of `stage` in a target of `target`,
    /// and reads `points` (fractions of the target).
    #[cfg(feature = "test-support")]
    fn draw_pictures(
        stage: (u32, u32),
        target: (u32, u32),
        cues: &[(Vec<u8>, (u32, u32), VideoGeometry)],
        points: &[[f32; 2]],
    ) -> Vec<[u8; 4]> {
        let mut gpu = Gpu::new().unwrap();
        let textures: Vec<Texture> = cues
            .iter()
            .map(|(px, (w, h), _)| {
                texture(gpu.device(), *w as usize, *h as usize, &mut px.clone()).unwrap()
            })
            .collect();
        let layer = Layer {
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: stage.0,
            height: stage.1,
            place: Placement::whole(stage.0, stage.1),
            picture: Picture::Black,
            cues: cues
                .iter()
                .enumerate()
                .map(|(i, (_, _, geometry))| CuePicture {
                    speed: 1.0,
                    picture: i as u64,
                    position: 0.0,
                    left: f64::INFINITY,
                    next: None,
                    held: false,
                    last: false,
                    pass: 0,
                    opacity: 1.0,
                    at_refresh: false,
                    geometry: *geometry,
                })
                .collect(),
            grid: None,
            warp: None,
        };
        gpu.probe(target, &[layer], &[], points, &mut |c| {
            let i = c.picture as usize;
            Some((textures[i].clone(), cues[i].1, Colour::Premultiplied))
        })
        .unwrap()
    }

    /// BGRA pixels, premultiplied, from RGBA.
    #[cfg(feature = "test-support")]
    fn bgra(rgba: &[[u8; 4]]) -> Vec<u8> {
        rgba.iter()
            .flat_map(|[r, g, b, a]| [*b, *g, *r, *a])
            .collect()
    }

    /// A pixel the file leaves transparent stays transparent at full opacity (what is below
    /// shows through); at half opacity an opaque pixel is half over what is below (VID-04).
    #[cfg(feature = "test-support")]
    #[test]
    fn transparent_pixels_stay_transparent_and_opacity_blends_over_what_is_below() {
        let green = (bgra(&[[0, 255, 0, 255]]), (1, 1), VideoGeometry::default());
        let stretch = VideoGeometry {
            fill_style: openlab_core::FillStyle::Stretch,
            smooth: false,
            ..VideoGeometry::default()
        };
        let half_clear = bgra(&[[255, 0, 0, 255], [0, 0, 0, 0]]);
        let points = [[0.25, 0.5], [0.75, 0.5]];
        let read = draw_pictures(
            (64, 64),
            (64, 64),
            &[green.clone(), (half_clear.clone(), (2, 1), stretch)],
            &points,
        );
        assert_eq!(read, vec![[255, 0, 0, 255], [0, 255, 0, 255]]);
        let half = VideoGeometry {
            opacity: 0.5,
            ..stretch
        };
        let read = draw_pictures(
            (64, 64),
            (64, 64),
            &[green, (half_clear, (2, 1), half)],
            &points,
        );
        let [r, g, _, _] = read[0];
        assert!(
            (126..=129).contains(&r) && (126..=129).contains(&g),
            "{read:?}"
        );
        assert_eq!(read[1], [0, 255, 0, 255]);
    }

    /// Smoothing off: a scaled-up picture keeps hard pixel edges; on, the edge is blended.
    #[cfg(feature = "test-support")]
    #[test]
    fn smooth_off_keeps_hard_pixel_edges() {
        let red_blue = bgra(&[[255, 0, 0, 255], [0, 0, 255, 255]]);
        let g = |smooth| VideoGeometry {
            fill_style: openlab_core::FillStyle::Stretch,
            smooth,
            ..VideoGeometry::default()
        };
        let near_middle = [[0.45, 0.5]];
        let hard = draw_pictures(
            (64, 64),
            (64, 64),
            &[(red_blue.clone(), (2, 1), g(false))],
            &near_middle,
        );
        assert_eq!(hard, vec![[255, 0, 0, 255]]);
        let soft = draw_pictures(
            (64, 64),
            (64, 64),
            &[(red_blue, (2, 1), g(true))],
            &near_middle,
        );
        let [r, _, b, _] = soft[0];
        assert!(r < 255 && b > 0, "{soft:?}");
    }

    /// A picture that overflows its stage (fill, or moved off it) is not drawn outside the
    /// stage's part of the display.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_picture_never_draws_outside_its_stage() {
        let wide_red = bgra(&[[255, 0, 0, 255]; 4]);
        let fill = VideoGeometry {
            fill_style: openlab_core::FillStyle::Fill,
            ..VideoGeometry::default()
        };
        // A square stage in a wide display: bars at the sides stay black.
        let read = draw_pictures(
            (100, 100),
            (200, 100),
            &[(wide_red, (4, 1), fill)],
            &[[0.1, 0.5], [0.5, 0.5], [0.9, 0.5]],
        );
        assert_eq!(read, vec![[0, 0, 0, 255], [255, 0, 0, 255], [0, 0, 0, 255]]);
    }

    /// A picture turned about Y (VID-04, 3D rotation) is drawn in perspective: its left edge,
    /// nearer the audience, is taller than its right, and the texture is spread over the turn
    /// so its two halves meet left of where they would on a flat trapezium (the near half is
    /// larger). Turned 180 it is mirrored.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_picture_turned_about_y_is_drawn_in_perspective() {
        use openlab_core::{Axis, Orientation};
        // Left half red, right half blue, the size of the stage, in custom mode.
        let red_blue = bgra(&[[255, 0, 0, 255], [0, 0, 255, 255]]);
        let turned = |degrees| VideoGeometry {
            fill_stage: false,
            scale: openlab_core::Pair { x: 32.0, y: 64.0 },
            orientation: Orientation::about_axis(Axis::Y, degrees),
            smooth: false,
            ..VideoGeometry::default()
        };
        let q = openlab_core::quad(&turned(60.0), (2, 1), (64, 64)).unwrap();
        // Taller at the left (near) edge than the right.
        assert!(q.corners[2][1] - q.corners[0][1] > q.corners[3][1] - q.corners[1][1] + 1.0);
        let x_mid = (q.corners[0][0] + q.corners[1][0]) / 2.0 / 64.0;
        // Just right of the flat middle of the shape: still the near (red) half.
        let read = draw_pictures(
            (64, 64),
            (64, 64),
            &[(red_blue.clone(), (2, 1), turned(60.0))],
            &[[(x_mid + 0.02) as f32, 0.5]],
        );
        assert_eq!(
            read,
            vec![[255, 0, 0, 255]],
            "the near half reaches past the middle"
        );
        // 180: mirrored, blue on the left.
        let read = draw_pictures(
            (64, 64),
            (64, 64),
            &[(red_blue, (2, 1), turned(180.0))],
            &[[0.25, 0.5], [0.75, 0.5]],
        );
        assert_eq!(read, vec![[0, 0, 255, 255], [255, 0, 0, 255]]);
    }

    /// Draws one picture of `size` from `texture` (holding `colour`) stretched over a 64 x 64
    /// stage, nearest-neighbour, and reads `points`.
    #[cfg(feature = "test-support")]
    fn draw_texture(
        gpu: &mut Gpu,
        texture: &Texture,
        size: (u32, u32),
        colour: Colour,
        points: &[[f32; 2]],
    ) -> Vec<[u8; 4]> {
        let layer = Layer {
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 64,
            height: 64,
            place: Placement::whole(64, 64),
            picture: Picture::Black,
            cues: vec![CuePicture {
                speed: 1.0,
                picture: 0,
                position: 0.0,
                left: f64::INFINITY,
                next: None,
                held: false,
                last: false,
                pass: 0,
                opacity: 1.0,
                at_refresh: false,
                geometry: VideoGeometry {
                    fill_style: openlab_core::FillStyle::Stretch,
                    smooth: false,
                    ..VideoGeometry::default()
                },
            }],
            grid: None,
            warp: None,
        };
        gpu.probe((64, 64), &[layer], &[], points, &mut |_| {
            Some((texture.clone(), size, colour))
        })
        .unwrap()
    }

    /// HAP, HAP Alpha and HAP Q textures (made by the test writer) drawn as the stage draws a
    /// movie's frame: each quadrant's colour, HAP Alpha's half alpha blended once over black
    /// (premultiplied as it is drawn), HAP Q's YCoCg turned back into RGB, HAP's and HAP Q's
    /// alpha ignored (opaque; HAP's three-colour-mode blocks:
    /// `a_hap_dxt1_block_in_three_colour_mode_draws_opaque_black`). A size that is not a whole
    /// number of blocks draws too.
    #[cfg(feature = "test-support")]
    #[test]
    fn hap_textures_draw_their_colours() {
        use crate::hap::write;
        let mut gpu = Gpu::new().unwrap();
        // A GPU without BC textures fails this test (as every gpu.rs test fails without Metal):
        // HAP could not be drawn on such a machine, and the test must not pass there.
        assert!(
            gpu.device().supportsBCTextureCompression(),
            "this GPU cannot sample BC textures: HAP movies cannot be drawn here"
        );
        let (w, h) = (8u32, 8u32);
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend(match (x >= w / 2, y >= h / 2) {
                    (false, false) => [255, 0, 0, 255],
                    (true, false) => [0, 255, 0, 255],
                    (false, true) => [0, 0, 255, 255],
                    (true, true) => [255, 255, 0, 128],
                });
            }
        }
        let points = [[0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]];
        let near = |got: &[[u8; 4]], want: &[[u8; 4]], by: u8| {
            got.iter()
                .zip(want)
                .all(|(g, w)| g.iter().zip(w).all(|(a, b)| a.abs_diff(*b) <= by))
        };
        let opaque = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        let half = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [128, 128, 0, 255],
        ];
        for (variant, want, by) in [
            (Variant::Hap, opaque, 0),
            (Variant::HapAlpha, half, 2),
            (Variant::HapQ, opaque, 6),
        ] {
            let (format, colour) = hap_texture(variant);
            let t = empty_texture(gpu.device(), w as usize, h as usize, format).unwrap();
            let mut px = write::texture(variant, w, h, &rgba);
            replace(&t, (w, h), &mut px, variant.row_bytes(w)).unwrap();
            let read = draw_texture(&mut gpu, &t, (w, h), colour, &points);
            assert!(near(&read, &want, by), "{variant:?}: {read:?}");
        }
        // 6 x 5: the last row and column of blocks run past the picture's edge.
        let green: Vec<u8> = [0u8, 255, 0, 255].repeat(30);
        for variant in [Variant::Hap, Variant::HapAlpha, Variant::HapQ] {
            let (format, colour) = hap_texture(variant);
            let t = empty_texture(gpu.device(), 6, 5, format).unwrap();
            let mut px = write::texture(variant, 6, 5, &green);
            replace(&t, (6, 5), &mut px, variant.row_bytes(6)).unwrap();
            let read = draw_texture(&mut gpu, &t, (6, 5), colour, &[[0.9, 0.9]]);
            assert!(near(&read, &[[0, 255, 0, 255]], 6), "{variant:?}: {read:?}");
            // Too few bytes for the texture: refused, never read past.
            assert!(replace(&t, (6, 5), &mut px[..8], variant.row_bytes(6)).is_err());
        }
    }

    /// A HAP (DXT1) block in its three-colour mode (endpoint 0 not above endpoint 1) whose
    /// texels all take index 3 samples as transparent black; HAP is an RGB format, so it is
    /// drawn opaque black over a red picture beneath, never letting the red through.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_hap_dxt1_block_in_three_colour_mode_draws_opaque_black() {
        let mut gpu = Gpu::new().unwrap();
        let red = texture(gpu.device(), 1, 1, &mut [0, 0, 255, 255]).unwrap();
        let (format, colour) = hap_texture(Variant::Hap);
        let hap = empty_texture(gpu.device(), 4, 4, format).unwrap();
        // Endpoints white then black (0xFFFF > 0x0000 would be four-colour mode: reversed
        // here), every index 3.
        let mut block = [0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        replace(&hap, (4, 4), &mut block, Variant::Hap.row_bytes(4)).unwrap();
        let cue = |picture| CuePicture {
            speed: 1.0,
            picture,
            position: 0.0,
            left: f64::INFINITY,
            next: None,
            held: false,
            last: false,
            pass: 0,
            opacity: 1.0,
            at_refresh: false,
            geometry: VideoGeometry {
                fill_style: openlab_core::FillStyle::Stretch,
                smooth: false,
                ..VideoGeometry::default()
            },
        };
        let layer = Layer {
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 64,
            height: 64,
            place: Placement::whole(64, 64),
            picture: Picture::Black,
            cues: vec![cue(0), cue(1)],
            grid: None,
            warp: None,
        };
        let read = gpu
            .probe((64, 64), &[layer], &[], &[[0.5, 0.5]], &mut |c| {
                Some(if c.picture == 0 {
                    (red.clone(), (1, 1), Colour::Premultiplied)
                } else {
                    (hap.clone(), (4, 4), colour)
                })
            })
            .unwrap();
        assert_eq!(read, vec![[0, 0, 0, 255]]);
    }

    /// A white picture stretched over a stage of `stage`, drawn as one layer with `blend` and
    /// `mask`, over a green layer when `over_green`; read at `points`.
    #[cfg(feature = "test-support")]
    fn draw_blended(
        stage: (u32, u32),
        target: (u32, u32),
        blend: Option<crate::host::LayerBlend>,
        mask: Option<crate::mask::Mask>,
        over_green: bool,
        points: &[[f32; 2]],
    ) -> Vec<[u8; 4]> {
        let mut gpu = Gpu::new().unwrap();
        let white = texture(gpu.device(), 1, 1, &mut [255, 255, 255, 255]).unwrap();
        let green = texture(gpu.device(), 1, 1, &mut [0, 255, 0, 255]).unwrap();
        let stretch = VideoGeometry {
            fill_style: openlab_core::FillStyle::Stretch,
            ..VideoGeometry::default()
        };
        let layer = |picture: u64, blend, mask| Layer {
            blend,
            mask,
            stage: openlab_core::StageId(uuid::Uuid::from_u128(u128::from(picture))),
            width: stage.0,
            height: stage.1,
            place: Placement::whole(stage.0, stage.1),
            picture: Picture::Black,
            cues: vec![CuePicture {
                speed: 1.0,
                picture,
                position: 0.0,
                left: f64::INFINITY,
                next: None,
                held: false,
                last: false,
                pass: 0,
                opacity: 1.0,
                at_refresh: false,
                geometry: stretch,
            }],
            grid: None,
            warp: None,
        };
        let mut layers = Vec::new();
        if over_green {
            layers.push(layer(1, None, None));
        }
        layers.push(layer(0, blend, mask));
        gpu.probe(target, &layers, &[], points, &mut |c| {
            let t = if c.picture == 0 { &white } else { &green };
            Some((t.clone(), (1, 1), Colour::Premultiplied))
        })
        .unwrap()
    }

    /// VID-09 "Blend curve" on the GPU: region A (0-1920 of a 3400 stage, B overlapping from
    /// 1480) fades across the overlap as `openlab_core::blend_factor` says, at gamma 1 and 0.8,
    /// whole outside it and black past its edge.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_blended_region_fades_across_its_overlap_as_the_blend_maths_says() {
        let rects = vec![
            openlab_core::BlendRect {
                edges: [0.0, 0.0, 1920.0, 1080.0],
                widths: [0.0, 0.0, 440.0, 0.0],
                auto: true,
            },
            openlab_core::BlendRect {
                edges: [1480.0, 0.0, 3400.0, 1080.0],
                widths: [0.0, 440.0, 0.0, 0.0],
                auto: true,
            },
        ];
        // A probe of 3400 x 1080 is drawn at 1024 x 325: points in stage pixels.
        let xs: [f64; 7] = [100.0, 1500.0, 1590.0, 1700.0, 1810.0, 1900.0, 2500.0];
        let points: Vec<[f32; 2]> = xs.iter().map(|x| [(x / 3400.0) as f32, 0.5]).collect();
        for gamma in [1.0, 0.8] {
            let blend = crate::host::LayerBlend {
                rects: rects.clone(),
                own: 0,
                gamma,
            };
            let read = draw_blended(
                (3400, 1080),
                (3400, 1080),
                Some(blend),
                None,
                false,
                &points,
            );
            for (x, got) in xs.iter().zip(&read) {
                // The probe's pixel centre in stage pixels.
                let col = ((x / 3400.0) * 1024.0).floor();
                let px = (col + 0.5) * 3400.0 / 1024.0;
                let want = openlab_core::blend_factor(&rects, 0, px, 540.0, gamma) * 255.0;
                assert!(
                    (f64::from(got[0]) - want).abs() <= 3.0,
                    "gamma {gamma} x {x}: {got:?} want {want}"
                );
            }
        }
    }

    /// VID-09 "More than two overlaps" on the GPU, where regions overlap only partly: region A
    /// (0-1100 x 0-700) with B (800-1920 x 0-700) and C (500-1400 x 500-1080, a typed top
    /// blend) on a 1920 x 1080 stage. A is whole where it alone lights the stage, and fades
    /// where the others cover it as `openlab_core::blend_factor` says.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_partly_overlapped_region_is_whole_where_it_alone_lights_the_stage() {
        let rect = |edges: [f64; 4], widths: [f64; 4], auto| openlab_core::BlendRect {
            edges,
            widths,
            auto,
        };
        let rects = vec![
            rect([0.0, 0.0, 1100.0, 700.0], [0.0, 0.0, 600.0, 200.0], true),
            rect([800.0, 0.0, 1920.0, 700.0], [0.0, 300.0, 0.0, 200.0], true),
            rect(
                [500.0, 500.0, 1400.0, 1080.0],
                [120.0, 0.0, 0.0, 0.0],
                false,
            ),
        ];
        // Stage points: A alone (row 100 left of B, and row 400 left of C), A with B, A with
        // B and C, A with C.
        let at: [[f64; 2]; 6] = [
            [524.0, 100.0],
            [780.0, 100.0],
            [300.0, 650.0],
            [950.0, 100.0],
            [950.0, 650.0],
            [600.0, 650.0],
        ];
        let points: Vec<[f32; 2]> = (at.iter())
            .map(|[x, y]| [(x / 1920.0) as f32, (y / 1080.0) as f32])
            .collect();
        let blend = crate::host::LayerBlend {
            rects: rects.clone(),
            own: 0,
            gamma: 1.0,
        };
        let read = draw_blended(
            (1920, 1080),
            (1920, 1080),
            Some(blend),
            None,
            false,
            &points,
        );
        for ([x, y], got) in at.iter().zip(&read) {
            // The probe's pixel centre in stage pixels (1920 x 1080 is probed at 1024 x 576).
            let px = (((x / 1920.0) * 1024.0).floor() + 0.5) * 1920.0 / 1024.0;
            let py = (((y / 1080.0) * 576.0).floor() + 0.5) * 1080.0 / 576.0;
            let want = openlab_core::blend_factor(&rects, 0, px, py, 1.0) * 255.0;
            assert!(
                (f64::from(got[0]) - want).abs() <= 3.0,
                "({x}, {y}): {got:?} want {want}"
            );
        }
        assert!(
            read[0][0] >= 252 && read[1][0] >= 252 && read[2][0] >= 252,
            "{read:?}"
        );
    }

    /// A stage's mask uploaded again for a new generation replaces its old texture, so the GPU
    /// keeps one mask a stage however often its file changes.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_stages_new_mask_replaces_its_old_texture() {
        let mut gpu = Gpu::new().unwrap();
        let mask = |generation| crate::mask::Mask {
            generation,
            width: 2,
            height: 1,
            pixels: std::sync::Arc::new(vec![0, 255]),
        };
        let (a, b) = (
            StageId(uuid::Uuid::from_u128(1)),
            StageId(uuid::Uuid::from_u128(2)),
        );
        for generation in 1..40 {
            gpu.mask_texture(a, &mask(generation)).unwrap();
        }
        gpu.mask_texture(b, &mask(40)).unwrap();
        let kept: Vec<(StageId, u64)> = gpu.masks.iter().map(|(s, g, _)| (*s, *g)).collect();
        assert_eq!(kept, [(a, 39), (b, 40)]);
        // The same generation again is the texture already made.
        gpu.mask_texture(a, &mask(39)).unwrap();
        assert_eq!(gpu.masks.len(), 2);
    }

    /// Stage masks on the GPU: white shows the stage, black lets what is below show through
    /// (a lower stage, or black), grey half of each.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_mask_shows_the_stage_where_white_and_what_is_below_where_black() {
        let mask = crate::mask::Mask {
            generation: 1,
            width: 3,
            height: 1,
            pixels: std::sync::Arc::new(vec![255, 128, 0]),
        };
        // Nearest the pixel centres of the three mask columns.
        let points = [[1.0 / 6.0, 0.5], [0.5, 0.5], [5.0 / 6.0, 0.5]];
        // The mask is sampled smoothly: a point near a column's centre reads within a step.
        let near = |got: [u8; 4], want: [u8; 4]| {
            got.iter()
                .zip(want)
                .all(|(g, w)| (i16::from(*g) - i16::from(w)).abs() <= 3)
        };
        let read = draw_blended(
            (300, 100),
            (300, 100),
            None,
            Some(mask.clone()),
            false,
            &points,
        );
        assert!(near(read[0], [255, 255, 255, 255]), "{read:?}");
        assert!((124..=131).contains(&read[1][0]), "{read:?}");
        assert!(near(read[2], [0, 0, 0, 255]), "{read:?}");
        let read = draw_blended((300, 100), (300, 100), None, Some(mask), true, &points);
        assert!(
            near(read[0], [255, 255, 255, 255]),
            "white over green: {read:?}"
        );
        assert!(
            (124..=131).contains(&read[1][0]) && read[1][1] >= 252,
            "{read:?}"
        );
        assert!(
            near(read[2], [0, 255, 0, 255]),
            "the lower stage shows through: {read:?}"
        );
    }
}
