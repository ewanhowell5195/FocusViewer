use anyhow::{Context, Result};
use std::ffi::c_void;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const UPLOAD: usize = 256 << 10;

pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub software: bool,
}

unsafe impl Send for Gpu {}

pub fn made<T>(value: Option<T>) -> Result<T> {
    value.context("Direct3D returned nothing")
}

pub fn bytes_of<T: Copy>(values: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(values.as_ptr() as *const u8, size_of_val(values)) }
}

pub struct Uploads<'a> {
    gpu: &'a Gpu,
    query: ID3D11Query,
    waiting: usize,
}

impl Uploads<'_> {
    pub fn place(&mut self, buffer: &ID3D11Buffer, at: usize, data: &[u8]) -> Result<()> {
        for (step, part) in data.chunks(UPLOAD).enumerate() {
            self.gpu.place(buffer, at + step * UPLOAD, part);
            self.waiting += part.len();
            if self.waiting >= UPLOAD {
                self.wait()?;
            }
        }
        Ok(())
    }

    fn wait(&mut self) -> Result<()> {
        let mut done = 0i32;
        unsafe {
            self.gpu.context.End(&self.query);
            while done == 0 {
                self.gpu.context.GetData(&self.query, Some(&mut done as *mut i32 as *mut c_void), size_of::<i32>() as u32, 0)?;
                std::thread::yield_now();
            }
        }
        self.waiting = 0;
        Ok(())
    }
}

impl Gpu {
    pub fn hardware() -> Result<Self> {
        Self::create(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| Self::software())
    }

    pub fn software() -> Result<Self> {
        Self::create(D3D_DRIVER_TYPE_WARP)
    }

    fn create(kind: D3D_DRIVER_TYPE) -> Result<Self> {
        let debug = if std::env::var_os("FOCUSVIEWER_DEBUG").is_some() { D3D11_CREATE_DEVICE_DEBUG } else { D3D11_CREATE_DEVICE_FLAG(0) };
        let (mut device, mut context) = (None, None);
        unsafe { D3D11CreateDevice(None, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT | debug, Some(&[D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))? };
        Ok(Self { device: made(device)?, context: made(context)?, software: kind == D3D_DRIVER_TYPE_WARP })
    }

    pub fn buffer(&self, data: &[u8], bind: D3D11_BIND_FLAG, usage: D3D11_USAGE) -> Result<ID3D11Buffer> {
        let desc = D3D11_BUFFER_DESC { ByteWidth: u32::try_from(data.len()).context("the model is too large for the graphics card")?, Usage: usage, BindFlags: bind.0 as u32, ..Default::default() };
        let initial = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as *const c_void, ..Default::default() };
        let mut buffer = None;
        unsafe { self.device.CreateBuffer(&desc, Some(&initial), Some(&mut buffer)).context("the model is too large for the graphics card")? };
        made(buffer)
    }

    pub fn empty(&self, size: usize, bind: D3D11_BIND_FLAG) -> Result<ID3D11Buffer> {
        let desc = D3D11_BUFFER_DESC { ByteWidth: u32::try_from(size).context("the model is too large for the graphics card")?, Usage: D3D11_USAGE_DEFAULT, BindFlags: bind.0 as u32, ..Default::default() };
        let mut buffer = None;
        unsafe { self.device.CreateBuffer(&desc, None, Some(&mut buffer)).context("the model is too large for the graphics card")? };
        made(buffer)
    }

    pub fn place(&self, buffer: &ID3D11Buffer, at: usize, data: &[u8]) {
        for (step, part) in data.chunks(UPLOAD).enumerate() {
            let start = (at + step * UPLOAD) as u32;
            let area = D3D11_BOX { left: start, right: start + part.len() as u32, top: 0, bottom: 1, front: 0, back: 1 };
            unsafe {
                self.context.UpdateSubresource(buffer, 0, Some(&area), part.as_ptr() as *const c_void, 0, 0);
                if part.len() == UPLOAD {
                    self.context.Flush();
                }
            }
        }
    }

