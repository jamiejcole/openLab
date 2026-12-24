// SPDX-License-Identifier: GPL-3.0-or-later

//! Drawing a stage with Direct3D 11: clear to black, then each picture on it as a textured quad
//! (what is drawn where is `platform::paint`'s).
//! The same draw goes to an output window's back buffer or to an offscreen texture a probe reads.
//! A computer without a graphics card (or a virtual machine) draws with Windows' own software
//! renderer.

use std::ffi::c_void;

use openlab_core::video_probe::MAX_VIDEO_PIXELS;
use windows::Win32::Foundation::{HMODULE, RECT, TRUE};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_ASYNC_GETDATA_DONOTFLUSH, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_FLAG,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_VERTEX_BUFFER,
    D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BOX,
    D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_CPU_ACCESS_WRITE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_FILTER,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_INPUT_ELEMENT_DESC,
    D3D11_INPUT_PER_VERTEX_DATA, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_QUERY,
    D3D11_QUERY_DATA_TIMESTAMP_DISJOINT, D3D11_QUERY_DESC, D3D11_QUERY_EVENT,
    D3D11_QUERY_TIMESTAMP, D3D11_QUERY_TIMESTAMP_DISJOINT, D3D11_RASTERIZER_DESC,
    D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
    D3D11_USAGE_IMMUTABLE, D3D11_VIEWPORT, D3D11CreateDevice, ID3D11BlendState, ID3D11Buffer,
    ID3D11Device, ID3D11DeviceContext, ID3D11InputLayout, ID3D11PixelShader, ID3D11Query,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader,
};
#[cfg(feature = "test-support")]
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_BC1_UNORM, DXGI_FORMAT_BC3_UNORM,
    DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIDevice,
};
use windows::core::{BOOL, Interface, PCSTR, s};

use crate::effects::{self, AreaBytes, ChainBytes};
use crate::host::{EffectsEvent, Guide, Layer};
#[cfg(feature = "test-support")]
use crate::load::target_key;
use crate::platform::building::Building;
use crate::platform::paint::{
    self, BlendBytes, Clip, CoveredQuad, Graphics, Item, MeshBytes, OnShow, Painter, QuadBytes,
    TextureFormat,
};

/// A texture the stage drawing samples, and may draw into.
#[derive(Clone)]
pub struct Texture {
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    /// Set for a texture a pass draws into.
    target: Option<ID3D11RenderTargetView>,
    format: TextureFormat,
    size: (u32, u32),
    /// How much of the texture the picture covers: a block-compressed texture's sides are whole
    /// blocks, the picture's need not be.
    covers: [f32; 2],
    /// The furthest place sampled, half a pixel inside the picture's edge: what pads the last
    /// blocks never shows.
    edge: [f32; 2],
}

/// Where a cue's picture comes from when a stage is drawn.
pub type Pictures<'a> = dyn paint::Pictures<Texture> + 'a;

/// The Direct3D device, as the drawing and the pictures make textures on it.
#[derive(Clone)]
pub struct Device {
    d3d: ID3D11Device,
    context: ID3D11DeviceContext,
}

/// The end of a draw, as the graphics card gets to it: until then it holds the memory of every
/// texture drawn with, one let go too. (A texture may be written meanwhile: the driver keeps its
/// old pixels for the draws already given to it.)
pub struct Fence {
    context: ID3D11DeviceContext,
    query: ID3D11Query,
    clock: Option<Clock>,
}

/// What a draw is timed by: the card's clock as it comes to the draw's start and to its end, and
/// how fast that clock runs meanwhile.
struct Clock {
    whole: ID3D11Query,
    start: ID3D11Query,
    end: ID3D11Query,
}

/// What a call that fills an out parameter gave.
fn made<T>(what: Option<T>, name: &str) -> Result<T, String> {
    what.ok_or_else(|| format!("could not create {name}"))
}

/// A Direct3D device on the graphics card, or else on Windows' software renderer.
fn create(
    driver: D3D_DRIVER_TYPE,
) -> Result<(ID3D11Device, ID3D11DeviceContext), windows::core::Error> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let (mut device, mut context) = (None, None);
    // SAFETY: the out parameters are locals alive for the call; no adapter or software module.
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    match (device, context) {
        (Some(d), Some(c)) => Ok((d, c)),
        _ => Err(windows::core::Error::empty()),
    }
}

impl Device {
    /// The main graphics card's device, or the software renderer's.
    pub fn system() -> Result<Self, String> {
        let (d3d, context) = create(D3D_DRIVER_TYPE_HARDWARE)
            .or_else(|_| create(D3D_DRIVER_TYPE_WARP))
            .map_err(|e| format!("this computer has no usable graphics ({e})"))?;
        Ok(Self { d3d, context })
    }

    pub fn d3d(&self) -> &ID3D11Device {
        &self.d3d
    }

