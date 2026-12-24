use crate::overlay::{Button, Note, Overlay};
use anyhow::{Context, Result};
use focusviewer::render::{Background, Renderer};
use windows::Win32::Foundation::{DXGI_STATUS_OCCLUDED, HWND};
use windows::Win32::Graphics::Direct3D11::{ID3D11RenderTargetView, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

pub(crate) fn device_lost(renderer: &Renderer) -> bool {
    unsafe { renderer.gpu.device.GetDeviceRemovedReason() }.is_err()
}

pub struct Screen {
    pub renderer: Renderer,
    window: HWND,
    chain: Option<IDXGISwapChain1>,
    target: Option<ID3D11RenderTargetView>,
    size: (u32, u32),
    overlay: Option<Overlay>,
}

impl Screen {
    pub fn new(renderer: Renderer, window: HWND) -> Result<Self> {
        let chain = Some(Self::chain(&renderer, window)?);
        Ok(Self { renderer, window, chain, target: None, size: (0, 0), overlay: None })
    }

    fn chain(renderer: &Renderer, window: HWND) -> Result<IDXGISwapChain1> {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_NONE,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };
        unsafe {
            let device: IDXGIDevice1 = renderer.gpu.device.cast()?;
            device.SetMaximumFrameLatency(1)?;
            let factory: IDXGIFactory2 = device.GetAdapter()?.GetParent()?;
            let chain = factory.CreateSwapChainForHwnd(&renderer.gpu.device, window, &desc, None, None)?;
            factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER)?;
            Ok(chain)
        }
    }

    pub fn release(&mut self) {
        self.target = None;
        self.chain = None;
        unsafe {
            self.renderer.gpu.context.ClearState();
            self.renderer.gpu.context.Flush();
        }
    }

    pub fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        if self.size == size && self.target.is_some() {
            return Ok(());
        }
        self.target = None;
        let chain = match &self.chain {
            Some(chain) => chain,
            None => self.chain.insert(Self::chain(&self.renderer, self.window)?),
        };
        unsafe {
            self.renderer.gpu.context.ClearState();
            self.renderer.gpu.context.Flush();
            chain.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            self.target = Some(self.renderer.gpu.render_view(&chain.GetBuffer::<ID3D11Texture2D>(0)?)?);
        }
        self.size = size;
        Ok(())
    }

    pub fn present(&mut self, background: &Background, notes: &[Note], buttons: &[Button], dpi: f32, dark: bool) -> Result<bool> {
        let chain = self.chain.as_ref().context("the window has no surface")?;
        self.renderer.present(self.target.as_ref().context("the window has no surface")?, background)?;
        if !notes.is_empty() || !buttons.is_empty() {
            let overlay = match &self.overlay {
                Some(overlay) => overlay,
                None => self.overlay.insert(Overlay::new()?),
            };
            overlay.draw(&unsafe { chain.GetBuffer::<IDXGISurface>(0)? }, self.size, dpi, dark, notes, buttons)?;
        }
        let result = unsafe { chain.Present(1, DXGI_PRESENT(0)) };
        result.ok()?;
        Ok(result != DXGI_STATUS_OCCLUDED)
    }

    pub fn lost(&self) -> bool {
        device_lost(&self.renderer)
    }
}
