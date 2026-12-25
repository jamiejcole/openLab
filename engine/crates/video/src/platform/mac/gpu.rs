// SPDX-License-Identifier: GPL-3.0-or-later

//! Drawing a stage with Metal: clear to black, then each picture on it as a textured quad
//! (what is drawn where is `platform::paint`'s).
//! The same draw goes to an output window's drawable or to an offscreen texture a probe reads.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
#[cfg(feature = "test-support")]
use objc2_metal::MTLBuffer;
use objc2_metal::{
    MTLBlendFactor, MTLBlitCommandEncoder, MTLClearColor, MTLCommandBuffer, MTLCommandBufferStatus,
    MTLCommandEncoder, MTLCommandQueue, MTLCompileOptions, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLLibrary, MTLLoadAction, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRegion,
    MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState, MTLResourceOptions, MTLScissorRect, MTLSize, MTLStorageMode,
    MTLStoreAction, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};

use openlab_core::video_probe::MAX_VIDEO_PIXELS;

use crate::effects::{self, AreaBytes, ChainBytes};
use crate::host::{EffectsEvent, Guide, Layer};
#[cfg(feature = "test-support")]
use crate::load::target_key;
use crate::platform::building::Building;
use crate::platform::paint::{
    self, BlendBytes, Clip, CoveredQuad, Graphics, Item, MeshBytes, OnShow, Painter, QuadBytes,
    TextureFormat,
};

/// A texture the stage drawing samples.
pub type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
/// Where a cue's picture comes from when a stage is drawn.
pub type Pictures<'a> = dyn paint::Pictures<Texture> + 'a;

/// The Metal device, as the drawing and the pictures make textures on it.
#[derive(Clone)]
pub struct Device(Retained<ProtocolObject<dyn MTLDevice>>);

impl Device {
    /// The system's Metal device.
    pub fn system() -> Result<Self, String> {
        Ok(Self(
            MTLCreateSystemDefaultDevice().ok_or("this computer has no Metal device")?,
        ))
    }

    /// How many bytes this process may keep on the device before it slows down, as Metal
    /// recommends.
    pub fn memory(&self) -> Option<u64> {
        Some(self.0.recommendedMaxWorkingSetSize()).filter(|bytes| *bytes > 0)
    }

    /// Writes the whole of `texture` (`width` x `height`) from `bytes`, rows of `stride` bytes.
    ///
    /// # Safety
    /// `bytes` holds every row of the texture in its own format, `stride` bytes apart.
    unsafe fn write(
        texture: &Texture,
        (width, height): (usize, usize),
        bytes: NonNull<c_void>,
        stride: usize,
    ) {
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width,
                height,
                depth: 1,
            },
        };
        // SAFETY: the caller's word; Metal copies the bytes before returning. The region is the
        // whole texture, so a block-compressed one's last blocks may run past its edge.
        unsafe {
            texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, stride)
        };
    }

    /// A texture of `width` x `height` in `format` for `usage`.
    fn make(
        &self,
        (width, height): (usize, usize),
        format: MTLPixelFormat,
        usage: MTLTextureUsage,
        storage: Option<MTLStorageMode>,
    ) -> Result<Texture, String> {
        let widest = self.widest() as usize;
        if width == 0 || height == 0 || width > widest || height > widest {
            // Metal ends the process over one.
            return Err(format!("no texture can be {width} x {height} pixels"));
        }
        // SAFETY: a plain 2D descriptor of a size this device takes (checked above).
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, width, height, false,
            )
        };
        desc.setUsage(usage);
        if let Some(storage) = storage {
            desc.setStorageMode(storage);
        }
        self.0
            .newTextureWithDescriptor(&desc)
            .ok_or_else(|| "could not create a texture".into())
    }
}

impl std::ops::Deref for Device {
    type Target = ProtocolObject<dyn MTLDevice>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

fn pixel_format(format: TextureFormat) -> MTLPixelFormat {
    match format {
        TextureFormat::Bgra => MTLPixelFormat::BGRA8Unorm,
        TextureFormat::Bc1 => MTLPixelFormat::BC1_RGBA,
        TextureFormat::Bc3 => MTLPixelFormat::BC3_RGBA,
    }
}

impl Graphics for Device {
    type Texture = Texture;
    type Fence = Retained<ProtocolObject<dyn MTLCommandBuffer>>;

    fn done(fence: &Self::Fence) -> bool {
        matches!(
            fence.status(),
            MTLCommandBufferStatus::Completed | MTLCommandBufferStatus::Error
        )
    }