    /// How many bytes of the card's own memory (an integrated one's: of the computer's) this
    /// process may use now; `None` where Microsoft's software renderer stands in for a card.
    pub fn memory(&self) -> Option<u64> {
        let mut now = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain calls on live COM objects; `now` is alive for the last.
        unsafe {
            let card = self.d3d.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()?;
            if card.GetDesc().ok()?.VendorId == 0x1414 {
                return None;
            }
            (card.cast::<IDXGIAdapter3>().ok()?)
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut now)
                .ok()?;
        }
        Some(now.Budget).filter(|bytes| *bytes > 0)
    }

    /// Why the graphics card was lost (its driver restarted or was updated, or the card was
    /// taken away); `None`: it is there. Everything made on a lost device is gone.
    pub fn lost(&self) -> Option<String> {
        // SAFETY: a plain query of a live device.
        unsafe { self.d3d.GetDeviceRemovedReason() }
            .err()
            .map(|e| e.to_string())
    }

    /// A texture of `size` in `format`, with `pixels` (rows of so many bytes) if it never
    /// changes.
    fn make(
        &self,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
        bind: D3D11_BIND_FLAG,
        pixels: Option<(&[u8], u32)>,
    ) -> Result<ID3D11Texture2D, String> {
        // An older card takes less, and says so itself.
        if width == 0 || height == 0 || width > MAX_VIDEO_PIXELS || height > MAX_VIDEO_PIXELS {
            return Err(format!("no texture can be {width} x {height} pixels"));
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: if pixels.is_some() {
                D3D11_USAGE_IMMUTABLE
            } else {
                D3D11_USAGE_DEFAULT
            },
            BindFlags: bind.0 as u32,
            ..Default::default()
        };
        let data = pixels.map(|(px, stride)| D3D11_SUBRESOURCE_DATA {
            pSysMem: px.as_ptr().cast::<c_void>(),
            SysMemPitch: stride,
            SysMemSlicePitch: 0,
        });
        let mut texture = None;
        // SAFETY: the description and the initial pixels (whole rows of the texture, the
        // callers' checks) are alive for the call, which copies them.
        unsafe {
            (self.d3d).CreateTexture2D(
                &desc,
                data.as_ref().map(std::ptr::from_ref),
                Some(&mut texture),
            )
        }
        .map_err(|e| format!("could not create a texture: {e}"))?;
        made(texture, "a texture")
    }

    fn view(&self, texture: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView, String> {
        let mut view = None;
        // SAFETY: a live texture made to be sampled; the default view of it.
        unsafe { (self.d3d).CreateShaderResourceView(texture, None, Some(&mut view)) }
            .map_err(|e| format!("could not create a texture view: {e}"))?;
        made(view, "a texture view")
    }

    /// The view a pass draws into `texture` through.
    pub fn target_view(&self, texture: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView, String> {
        let mut view = None;
        // SAFETY: a live texture made to be drawn into; the default view of it.
        unsafe { (self.d3d).CreateRenderTargetView(texture, None, Some(&mut view)) }
            .map_err(|e| format!("could not create a render target: {e}"))?;
        made(view, "a render target")
    }

    fn buffer<T: Copy>(
        &self,
        bind: D3D11_BIND_FLAG,
        holds: &[T],
        dynamic: bool,
    ) -> Result<ID3D11Buffer, String> {
        let bytes = u32::try_from(size_of_val(holds)).map_err(|_| "a buffer too large")?;
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: bytes,
            Usage: if dynamic {
                D3D11_USAGE_DYNAMIC
            } else {
                D3D11_USAGE_IMMUTABLE
            },
            BindFlags: bind.0 as u32,
            CPUAccessFlags: if dynamic {
                D3D11_CPU_ACCESS_WRITE.0 as u32
            } else {
                0
            },
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: holds.as_ptr().cast::<c_void>(),
            ..Default::default()
        };
        let mut buffer = None;
        // SAFETY: the description and `holds` (`bytes` bytes of plain numbers) are alive for the
        // call, which copies them.
        unsafe { (self.d3d).CreateBuffer(&desc, Some(&data), Some(&mut buffer)) }
            .map_err(|e| format!("could not create a buffer: {e}"))?;
        made(buffer, "a buffer")
    }

    /// Replaces what the dynamic `buffer` holds with `value`.
    fn fill<T: Copy>(&self, buffer: &ID3D11Buffer, value: &T) -> Result<(), String> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: `buffer` is dynamic and was made from a `T` (`Gpu::new`), so the mapped
        // memory holds one; the value is plain numbers.
        unsafe {
            (self.context)
                .Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .map_err(|e| format!("could not write a buffer: {e}"))?;
            mapped.pData.cast::<T>().write_unaligned(*value);
            (self.context).Unmap(buffer, 0);
        }
        Ok(())
    }
}

fn pixel_format(format: TextureFormat) -> DXGI_FORMAT {
    match format {
        TextureFormat::Bgra => DXGI_FORMAT_B8G8R8A8_UNORM,
        TextureFormat::Bc1 => DXGI_FORMAT_BC1_UNORM,
        TextureFormat::Bc3 => DXGI_FORMAT_BC3_UNORM,
    }
}

impl Device {
    fn query(&self, kind: D3D11_QUERY) -> Option<ID3D11Query> {
        let desc = D3D11_QUERY_DESC {
            Query: kind,
            MiscFlags: 0,
        };
        let mut query = None;
        // SAFETY: a plain description and an out parameter alive for the call.
        unsafe { self.d3d.CreateQuery(&desc, Some(&mut query)) }.ok()?;
        query
    }

    /// Starts timing what is drawn from here to [`Device::fence`]; `None`: it is not timed.
    fn clock(&self) -> Option<Clock> {
        let clock = Clock {
            whole: self.query(D3D11_QUERY_TIMESTAMP_DISJOINT)?,
            start: self.query(D3D11_QUERY_TIMESTAMP)?,
            end: self.query(D3D11_QUERY_TIMESTAMP)?,
        };
        // SAFETY: queries just made on this context's device. The first is ended in `fence`,
        // before another is begun (`Gpu::draw`); a time stamp has an end alone.
        unsafe {
            self.context.Begin(&clock.whole);
            self.context.End(&clock.start);
        }
        Some(clock)
    }

    /// A [`Fence`] after all that was drawn so far, timed by `clock`; `None` when none can be
    /// made.
    fn fence(&self, clock: Option<Clock>) -> Option<Fence> {
        if let Some(clock) = &clock {
            // SAFETY: queries of this context's device, `whole` begun in `Device::clock`.
            unsafe {
                self.context.End(&clock.end);
                self.context.End(&clock.whole);
            }
        }
        let query = self.query(D3D11_QUERY_EVENT)?;
        // SAFETY: an event query just made on this context's device; it has an end alone.
        unsafe { self.context.End(&query) };
        Some(Fence {
            context: self.context.clone(),
            query,
            clock,
        })
    }
}

