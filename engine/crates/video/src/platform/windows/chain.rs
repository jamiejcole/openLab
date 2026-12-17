// SPDX-License-Identifier: GPL-3.0-or-later

//! The swap chain a window is drawn through: a frame is drawn only once the system has room for
//! it, asked without waiting, so no window ever holds another (or the engine's messages) up.

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D11::{ID3D11RenderTargetView, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE, DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_MWA_NO_ALT_ENTER, DXGI_MWA_NO_WINDOW_CHANGES, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, IDXGISwapChain2,
};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::Interface;

use super::gpu::Device;

/// One frame drawn, one shown and one waiting to be.
const BUFFERS: u32 = 3;

pub struct Chain {
    chain: IDXGISwapChain2,
    device: Device,
    /// Signalled for each frame the system has room for.
    room: HANDLE,
    /// The system said there is room, and no frame was presented since.
    has_room: bool,
    view: Option<ID3D11RenderTargetView>,
    size: (u32, u32),
}

fn failed(e: windows::core::Error) -> String {
    format!("the window cannot be drawn in: {e}")
}

/// The factory `device` was made by: a swap chain is made with no other.
fn factory(device: &Device) -> Result<(IDXGIDevice, IDXGIFactory2), String> {
    // SAFETY: plain queries of live objects.
    unsafe {
        let dxgi: IDXGIDevice = device.d3d().cast().map_err(failed)?;
        let factory = (dxgi.GetAdapter().map_err(failed)?)
            .GetParent()
            .map_err(failed)?;
        Ok((dxgi, factory))
    }
}

fn describe((width, height): (u32, u32), alpha: DXGI_ALPHA_MODE) -> DXGI_SWAP_CHAIN_DESC1 {
    DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: BUFFERS,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: alpha,
        Flags: FLAGS.0 as u32,
        ..Default::default()
    }
}

const FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

impl Chain {
    /// A chain of `size` pixels filling `window`.
    pub fn on(device: &Device, window: HWND, size: (u32, u32)) -> Result<Self, String> {
        let (_, factory) = factory(device)?;
        // SAFETY: plain calls on live objects; `window` is this process's, and outlives the
        // chain (its owner drops the chain first) or makes its calls fail.
        unsafe {
            let chain = factory
                .CreateSwapChainForHwnd(
                    device.d3d(),
                    window,
                    &describe(size, DXGI_ALPHA_MODE_IGNORE),
                    None,
                    None,
                )
                .map_err(failed)?;
            // The window's place and size are ours alone: no key switches it to full screen.
            let _ = factory
                .MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES);
            Self::of(device, &chain, size)
        }
    }

    /// A see-through chain of `size` pixels for a composed window, and the chain as its content.
    pub fn see_through(
        device: &Device,
        size: (u32, u32),
    ) -> Result<(Self, IDXGISwapChain1), String> {
        let (_, factory) = factory(device)?;
        // SAFETY: plain calls on live objects.
        let chain = unsafe {
            factory.CreateSwapChainForComposition(
                device.d3d(),
                &describe(size, DXGI_ALPHA_MODE_PREMULTIPLIED),
                None,
            )
        }
        .map_err(failed)?;
        Ok((Self::of(device, &chain, size)?, chain))
    }

    fn of(device: &Device, chain: &IDXGISwapChain1, size: (u32, u32)) -> Result<Self, String> {
        let chain: IDXGISwapChain2 = chain.cast().map_err(failed)?;
        // SAFETY: plain calls on a live chain made with the flag they need; the handle is ours
        // to close.
        let room = unsafe {
            chain.SetMaximumFrameLatency(1).map_err(failed)?;
            chain.GetFrameLatencyWaitableObject()
        };
        Ok(Self {
            chain,
            device: device.clone(),
            room,
            has_room: false,
            view: None,
            size,
        })
    }

    /// Whether a frame presented now would be taken at once.
    pub fn has_room(&mut self) -> bool {
        // Asking takes the room: it is kept until a frame is presented.
        // SAFETY: a live handle of ours, asked without waiting.
        self.has_room =
            self.has_room || unsafe { WaitForSingleObject(self.room, 0) } == WAIT_OBJECT_0;
        self.has_room
    }

    /// Draws at `size` pixels from now on.
    pub fn fit(&mut self, size: (u32, u32)) -> Result<(), String> {
        if self.size == size {
            return Ok(());
        }
        // Nothing may hold the old buffers as they are let go.
        self.view = None;
        // SAFETY: a plain call on a live chain, with the flags it was made with.
        unsafe { (self.chain).ResizeBuffers(BUFFERS, size.0, size.1, DXGI_FORMAT_UNKNOWN, FLAGS) }
            .map_err(failed)?;
        self.size = size;
        Ok(())
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// What the next frame is drawn into.
    pub fn target(&mut self) -> Result<ID3D11RenderTargetView, String> {
        if let Some(view) = &self.view {
            return Ok(view.clone());
        }
        // SAFETY: the first buffer of a live chain is always the one drawn next.
        let buffer: ID3D11Texture2D = unsafe { self.chain.GetBuffer(0) }.map_err(failed)?;
        let view = self.device.target_view(&buffer)?;
        self.view = Some(view.clone());
        Ok(view)
    }

    /// Shows the frame drawn: at the display's next refresh, or (`at_once`) as soon as the
    /// system composes the desktop.
    pub fn present(&mut self, at_once: bool) -> Result<(), String> {
        self.has_room = false;
        // SAFETY: a plain call on a live chain.
        unsafe { (self.chain).Present(u32::from(!at_once), DXGI_PRESENT(0)) }
            .ok()
            .map_err(failed)
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        // SAFETY: the handle the chain gave us, closed once.
        unsafe {
            let _ = CloseHandle(self.room);
        }
    }
}