    fn times(fence: &Self::Fence) -> Option<(f64, f64)> {
        Some((fence.GPUStartTime(), fence.GPUEndTime()))
    }

    fn empty(&self, width: usize, height: usize, format: TextureFormat) -> Result<Texture, String> {
        if width == 0 || height == 0 {
            return Err("a texture of no size".into());
        }
        if format != TextureFormat::Bgra && !self.0.supportsBCTextureCompression() {
            return Err("this computer's graphics cannot draw HAP movies".into());
        }
        self.make(
            (width, height),
            pixel_format(format),
            MTLTextureUsage::ShaderRead,
            None,
        )
    }

    fn format(texture: &Texture) -> TextureFormat {
        let format = texture.pixelFormat();
        if format == MTLPixelFormat::BC1_RGBA {
            TextureFormat::Bc1
        } else if format == MTLPixelFormat::BC3_RGBA {
            TextureFormat::Bc3
        } else {
            TextureFormat::Bgra
        }
    }

    fn replace(
        &self,
        texture: &Texture,
        size: (u32, u32),
        px: &mut [u8],
        stride: usize,
    ) -> Result<(), String> {
        let (w, h) = (size.0 as usize, size.1 as usize);
        if texture.width() != w
            || texture.height() != h
            || !Self::format(texture).holds((w, h), px, stride)
        {
            return Err("a frame of the wrong size".into());
        }
        let bytes = NonNull::new(px.as_mut_ptr().cast::<c_void>()).ok_or("no pixels")?;
        // SAFETY: `px` holds every row of the texture's format at its size, each at least a row
        // long (checked above: `holds`).
        unsafe { Self::write(texture, (w, h), bytes, stride) };
        Ok(())
    }

    fn grey(&self, width: usize, height: usize, px: &[u8]) -> Result<Texture, String> {
        if px.len() != width * height || width == 0 || height == 0 {
            return Err("mask pixels of the wrong size".into());
        }
        let texture = self.make(
            (width, height),
            MTLPixelFormat::R8Unorm,
            MTLTextureUsage::ShaderRead,
            None,
        )?;
        let bytes = NonNull::from(px).cast::<c_void>();
        // SAFETY: `px` holds exactly width x height one-byte pixels in rows of `width` bytes
        // (checked above), the texture's size and format; Metal only reads them.
        unsafe { Self::write(&texture, (width, height), bytes, width) };
        Ok(texture)
    }

    fn target(&self, size: (u32, u32)) -> Result<Texture, String> {
        self.make(
            (size.0 as usize, size.1 as usize),
            MTLPixelFormat::BGRA8Unorm,
            MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
            Some(MTLStorageMode::Private),
        )
    }

    fn widest(&self) -> u32 {
        // By Metal's table of feature sets, for every family a Mac has: the largest picture too.
        MAX_VIDEO_PIXELS
    }