/// What `query` answers with, if the card has come to it; never waits for it.
///
/// # Safety
/// `T` is the type Direct3D answers a query of this kind with.
unsafe fn answer<T: Default>(context: &ID3D11DeviceContext, query: &ID3D11Query) -> Option<T> {
    // Zeroes stand for "not yet": the call tells that by a success of its own, which the
    // bindings do not give. The callers check for them.
    let mut answer = T::default();
    // SAFETY: `answer` is of the size given and alive for the call; the caller's word for its
    // type. Both objects are of one device, used on its own thread.
    unsafe {
        context.GetData(
            query,
            Some((&raw mut answer).cast()),
            size_of::<T>() as u32,
            D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
        )
    }
    .ok()?;
    Some(answer)
}

impl Graphics for Device {
    type Texture = Texture;
    type Fence = Fence;

    fn done(Fence { context, query, .. }: &Fence) -> bool {
        let mut done = BOOL::default();
        // SAFETY: `done` is the BOOL an event query answers with, of the size given, alive for
        // the call; both objects are of one device, used on its own thread.
        let asked = unsafe {
            context.GetData(
                query,
                Some((&raw mut done).cast()),
                size_of::<BOOL>() as u32,
                0,
            )
        };
        // "Not yet" is no error: only the answer tells. A lost device draws nothing more.
        asked.is_err() || done.as_bool()
    }

    fn times(Fence { context, clock, .. }: &Fence) -> Option<(f64, f64)> {
        let Clock { whole, start, end } = clock.as_ref()?;
        // SAFETY: a disjoint query answers with that structure, a time stamp with a number.
        let (whole, start, end) = unsafe {
            (
                answer::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>(context, whole)?,
                answer::<u64>(context, start)?,
                answer::<u64>(context, end)?,
            )
        };
        // Disjoint: the clock changed its speed meanwhile, as a laptop's may.
        let known = whole.Frequency > 0 && !whole.Disjoint.as_bool() && start > 0 && end > 0;
        let seconds = |ticks: u64| ticks as f64 / whole.Frequency as f64;
        known.then(|| (seconds(start), seconds(end)))
    }

    fn empty(&self, width: usize, height: usize, format: TextureFormat) -> Result<Texture, String> {
        let side = |n: usize| u32::try_from(n).map_err(|_| "a texture too large");
        let size = (side(width)?, side(height)?);
        // Direct3D makes block-compressed textures only of whole blocks.
        let whole = match format {
            TextureFormat::Bgra => size,
            TextureFormat::Bc1 | TextureFormat::Bc3 => (
                size.0.next_multiple_of(4).max(4),
                size.1.next_multiple_of(4).max(4),
            ),
        };
        let texture = self.make(
            whole,
            pixel_format(format),
            D3D11_BIND_SHADER_RESOURCE,
            None,
        )?;
        let of = |part: f32| {
            [
                (size.0 as f32 - part) / whole.0 as f32,
                (size.1 as f32 - part) / whole.1 as f32,
            ]
        };
        Ok(Texture {
            view: self.view(&texture)?,
            texture,
            target: None,
            format,
            size,
            covers: of(0.0),
            edge: if whole == size { [1.0; 2] } else { of(0.5) },
        })
    }

    fn format(texture: &Texture) -> TextureFormat {
        texture.format
    }

    fn replace(
        &self,
        texture: &Texture,
        size: (u32, u32),
        px: &mut [u8],
        stride: usize,
    ) -> Result<(), String> {
        if texture.size != size
            || !(texture.format).holds((size.0 as usize, size.1 as usize), px, stride)
        {
            return Err("a frame of the wrong size".into());
        }
        let pitch = u32::try_from(stride).map_err(|_| "a frame of the wrong size")?;
        // SAFETY: `px` holds every row of the texture's format at its size, `pitch` bytes apart
        // (checked above: `holds`, which counts whole blocks as the texture's sides do);
        // Direct3D copies them before returning.
        unsafe {
            (self.context).UpdateSubresource(
                &texture.texture,
                0,
                None,
                px.as_ptr().cast::<c_void>(),
                pitch,
                0,
            );
        }
        Ok(())
    }

    fn grey(&self, width: usize, height: usize, px: &[u8]) -> Result<Texture, String> {
        let side = |n: usize| u32::try_from(n).map_err(|_| "a mask too large");
        let size = (side(width)?, side(height)?);
        if width.checked_mul(height) != Some(px.len()) || px.is_empty() {
            return Err("mask pixels of the wrong size".into());
        }
        let texture = self.make(
            size,
            DXGI_FORMAT_R8_UNORM,
            D3D11_BIND_SHADER_RESOURCE,
            Some((px, size.0)),
        )?;
        Ok(Texture {
            view: self.view(&texture)?,
            texture,
            target: None,
            format: TextureFormat::Bgra,
            size,
            covers: [1.0; 2],
            edge: [1.0; 2],
        })
    }

    fn target(&self, size: (u32, u32)) -> Result<Texture, String> {
        let texture = self.make(
            size,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
            None,
        )?;
        Ok(Texture {
            view: self.view(&texture)?,
            target: Some(self.target_view(&texture)?),
            texture,
            format: TextureFormat::Bgra,
            size,
            covers: [1.0; 2],
            edge: [1.0; 2],
        })
    }

    fn widest(&self) -> u32 {
        // By Direct3D's table of feature levels.
        if runs_look_shaders(&self.d3d) {
            MAX_VIDEO_PIXELS
        } else {
            8192
        }
    }