    pub fn uploads(&self) -> Result<Uploads<'_>> {
        let mut query = None;
        unsafe { self.device.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut query))? };
        Ok(Uploads { gpu: self, query: made(query)?, waiting: 0 })
    }

    pub fn dynamic(&self, size: usize, bind: D3D11_BIND_FLAG, stride: u32) -> Result<ID3D11Buffer> {
        let misc = if stride > 0 { D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32 } else { 0 };
        let desc = D3D11_BUFFER_DESC { ByteWidth: size as u32, Usage: D3D11_USAGE_DYNAMIC, BindFlags: bind.0 as u32, CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32, MiscFlags: misc, StructureByteStride: stride };
        let mut buffer = None;
        unsafe { self.device.CreateBuffer(&desc, None, Some(&mut buffer))? };
        made(buffer)
    }

    pub fn write<T: Copy>(&self, buffer: &ID3D11Buffer, values: &[T]) -> Result<()> {
        self.fill(buffer, values.iter().copied())
    }

    pub fn fill<T>(&self, buffer: &ID3D11Buffer, values: impl Iterator<Item = T>) -> Result<()> {
        let mut size = D3D11_BUFFER_DESC::default();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            buffer.GetDesc(&mut size);
            self.context.Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
            let out = mapped.pData as *mut T;
            values.take(size.ByteWidth as usize / size_of::<T>()).enumerate().for_each(|(at, value)| out.add(at).write_unaligned(value));
            self.context.Unmap(buffer, 0);
        }
        Ok(())
    }

    pub fn texture(&self, desc: &D3D11_TEXTURE2D_DESC, data: Option<&[D3D11_SUBRESOURCE_DATA]>) -> Result<ID3D11Texture2D> {
        let mut texture = None;
        unsafe { self.device.CreateTexture2D(desc, data.map(<[_]>::as_ptr), Some(&mut texture))? };
        made(texture)
    }

    pub fn target(&self, width: u32, height: u32, format: DXGI_FORMAT, samples: u32, bind: D3D11_BIND_FLAG) -> Result<ID3D11Texture2D> {
        self.texture(&D3D11_TEXTURE2D_DESC { Width: width, Height: height, MipLevels: 1, ArraySize: 1, Format: format, SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT, BindFlags: bind.0 as u32, ..Default::default() }, None)
    }

    pub fn view(&self, resource: &ID3D11Resource, desc: Option<&D3D11_SHADER_RESOURCE_VIEW_DESC>) -> Result<ID3D11ShaderResourceView> {
        let mut view = None;
        unsafe { self.device.CreateShaderResourceView(resource, desc.map(|desc| desc as *const _), Some(&mut view))? };
        made(view)
    }

    pub fn render_view(&self, texture: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView> {
        let mut view = None;
        unsafe { self.device.CreateRenderTargetView(texture, None, Some(&mut view))? };
        made(view)
    }

    pub fn depth_view(&self, texture: &ID3D11Texture2D, desc: Option<&D3D11_DEPTH_STENCIL_VIEW_DESC>) -> Result<ID3D11DepthStencilView> {
        let mut view = None;
        unsafe { self.device.CreateDepthStencilView(texture, desc.map(|desc| desc as *const _), Some(&mut view))? };
        made(view)
    }

    pub fn read(&self, texture: &ID3D11Texture2D) -> Result<Vec<u8>> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        let staging = self.texture(&D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..desc }, None)?;
        let row = desc.Width as usize * 4;
        let mut out = Vec::with_capacity(row * desc.Height as usize);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context.CopyResource(&staging, texture);
            self.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for y in 0..desc.Height as usize {
                out.extend_from_slice(std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize), row));
            }
            self.context.Unmap(&staging, 0);
        }
        Ok(out)
    }
}