    fn label(text: &str, height: u32, colour: [u8; 3]) -> Result<((u32, u32), Vec<u8>), String> {
        super::label::label(text, height, colour)
    }
}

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

fn scissor(clip: &Clip) -> MTLScissorRect {
    MTLScissorRect {
        x: clip.x,
        y: clip.y,
        width: clip.width,
        height: clip.height,
    }
}

type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;

/// The pipeline drawing `source`'s functions `vertex` and `fragment` on a BGRA target,
/// premultiplied "over": the shader has scaled the whole colour by the opacity.
fn pipeline(
    device: &Device,
    library: &ProtocolObject<dyn MTLLibrary>,
    vertex: &str,
    fragment: &str,
) -> Result<Pipeline, String> {
    let function = |name: &str| {
        library
            .newFunctionWithName(&NSString::from_str(name))
            .ok_or_else(|| format!("stage shader has no {name}"))
    };
    let desc = MTLRenderPipelineDescriptor::new();
    let vertex = function(vertex)?;
    let fragment = function(fragment)?;
    desc.setVertexFunction(Some(&vertex));
    desc.setFragmentFunction(Some(&fragment));
    // SAFETY: colour attachment 0 always exists on a pipeline descriptor.
    let attachment = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    attachment.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    attachment.setBlendingEnabled(true);
    attachment.setSourceRGBBlendFactor(MTLBlendFactor::One);
    attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    device
        .newRenderPipelineStateWithDescriptor_error(&desc)
        .map_err(|e| format!("could not build the stage pipeline: {e}"))
}

/// What draws pictures with effects and blend modes.
struct LookPipelines {
    /// A picture with the effects of its single pixels and its blend mode.
    look: Pipeline,
    /// A pass of an effect that reads a pixel's surroundings.
    area: Pipeline,
}

impl LookPipelines {
    /// From the Metal texts of the two shaders.
    fn build(device: &Device, look: &str, area: &str) -> Result<Self, String> {
        Ok(Self {
            look: effects_pipeline(device, look, ["effects_vertex", "effects_fragment"])?,
            area: effects_pipeline(device, area, ["area_vertex", "area_fragment"])?,
        })
    }
}

fn effects_pipeline(
    device: &Device,
    source: &str,
    [vertex, fragment]: [&str; 2],
) -> Result<Pipeline, String> {
    let options = MTLCompileOptions::new();
    // As written: the checks for division by nothing and the like must stay.
    #[allow(deprecated)]
    options.setFastMathEnabled(false);
    let library = device
        .newLibraryWithSource_options_error(&NSString::from_str(source), Some(&options))
        .map_err(|e| format!("could not build the effects shader: {e}"))?;
    pipeline(device, &library, vertex, fragment)
}

pub struct Gpu {
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// Draws a warped region's triangles from the texture it was drawn into.
    mesh_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// Draws a blended or masked region's triangles (`effect_fragment`).
    effect_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// Draws pictures with effects or a blend mode; `None`: not asked for.
    look_pipelines: Option<Building<LookPipelines>>,
    pub painter: Painter<Device>,
}

impl Gpu {
    /// The system's Metal device with the stage pipeline built.
    pub fn new() -> Result<Self, String> {
        let device = Device::system()?;
        let queue = device
            .newCommandQueue()
            .ok_or("could not create a Metal command queue")?;
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
            .map_err(|e| format!("could not build the stage shader: {e}"))?;
        let pipeline = |vertex, fragment| pipeline(&device, &library, vertex, fragment);
        let quads = pipeline("quad_vertex", "quad_fragment")?;
        let mesh_pipeline = pipeline("mesh_vertex", "mesh_fragment")?;
        let effect_pipeline = pipeline("mesh_vertex", "effect_fragment")?;
        Ok(Self {
            queue,
            pipeline: quads,
            mesh_pipeline,
            effect_pipeline,
            look_pipelines: None,
            painter: Painter::new(device)?,
        })
    }

    pub fn device(&self) -> &Device {
        self.painter.device()
    }

    /// Starts building what draws effects and blend modes, off this thread: cues are drawn
    /// plain until it is there.
    pub fn build_effects(&mut self) {
        self.build_effects_from(effects::METAL);
    }

    pub fn build_effects_from(&mut self, source: &'static str) {
        let device = self.device().clone();
        self.look_pipelines = Some(Building::start(move || {
            LookPipelines::build(&device, source, effects::AREA_METAL)
        }));
    }

    pub fn take_effects_events(&mut self) -> Vec<EffectsEvent> {
        self.painter.effects_events(self.look_pipelines.as_mut())
    }

    /// Waits for what draws effects.
    #[cfg(all(test, feature = "test-support"))]
    pub fn wait_for_effects(&self) -> Result<(), String> {
        let building = self.look_pipelines.as_ref().ok_or("not being built")?;
        building.wait().map(|_| ())
    }

    /// Encodes a clear to black and then what `layers` and `guides` show (`Painter::plan`) into
    /// `target`. With `see_through` the clear is transparent instead of black (a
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
        let effects = self.effects_built();
        let plan = (self.painter).plan(size, layers, guides, effects, pictures)?;
        let cb = self
            .queue
            .commandBuffer()
            .ok_or("could not create a Metal command buffer")?;
        for (texture, inside) in &plan.passes {
            self.encode(&cb, texture, true, inside)?;
        }
        self.encode(&cb, target, see_through, &plan.items)?;
        Ok(cb)
    }