    fn free(&self) {
        // SAFETY: plain calls on this thread's own context. Direct3D puts off destroying what is
        // let go until a flush, and keeps what is still bound; every pass sets all its state.
        unsafe {
            self.context.ClearState();
            self.context.Flush();
        }
    }

    fn label(text: &str, height: u32, colour: [u8; 3]) -> Result<((u32, u32), Vec<u8>), String> {
        super::text::label(text, height, colour)
    }
}

/// One quad: four corners (top left, top right, bottom left, bottom right; normalised device
/// coordinates, homogeneous: a turned picture's corners carry their depth, so the texture is
/// spread over it in perspective and what lies behind the eye is clipped) and the texture
/// coordinates at each, sampled smooth or nearest-neighbour. The colour sampled is made
/// premultiplied RGBA first (`paint::Colour`'s mode): straight alpha is multiplied in, colour alone is
/// made opaque, and HAP Q's scaled YCoCg (the format's published conversion) becomes opaque RGB.
/// The whole colour is then scaled by the opacity and blended "over": a pixel the file leaves
/// transparent stays so.
const SHADER: &str = r#"
cbuffer QuadData : register(b0) {
    float4 q_pos[4]; float4 q_uv[2];
    float q_opacity; float q_smooth; float q_mode; float q_pad;
    float2 q_covers; float2 q_edge;
};
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
Texture2D<float4> tex : register(t0);
Texture2D<float4> mask : register(t1);
SamplerState linear_s : register(s0);
SamplerState nearest_s : register(s1);
V quad_vertex(uint vid : SV_VertexID) {
    V o;
    o.pos = q_pos[vid];
    float4 pair = q_uv[vid / 2];
    o.uv = (vid % 2 == 0 ? pair.xy : pair.zw) * q_covers;
    return o;
}
float4 quad_fragment(V i) : SV_Target {
    float2 at = min(i.uv, q_edge);
    float4 c = q_smooth > 0.5 ? tex.SampleLevel(linear_s, at, 0) : tex.SampleLevel(nearest_s, at, 0);
    if (q_mode > 2.5) {
        c.a = 1.0;
    } else if (q_mode > 1.5) {
        float scale = c.b * (255.0 / 8.0) + 1.0;
        float co = (c.r - 128.0 / 255.0) / scale;
        float cg = (c.g - 128.0 / 255.0) / scale;
        float y = c.a;
        c = float4(saturate(float3(y + co - cg, y + cg, y - co - cg)), 1.0);
    } else if (q_mode > 0.5) {
        c.rgb *= c.a;
    }
    return c * q_opacity;
}
struct MeshV { float4 pos : POSITION; float2 uv : TEXCOORD0; };
V mesh_vertex(MeshV v) {
    V o;
    o.pos = v.pos;
    o.uv = v.uv;
    return o;
}
float4 mesh_fragment(V i) : SV_Target { return tex.SampleLevel(linear_s, i.uv, 0); }

// A region with edge blends or its stage's mask: drawn as a warped region is (unwarped into a
// texture, then through its triangles, two for an unwarped one), each texel scaled by the
// region's blend share at its stage point and the mask's grey there. The blend is
// `openlab_core::blend_factor`'s maths. `b_region` is the region in stage pixels (x, y, w, h).
cbuffer Blend : register(b1) {
    float4 b_edges[16]; float4 b_widths[16]; float4 b_autos[4]; float4 b_region; float2 b_stage;
    float b_count; float b_own; float b_gamma; float b_blended; float2 b_pad;
};
float side(float d, float w) { return w > 0.0 ? clamp(d / w, 0.0, 1.0) : 1.0; }
bool covers(float4 e, float2 p) { return p.x >= e.x && p.x <= e.z && p.y >= e.y && p.y <= e.w; }
bool is_auto(int i) { return b_autos[i / 4][i % 4] > 0.5; }
bool blends(int i) { return any(b_widths[i] > 0.0); }
float ramp(float4 e, float4 w, float2 p) {
    if (!covers(e, p)) { return 0.0; }
    return side(p.y - e.y, w.x) * side(p.x - e.x, w.y) * side(e.z - p.x, w.z) * side(e.w - p.y, w.w);
}
// How far `p` is, across `depth`, from the part of `e`'s side `s` that `o` reaches past
// (`crossed` in the blend maths); 1 where `o` does not cross that side.
float crossed(float4 e, float4 o, int s, float2 p) {
    float lx = max(e.x, o.x), hx = min(e.z, o.z), ly = max(e.y, o.y), hy = min(e.w, o.w);
    float2 a = 0.0, z = 0.0; float depth = 0.0;
    if (s == 0 && o.y < e.y && e.y < o.w) { a = float2(lx, e.y); z = float2(hx, e.y); depth = min(e.w, o.w) - e.y; }
    else if (s == 1 && o.x < e.x && e.x < o.z) { a = float2(e.x, ly); z = float2(e.x, hy); depth = min(e.z, o.z) - e.x; }
    else if (s == 2 && o.x < e.z && e.z < o.z) { a = float2(e.z, ly); z = float2(e.z, hy); depth = e.z - max(e.x, o.x); }
    else if (s == 3 && o.y < e.w && e.w < o.w) { a = float2(lx, e.w); z = float2(hx, e.w); depth = e.w - max(e.y, o.y); }
    else { return 1.0; }
    if ((z.x - a.x) + (z.y - a.y) <= 0.0 || depth <= 0.0) { return 1.0; }
    float2 d = max(max(a - p, p - z), float2(0.0, 0.0));
    return clamp(length(d) / depth, 0.0, 1.0);
}
float weight(int i, float2 p) {
    if (!is_auto(i)) { return ramp(b_edges[i], b_widths[i], p); }
    if (!covers(b_edges[i], p)) { return 0.0; }
    float w = 1.0;
    [loop] for (int j = 0; j < int(b_count) && j < 16; j++) {
        if (j != i && blends(j)) {
            [loop] for (int s = 0; s < 4; s++) { w = min(w, crossed(b_edges[i], b_edges[j], s, p)); }
        }
    }
    return w;
}
float4 effect_fragment(V v) : SV_Target {
    float4 c = tex.SampleLevel(linear_s, v.uv, 0);
    float2 p = b_region.xy + v.uv * b_region.zw;
    float f = 1.0;
    int own = int(b_own);
    if (b_blended > 0.5) {
        float share = 0.0;
        if (covers(b_edges[own], p)) {
            float mine = weight(own, p);
            float sum = 0.0;
            bool others = false;
            [loop] for (int i = 0; i < int(b_count) && i < 16; i++) {
                if (i != own && blends(i) && covers(b_edges[i], p)) {
                    others = true;
                    sum += weight(i, p);
                }
            }
            if (others) { share = mine + sum > 0.0 ? mine / max(mine + sum, 1e-12) : 0.0; }
            else { share = is_auto(own) ? 1.0 : mine; }
        }
        f = share > 0.0 ? pow(share, b_gamma) : 0.0;
    }
    float m = mask.SampleLevel(linear_s, p / b_stage, 0).r;
    return c * (f * m);
}
"#;

/// `entry` of the shader text `source` compiled for `target` (a shader model).
fn compile(source: &str, entry: PCSTR, target: PCSTR) -> Result<Vec<u8>, String> {
    let (mut code, mut errors) = (None, None);
    // SAFETY: the source is a string alive for the call, its length given; the names are
    // null-terminated literals; no macros and no includes.
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast::<c_void>(),
            source.len(),
            s!("stage"),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = result {
        let said = errors.map(|b: ID3DBlob| String::from_utf8_lossy(&blob(&b)).into_owned());
        return Err(format!(
            "could not build the stage shader: {e}: {}",
            said.unwrap_or_default().trim()
        ));
    }
    Ok(blob(&made(code, "the stage shader")?))
}

fn blob(b: &ID3DBlob) -> Vec<u8> {
    // SAFETY: a blob's buffer holds its size in bytes for as long as the blob lives.
    unsafe {
        std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec()
    }
}

/// The bytes `quad` is drawn from `texture` with.
fn covered(quad: &QuadBytes, texture: &Texture) -> CoveredQuad {
    CoveredQuad {
        quad: *quad,
        covers: texture.covers,
        edge: texture.edge,
    }
}

/// Copies the part `from` of `source` to the top left of `to`.
fn copy(context: &ID3D11DeviceContext, source: &ID3D11Texture2D, from: &Clip, to: &Texture) {
    let side = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let part = D3D11_BOX {
        left: side(from.x),
        top: side(from.y),
        front: 0,
        right: side(from.x + from.width),
        bottom: side(from.y + from.height),
        back: 1,
    };
    // SAFETY: plain calls on this thread's own context. `from` lies within `source`
    // (`Painter::plan` cuts it to the pass's texture) and `to` has that texture's size and
    // format; `to` is not left bound from the draw before, which read it.
    unsafe {
        context.PSSetShaderResources(1, Some(&[None]));
        context.CopySubresourceRegion(&to.texture, 0, 0, 0, 0, source, 0, Some(&part));
    }
}

/// Whether `d3d`'s graphics card runs shader model 5.0, as the effects shader is.
fn runs_look_shaders(d3d: &ID3D11Device) -> bool {
    // SAFETY: a plain query of a live device.
    let level = unsafe { d3d.GetFeatureLevel() };
    level.0 >= D3D_FEATURE_LEVEL_11_0.0
}

/// A vertex and a pixel shader made together.
struct Shaders {
    vertex: ID3D11VertexShader,
    fragment: ID3D11PixelShader,
}

/// The shaders drawing pictures with effects and blend modes.
struct LookShaders {
    /// A picture with the effects of its single pixels and its blend mode.
    look: Shaders,
    /// A pass of an effect that reads a pixel's surroundings.
    area: Shaders,
}

impl LookShaders {
    /// From the Direct3D texts of the two, on `d3d`.
    fn build(d3d: &ID3D11Device, look: &str, area: &str) -> Result<Self, String> {
        // Asked again: this may be the card that came in another's place.
        if !runs_look_shaders(d3d) {
            return Err("this computer's graphics card is too old for them (Direct3D 11)".into());
        }
        Ok(Self {
            look: Shaders::build(d3d, look, [s!("effects_vertex"), s!("effects_fragment")])?,
            area: Shaders::build(d3d, area, [s!("area_vertex"), s!("area_fragment")])?,
        })
    }
}

impl Shaders {
    /// From the Direct3D text `source` with its entry points for vertices and pixels.
    fn build(d3d: &ID3D11Device, source: &str, entries: [PCSTR; 2]) -> Result<Self, String> {
        let failed = |e: windows::core::Error| format!("could not make the effects shader: {e}");
        let [vertices, pixels] = entries;
        let (mut vertex, mut fragment) = (None, None);
        let code = compile(source, vertices, s!("vs_5_0"))?;
        // SAFETY: bytecode the compiler just made for a vertex shader; the device may be used
        // from any thread (it was not made single-threaded).
        unsafe { d3d.CreateVertexShader(&code, None, Some(&mut vertex)) }.map_err(failed)?;
        let code = compile(source, pixels, s!("ps_5_0"))?;
        // SAFETY: as above, for a pixel shader.
        unsafe { d3d.CreatePixelShader(&code, None, Some(&mut fragment)) }.map_err(failed)?;
        Ok(Self {
            vertex: made(vertex, "a vertex shader")?,
            fragment: made(fragment, "a pixel shader")?,
        })
    }
}