    /// A render pass into `target` that first does `load` with what it holds: with a clear, to
    /// black (transparent with `clear`).
    fn begin(
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        target: &ProtocolObject<dyn MTLTexture>,
        load: MTLLoadAction,
        clear: bool,
    ) -> Result<Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>, String> {
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: colour attachment 0 always exists on a render pass descriptor.
        let a = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        a.setTexture(Some(target));
        a.setLoadAction(load);
        a.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: if clear { 0.0 } else { 1.0 },
        });
        a.setStoreAction(MTLStoreAction::Store);
        cb.renderCommandEncoderWithDescriptor(&pass)
            .ok_or_else(|| "could not create a Metal render encoder".into())
    }

    /// Encodes a pass into `target`: a clear to black (transparent when `clear`), then `items`.
    fn encode(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        target: &ProtocolObject<dyn MTLTexture>,
        clear: bool,
        items: &[Item<Texture>],
    ) -> Result<(), String> {
        let mut enc = Self::begin(cb, target, MTLLoadAction::Clear, clear)?;
        // Which pipeline is set: 0 quads, 1 meshes, 2 meshes with an effect, 3 looks, 4 passes
        // of an effect.
        let mut set = 0;
        enc.setRenderPipelineState(&self.pipeline);
        for item in items {
            match item {
                Item::Quad(quad, texture, clip) => {
                    if clip.is_empty() {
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
                        enc.setScissorRect(scissor(clip));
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
                Item::Copy { from, to } => {
                    if from.is_empty() {
                        continue;
                    }
                    // A pass cannot read what it draws into: it ends, and goes on after the copy.
                    enc.endEncoding();
                    let blit = cb
                        .blitCommandEncoder()
                        .ok_or("could not create a Metal blit encoder")?;
                    // SAFETY: `from` lies within `target` (`Painter::plan` cuts it to the pass's
                    // texture), and `to` has that texture's size and format.
                    unsafe {
                        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                            target,
                            0,
                            0,
                            MTLOrigin { x: from.x, y: from.y, z: 0 },
                            MTLSize { width: from.width, height: from.height, depth: 1 },
                            to,
                            0,
                            0,
                            MTLOrigin { x: 0, y: 0, z: 0 },
                        );
                    }
                    blit.endEncoding();
                    enc = Self::begin(cb, target, MTLLoadAction::Load, clear)?;
                    enc.setRenderPipelineState(&self.pipeline);
                    set = 0;
                }
                Item::Look {
                    quad,
                    texture,
                    clip,
                    chain,
                    below,
                } => {
                    let built = self.look_pipelines.as_ref().and_then(Building::built);
                    let (false, Some(built)) = (clip.is_empty(), built) else {
                        continue;
                    };
                    if set != 3 {
                        enc.setRenderPipelineState(&built.look);
                        set = 3;
                    }
                    // A Metal texture is the picture's own size, block-compressed ones too.
                    let quad = CoveredQuad {
                        quad: *quad,
                        covers: [1.0; 2],
                        edge: [1.0; 2],
                    };
                    let bytes = NonNull::from(&quad).cast::<c_void>();
                    let ops = NonNull::from(&**chain).cast::<c_void>();
                    // SAFETY: as a plain quad's; `CoveredQuad` is the effects shader's `Quad`
                    // (128 bytes) at buffer 0 and `ChainBytes` its `Effects` (544 bytes) at
                    // buffer 1, both plain `repr(C)` floats alive for the calls, which copy
                    // them (each under Metal's 4 KB for inline bytes); textures 0 and 1 are its
                    // `picture` and `below`.
                    unsafe {
                        enc.setScissorRect(scissor(clip));
                        enc.setVertexBytes_length_atIndex(bytes, size_of::<CoveredQuad>(), 0);
                        enc.setFragmentBytes_length_atIndex(bytes, size_of::<CoveredQuad>(), 0);
                        enc.setFragmentBytes_length_atIndex(ops, size_of::<ChainBytes>(), 1);
                        enc.setFragmentTexture_atIndex(Some(texture), 0);
                        enc.setFragmentTexture_atIndex(Some(below), 1);
                        enc.drawPrimitives_vertexStart_vertexCount(
                            MTLPrimitiveType::TriangleStrip,
                            0,
                            4,
                        );
                    }
                }
                Item::Area {
                    bytes,
                    textures: [source, own],
                    clip,
                } => {
                    let built = self.look_pipelines.as_ref().and_then(Building::built);
                    let (false, Some(built)) = (clip.is_empty(), built) else {
                        continue;
                    };
                    if set != 4 {
                        enc.setRenderPipelineState(&built.area);
                        set = 4;
                    }
                    let bytes = NonNull::from(bytes).cast::<c_void>();
                    // SAFETY: `AreaBytes` is the passes' shader's `Area` (48 bytes) at buffer 0,
                    // plain `repr(C)` floats alive for the call, which copies them; textures 0
                    // and 1 are its `source` and `own`, neither the target (`Work::new`); its
                    // vertex shader makes a strip of 4 vertices and reads no buffer; the scissor
                    // rect lies within the target (`Work::new` cuts it to the texture's size).
                    unsafe {
                        enc.setScissorRect(scissor(clip));
                        enc.setFragmentBytes_length_atIndex(bytes, size_of::<AreaBytes>(), 0);
                        enc.setFragmentTexture_atIndex(Some(source), 0);
                        enc.setFragmentTexture_atIndex(Some(own), 1);
                        enc.drawPrimitives_vertexStart_vertexCount(
                            MTLPrimitiveType::TriangleStrip,
                            0,
                            4,
                        );
                    }
                }
                Item::Mesh {
                    corners,
                    texture,
                    clip,
                    effect,
                } => {
                    if clip.is_empty() || corners.is_empty() {
                        continue;
                    }
                    let bytes = NonNull::new(corners.as_ptr().cast_mut().cast::<c_void>())
                        .ok_or("no warp corners")?;
                    // SAFETY: `corners` is `MeshBytes`, plain `repr(C)` floats laid out as the
                    // shader's `MeshV` (32 bytes: a float4 and two float2), alive for the call;
                    // Metal copies the bytes into the new buffer before returning.
                    let buffer = unsafe {
                        self.device().newBufferWithBytes_length_options(
                            bytes,
                            size_of::<MeshBytes>() * corners.len(),
                            MTLResourceOptions::StorageModeShared,
                        )
                    }
                    .ok_or("could not create a warp buffer")?;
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
                        // the shader's `Blend` (624 bytes: 37 float4, two float2, four floats),
                        // alive for the call (Metal copies inline bytes); buffer 1 is the
                        // shader's `Blend`, texture 1 its `mask`.
                        unsafe {
                            enc.setFragmentBytes_length_atIndex(bytes, size_of::<BlendBytes>(), 1);
                            enc.setFragmentTexture_atIndex(Some(mask), 1);
                        }
                    }
                    // SAFETY: `buffer` holds `corners`, `MeshBytes` (the shader's `MeshV`), made
                    // from them just before; texture index 0 is the shader's `tex`; the
                    // scissor lies within the target (`scissor` clamps it); a triangle list of
                    // its vertices (a multiple of three) reads only those.
                    unsafe {
                        enc.setScissorRect(scissor(clip));
                        enc.setVertexBuffer_offset_atIndex(Some(&buffer), 0, 0);
                        enc.setFragmentTexture_atIndex(Some(texture), 0);
                        enc.drawPrimitives_vertexStart_vertexCount(
                            MTLPrimitiveType::Triangle,
                            0,
                            corners.len(),
                        );
                    }
                }
            }
        }
        enc.endEncoding();
        Ok(())
    }

    /// Draws `layers` offscreen on a target of `size` (scaled down to at most
    /// `MAX_PROBE_SIDE` a side) and reads the colour (RGBA) at `points` (fractions of the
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

    fn effects_built(&self) -> bool {
        (self.look_pipelines.as_ref()).is_some_and(|b| b.built().is_some())
    }

    /// [`Painter::prepare`], for the draws that follow.
    pub fn prepare(&mut self, on: &[OnShow<'_>], pictures: &mut Pictures<'_>) {
        let effects = self.effects_built();
        self.painter.prepare(on, effects, pictures);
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
        let (w, h) = paint::probe_size(size);
        let target = self.device().make(
            (w, h),
            MTLPixelFormat::BGRA8Unorm,
            MTLTextureUsage::RenderTarget,
            Some(MTLStorageMode::Private),
        )?;
        let bytes = w * h * 4;
        let buffer = self
            .device()
            .newBufferWithLength_options(bytes, MTLResourceOptions::StorageModeShared)
            .ok_or("could not create the probe buffer")?;
        self.painter.draw_on("probe");
        let shown = (target_key("probe"), (w as u32, h as u32), layers);
        self.prepare(&[shown], pictures);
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
        self.painter.sent(cb.clone());
        cb.commit();
        cb.waitUntilCompleted();
        if let Some(e) = cb.error() {
            return Err(format!("the GPU failed the probe: {e}"));
        }
        // SAFETY: a shared buffer of `bytes` bytes the finished command buffer wrote; nothing
        // else writes it while this slice lives.
        let px =
            unsafe { std::slice::from_raw_parts(buffer.contents().as_ptr().cast::<u8>(), bytes) };
        Ok(paint::read_points(px, (w, h), w * 4, points))
    }
}