pub struct Gpu {
    quad_vertex: ID3D11VertexShader,
    quad_fragment: ID3D11PixelShader,
    mesh_vertex: ID3D11VertexShader,
    mesh_layout: ID3D11InputLayout,
    /// Draws a warped region's triangles from the texture it was drawn into.
    mesh_fragment: ID3D11PixelShader,
    /// Draws a blended or masked region's triangles.
    effect_fragment: ID3D11PixelShader,
    quad_data: ID3D11Buffer,
    blend_data: ID3D11Buffer,
    look_data: ID3D11Buffer,
    area_data: ID3D11Buffer,
    /// Draws pictures with effects or a blend mode; `None`: not asked for.
    look_shaders: Option<Building<LookShaders>>,
    /// Smooth, then nearest-neighbour.
    samplers: [Option<ID3D11SamplerState>; 2],
    over: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    pub painter: Painter<Device>,
}

impl Gpu {
    /// The system's Direct3D device with the stage pipeline built.
    pub fn new() -> Result<Self, String> {
        let device = Device::system()?;
        let d3d = device.d3d.clone();
        let failed = |e: windows::core::Error| format!("could not build the stage pipeline: {e}");
        let pixel = |entry: PCSTR| {
            let code = compile(SHADER, entry, s!("ps_4_0"))?;
            let mut shader = None;
            // SAFETY: bytecode the compiler just made for a pixel shader.
            unsafe { d3d.CreatePixelShader(&code, None, Some(&mut shader)) }.map_err(failed)?;
            made(shader, "a pixel shader")
        };
        let vertex = |entry: PCSTR| {
            let code = compile(SHADER, entry, s!("vs_4_0"))?;
            let mut shader = None;
            // SAFETY: bytecode the compiler just made for a vertex shader.
            unsafe { d3d.CreateVertexShader(&code, None, Some(&mut shader)) }.map_err(failed)?;
            Ok::<_, String>((made(shader, "a vertex shader")?, code))
        };
        let (quad_vertex, _) = vertex(s!("quad_vertex"))?;
        let (mesh_vertex, mesh_code) = vertex(s!("mesh_vertex"))?;
        let element = |name: PCSTR, format: DXGI_FORMAT, offset: u32| D3D11_INPUT_ELEMENT_DESC {
            SemanticName: name,
            SemanticIndex: 0,
            Format: format,
            InputSlot: 0,
            AlignedByteOffset: offset,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        };
        // `MeshBytes`: a float4 and two float2, the second unused.
        let elements = [
            element(s!("POSITION"), DXGI_FORMAT_R32G32B32A32_FLOAT, 0),
            element(s!("TEXCOORD"), DXGI_FORMAT_R32G32_FLOAT, 16),
        ];
        let mut layout = None;
        // SAFETY: the elements' names are null-terminated literals; the bytecode is the vertex
        // shader they feed.
        unsafe { d3d.CreateInputLayout(&elements, &mesh_code, Some(&mut layout)) }
            .map_err(failed)?;
        let sampler = |filter: D3D11_FILTER| {
            let desc = D3D11_SAMPLER_DESC {
                Filter: filter,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxAnisotropy: 1,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut made = None;
            // SAFETY: a plain description alive for the call.
            unsafe { d3d.CreateSamplerState(&desc, Some(&mut made)) }.map_err(failed)?;
            Ok::<_, String>(made)
        };
        let samplers = [
            sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR)?,
            sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?,
        ];
        // Premultiplied "over": the shader has scaled the whole colour by the opacity.
        let mut desc = D3D11_BLEND_DESC::default();
        if let Some(first) = desc.RenderTarget.first_mut() {
            *first = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: TRUE,
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
        }
        let mut over = None;
        // SAFETY: a plain description alive for the call.
        unsafe { d3d.CreateBlendState(&desc, Some(&mut over)) }.map_err(failed)?;
        let desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: TRUE,
            ScissorEnable: TRUE,
            ..Default::default()
        };
        let mut raster = None;
        // SAFETY: a plain description alive for the call.
        unsafe { d3d.CreateRasterizerState(&desc, Some(&mut raster)) }.map_err(failed)?;
        // SAFETY: both are plain numbers, for which all zeroes are values.
        let (quad, blend): (CoveredQuad, BlendBytes) = unsafe { std::mem::zeroed() };
        Ok(Self {
            quad_vertex,
            quad_fragment: pixel(s!("quad_fragment"))?,
            mesh_vertex,
            mesh_layout: made(layout, "an input layout")?,
            mesh_fragment: pixel(s!("mesh_fragment"))?,
            effect_fragment: pixel(s!("effect_fragment"))?,
            quad_data: device.buffer(D3D11_BIND_CONSTANT_BUFFER, &[quad], true)?,
            blend_data: device.buffer(D3D11_BIND_CONSTANT_BUFFER, &[blend], true)?,
            look_data: device.buffer(D3D11_BIND_CONSTANT_BUFFER, &[ChainBytes::default()], true)?,
            area_data: device.buffer(D3D11_BIND_CONSTANT_BUFFER, &[AreaBytes::default()], true)?,
            look_shaders: None,
            samplers,
            over: made(over, "a blend state")?,
            raster: made(raster, "a rasterizer state")?,
            painter: Painter::new(device)?,
        })
    }

    pub fn device(&self) -> &Device {
        self.painter.device()
    }

    /// Whether this graphics card can draw effects and blend modes.
    pub fn draws_effects(&self) -> bool {
        runs_look_shaders(&self.device().d3d)
    }

    /// Starts building what draws effects and blend modes, off this thread: cues are drawn
    /// plain until it is there.
    pub fn build_effects(&mut self) {
        self.build_effects_from(effects::HLSL);
    }

    pub fn build_effects_from(&mut self, source: &'static str) {
        let d3d = self.device().d3d.clone();
        self.look_shaders = Some(Building::start(move || {
            LookShaders::build(&d3d, source, effects::AREA_HLSL)
        }));
    }

    pub fn take_effects_events(&mut self) -> Vec<EffectsEvent> {
        self.painter.effects_events(self.look_shaders.as_mut())
    }

    /// Waits for what draws effects.
    #[cfg(all(test, feature = "test-support"))]
    pub fn wait_for_effects(&self) -> Result<(), String> {
        let building = self.look_shaders.as_ref().ok_or("not being built")?;
        building.wait().map(|_| ())
    }

    /// Draws a clear to black and then what `layers` and `guides` show (`Painter::plan`) into
    /// `target` of `size` pixels. With `see_through` the clear is transparent instead of black
    /// (a window that shows only guides lets what is behind it show between the lines).
    pub fn draw(
        &mut self,
        target: &ID3D11RenderTargetView,
        size: (u32, u32),
        layers: &[Layer],
        guides: &[Guide],
        see_through: bool,
        pictures: &mut Pictures<'_>,
    ) -> Result<(), String> {
        let effects = self.effects_built();
        let plan = (self.painter).plan(size, layers, guides, effects, pictures)?;
        let clock = self.device().clock();
        let drawn = (plan.passes.iter())
            .try_for_each(|(texture, inside)| {
                let into = texture.target.as_ref().ok_or("a pass into no target")?;
                self.encode(into, Some(&texture.texture), texture.size, true, inside)
            })
            .and_then(|()| self.encode(target, None, size, see_through, &plan.items));
        // Whatever became of the draw: what was begun is ended.
        let fence = self.device().fence(clock);
        drawn?;
        // Nothing stays bound: a window's back buffer, and the textures of pictures let go.
        // SAFETY: plain state calls on this thread's own context.
        unsafe {
            let context = &self.device().context;
            context.PSSetShaderResources(0, Some(&[None, None]));
            context.OMSetRenderTargets(None, None);
        }
        if let Some(fence) = fence {
            self.painter.sent(fence);
        }
        Ok(())
    }

    /// One pass into `target`, cleared first (transparent with `clear`, else black). `drawn` is
    /// the texture `target` views, for a pass that copies from it.
    fn encode(
        &self,
        target: &ID3D11RenderTargetView,
        drawn: Option<&ID3D11Texture2D>,
        (width, height): (u32, u32),
        clear: bool,
        items: &[Item<Texture>],
    ) -> Result<(), String> {
        let device = self.device();
        let context = &device.context;
        // SAFETY: plain state calls on this thread's own context with objects made by its
        // device and kept by `self`. No texture sampled by the last pass stays bound: it may be
        // the one drawn into now.
        unsafe {
            context.PSSetShaderResources(0, Some(&[None, None]));
            context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            context.ClearRenderTargetView(target, &[0.0, 0.0, 0.0, if clear { 0.0 } else { 1.0 }]);
            context.OMSetBlendState(&self.over, None, u32::MAX);
            context.RSSetState(&self.raster);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.PSSetSamplers(0, Some(&self.samplers));
            let quad = [Some(self.quad_data.clone())];
            context.VSSetConstantBuffers(0, Some(&quad));
            context.PSSetConstantBuffers(
                0,
                Some(&[Some(self.quad_data.clone()), Some(self.blend_data.clone())]),
            );
        }
        for item in items {
            let (texture, clip) = match item {
                Item::Quad(_, texture, clip)
                | Item::Mesh { texture, clip, .. }
                | Item::Look { texture, clip, .. } => (texture, clip),
                Item::Area {
                    textures: [source, _],
                    clip,
                    ..
                } => (source, clip),
                Item::Copy { from, to } => {
                    let source = drawn.ok_or("a copy from a target that cannot be read")?;
                    copy(context, source, from, to);
                    continue;
                }
            };
            if clip.is_empty() {
                continue;
            }
            let edge = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
            let scissor = RECT {
                left: edge(clip.x),
                top: edge(clip.y),
                right: edge(clip.x + clip.width),
                bottom: edge(clip.y + clip.height),
            };
            match item {
                Item::Quad(quad, ..) => {
                    device.fill(&self.quad_data, &covered(quad, texture))?;
                    // SAFETY: plain state and draw calls as above; the vertex shader makes its
                    // four corners from the constant buffer just filled, with no vertex buffer.
                    unsafe {
                        context.RSSetScissorRects(Some(&[scissor]));
                        context.IASetInputLayout(None);
                        context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                        context.VSSetShader(&self.quad_vertex, None);
                        context.PSSetShader(&self.quad_fragment, None);
                        context.PSSetShaderResources(0, Some(&[Some(texture.view.clone())]));
                        context.Draw(4, 0);
                    }
                }
                Item::Look {
                    quad, chain, below, ..
                } => {
                    let built = self.look_shaders.as_ref().and_then(Building::built);
                    let Some(LookShaders { look, .. }) = built else {
                        continue;
                    };
                    device.fill(&self.quad_data, &covered(quad, texture))?;
                    device.fill(&self.look_data, &**chain)?;
                    // SAFETY: as a plain quad's. Constant buffer 1 and texture 1 are bound for
                    // each such draw, and buffer 1 for each blended mesh: the two shaders keep
                    // different things there.
                    unsafe {
                        context.RSSetScissorRects(Some(&[scissor]));
                        context.IASetInputLayout(None);
                        context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                        context.VSSetShader(&look.vertex, None);
                        context.PSSetShader(&look.fragment, None);
                        context.PSSetConstantBuffers(1, Some(&[Some(self.look_data.clone())]));
                        context.PSSetShaderResources(
                            0,
                            Some(&[Some(texture.view.clone()), Some(below.view.clone())]),
                        );
                        context.Draw(4, 0);
                    }
                }
                Item::Area {
                    bytes,
                    textures: [_, own],
                    ..
                } => {
                    let built = self.look_shaders.as_ref().and_then(Building::built);
                    let Some(LookShaders { area, .. }) = built else {
                        continue;
                    };
                    device.fill(&self.area_data, bytes)?;
                    // SAFETY: as a plain quad's; the vertex shader makes its corners from their
                    // numbers alone. Neither texture is the target (`Work::new`). Constant buffer
                    // 0 is the quads' own again after the draw.
                    unsafe {
                        context.RSSetScissorRects(Some(&[scissor]));
                        context.IASetInputLayout(None);
                        context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                        context.VSSetShader(&area.vertex, None);
                        context.PSSetShader(&area.fragment, None);
                        context.PSSetConstantBuffers(0, Some(&[Some(self.area_data.clone())]));
                        context.PSSetShaderResources(
                            0,
                            Some(&[Some(texture.view.clone()), Some(own.view.clone())]),
                        );
                        context.Draw(4, 0);
                        context.PSSetConstantBuffers(0, Some(&[Some(self.quad_data.clone())]));
                    }
                }
                Item::Copy { .. } => {}
                Item::Mesh {
                    corners, effect, ..
                } => {
                    let Ok(count) = u32::try_from(corners.len()) else {
                        return Err("too many warp corners".into());
                    };
                    if count == 0 {
                        continue;
                    }
                    let buffer = device.buffer(D3D11_BIND_VERTEX_BUFFER, corners, false)?;
                    let (shader, mask) = match effect {
                        Some((blend, mask)) => {
                            device.fill(&self.blend_data, &**blend)?;
                            (&self.effect_fragment, Some(mask.view.clone()))
                        }
                        None => (&self.mesh_fragment, None),
                    };
                    let stride = size_of::<MeshBytes>() as u32;
                    // SAFETY: plain state and draw calls as above; `buffer` holds `count`
                    // corners of `stride` bytes, laid out as the input layout says, and the
                    // pointers to its slot's values live through the call.
                    unsafe {
                        context.RSSetScissorRects(Some(&[scissor]));
                        context.IASetInputLayout(&self.mesh_layout);
                        context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                        context.IASetVertexBuffers(
                            0,
                            1,
                            Some(&Some(buffer)),
                            Some(&stride),
                            Some(&0),
                        );
                        context.VSSetShader(&self.mesh_vertex, None);
                        context.PSSetShader(shader, None);
                        context.PSSetConstantBuffers(1, Some(&[Some(self.blend_data.clone())]));
                        context.PSSetShaderResources(0, Some(&[Some(texture.view.clone()), mask]));
                        context.Draw(count, 0);
                    }
                }
            }
        }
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
        (self.look_shaders.as_ref()).is_some_and(|b| b.built().is_some())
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
        let size = (w as u32, h as u32);
        let device = self.device().clone();
        let target = device.target(size)?;
        let view = target.target.clone().ok_or("a probe of no target")?;
        self.painter.draw_on("probe");
        self.prepare(&[(target_key("probe"), size, layers)], pictures);
        self.draw(&view, size, layers, guides, see_through, pictures)?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: a readable copy of a target of the same size and format; mapping it waits for
        // the GPU, and the mapped memory (its rows `RowPitch` bytes apart) is read before it is
        // unmapped.
        let px = unsafe {
            (device.d3d)
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .map_err(|e| format!("could not create the probe texture: {e}"))?;
            let staging = made(staging, "the probe texture")?;
            (device.context).CopyResource(&staging, &target.texture);
            (device.context)
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| format!("the GPU failed the probe: {e}"))?;
            let rows = std::slice::from_raw_parts(
                mapped.pData.cast::<u8>(),
                mapped.RowPitch as usize * (h - 1) + w * 4,
            )
            .to_vec();
            (device.context).Unmap(&staging, 0);
            rows
        };
        let stride = mapped.RowPitch as usize;
        shot(&px, (w, h), stride);
        Ok(paint::read_points(&px, (w, h), stride, points))
    }
}

/// Writes a probe's picture as a BMP into the folder `OPENLAB_PROBE_SHOTS` names, if it is set,
/// so what a machine without a screen drew can be looked at.
#[cfg(feature = "test-support")]
fn shot(px: &[u8], (w, h): (usize, usize), stride: usize) {
    static TAKEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let Some(folder) = std::env::var_os("OPENLAB_PROBE_SHOTS") else {
        return;
    };
    let n = TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let size = u32::try_from(54 + w * h * 4).unwrap_or(0);
    let mut bmp = Vec::with_capacity(54 + w * h * 4);
    bmp.extend_from_slice(b"BM");
    for v in [size, 0, 54, 40, w as u32, (h as u32).wrapping_neg()] {
        bmp.extend_from_slice(&v.to_le_bytes());
    }
    bmp.extend_from_slice(&[1, 0, 32, 0]);
    bmp.extend_from_slice(&[0; 24]);
    for row in px.chunks(stride) {
        for [b, g, r, _] in row.as_chunks::<4>().0.iter().take(w) {
            bmp.extend_from_slice(&[*b, *g, *r, 255]);
        }
    }
    let name = format!("{}-{n:03}.bmp", std::process::id());
    let _ = std::fs::write(std::path::Path::new(&folder).join(name), bmp);
}
