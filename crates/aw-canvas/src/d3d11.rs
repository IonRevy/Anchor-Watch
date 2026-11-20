//! The canvas on Windows: pictures come in as Direct3D 11 textures (capture, cameras and
//! decoders make those) and the canvas goes out as one (the encoders take those), while
//! the drawing between is wgpu's, on Direct3D 12.
//!
//! wgpu has no Direct3D 11 back end, so there are two devices on the one graphics card,
//! and what crosses between them is shared rather than copied:
//! - Each layer has a texture made on the Direct3D 11 device and opened on the Direct3D
//!   12 one. `load` copies the source's newest frame into it, as the old compositor
//!   copied it into a texture of its own, so sharing costs no copy more.
//! - The canvas is such a texture too: wgpu draws into it, the encoder's converter reads
//!   it.
//! - Two fences keep the order. Direct3D 12 does not start drawing before Direct3D 11
//!   has finished the copies (`arrived`), and Direct3D 11 does not read the canvas
//!   before Direct3D 12 has finished drawing it (`drawn`). Neither waits on the CPU.

use std::collections::HashMap;
use std::ffi::c_void;

use anyhow::{Context, Result, anyhow, bail};
use wgpu::hal::api::Dx12;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, LUID};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_FENCE_FLAG_SHARED,
    D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_VIEWPORT, ID3D11Device, ID3D11Device5, ID3D11DeviceContext,
    ID3D11DeviceContext4, ID3D11Fence, ID3D11Multithread, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FENCE_FLAG_SHARED, ID3D12Device, ID3D12Fence, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIDevice, IDXGIResource1,
};
use windows::core::{Interface, PCSTR};

use crate::canvas::{Canvas, FORMAT, adapters, open};
use crate::{Effect, Filter, LayerSpec, MaskImage, Over, Picture};

/// A fence both devices know: one signals it, the other waits for it.
struct Gate {
    d3d11: ID3D11Fence,
    d3d12: ID3D12Fence,
    /// The last value signalled, or about to be.
    value: u64,
}

/// A layer's picture on the Direct3D 11 side.
struct Shared {
    texture: ID3D11Texture2D,
    size: (u32, u32),
    /// The format of the frames it is filled from.
    format: DXGI_FORMAT,
    /// For frames that are not BGRA, which cannot be copied straight in.
    other: Option<Other>,
}

/// What turns a frame of another format into BGRA: a copy of the frame that can be read
/// from, drawn into the shared texture.
struct Other {
    copy: ID3D11Texture2D,
    read: ID3D11ShaderResourceView,
    target: ID3D11RenderTargetView,
}

pub struct Compositor {
    // The order matters when this is let go of: wgpu unloads Direct3D 12 with the last of
    // its own things, so everything of Direct3D 12's held here (the fences' other ends,
    // the device) goes before `out_view` and `canvas`.
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    signals: ID3D11DeviceContext4,
    lock: ID3D11Multithread,
    slots: HashMap<u64, Shared>,
    converter: Option<Converter>,
    /// The canvas's picture on the Direct3D 11 device.
    out: ID3D11Texture2D,
    /// Direct3D 11 has copied the frames.
    arrived: Gate,
    /// Direct3D 12 has drawn the canvas.
    drawn: Gate,
    d3d12: ID3D12Device,
    /// wgpu's view of `out`.
    out_view: wgpu::TextureView,
    canvas: Canvas,
    /// A frame was copied since the canvas was last drawn.
    loaded: bool,
}

impl Compositor {
    /// A canvas of `width` x `height` for pictures on `device`, whose immediate context
    /// is `context`. The drawing is done on the same graphics card.
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        width: u32,
        height: u32,
        filter: Filter,
    ) -> Result<Self> {
        let card = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()? }.AdapterLuid;
        let adapter = adapters()
            .into_iter()
            .find(|a| luid_of(a) == Some(card))
            .context("Direct3D 12 does not list the graphics card the pictures are on")?;
        let (wdevice, wqueue) = open(&adapter)?;
        let d3d12 = unsafe { wdevice.as_hal::<Dx12>() }
            .context("the canvas's device is not a Direct3D 12 one")?
            .raw_device()
            .clone();
        let mut canvas = Canvas::new(wdevice, wqueue, width, height, filter)?;
        let size = canvas.size();
        // Pictures shared with plugins' helpers are made as the layers' are: on Direct3D
        // 11, opened on Direct3D 12.
        let maker = Lender {
            d3d11: device.clone(),
            d3d12: d3d12.clone(),
            device: canvas.device().clone(),
        };
        canvas.set_exchange_maker(move |size| maker.exchange(size));
        let fences: ID3D11Device5 = device.cast().context(
            "this Windows cannot share work between Direct3D 11 and 12 (it needs Windows 10 1703)",
        )?;
        let out = shared_texture(device, size)?;
        let out_view = open_shared(
            &d3d12,
            canvas.device(),
            &out,
            size,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        )?
        .create_view(&Default::default());
        Ok(Self {
            arrived: gate(&fences, &d3d12)?,
            drawn: gate(&fences, &d3d12)?,
            signals: context
                .cast()
                .context("this Windows cannot share work between Direct3D 11 and 12 (it needs Windows 10 1703)")?,
            lock: device.cast()?,
            device: device.clone(),
            context: context.clone(),
            d3d12,
            canvas,
            out,
            out_view,
            loaded: false,
            slots: HashMap::new(),
            converter: None,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.canvas.size()
    }

    /// The picture `render` draws into: BGRA, on the Direct3D 11 device.
    pub fn canvas(&self) -> &ID3D11Texture2D {
        &self.out
    }

    /// Where mask pictures come from, by id.
    pub fn set_mask_loader(&mut self, loader: impl Fn(&str) -> Option<MaskImage> + Send + 'static) {
        self.canvas.set_mask_loader(loader);
    }

    /// Where color tables (LUTs) come from, by id.
    pub fn set_image_loader(&mut self, loader: impl Fn(&str) -> Option<Picture> + Send + 'static) {
        self.canvas.set_image_loader(loader);
    }

    /// Where plugins' effects come from, by part (`Canvas::set_plugin_loader`).
    pub fn set_plugin_loader(
        &mut self,
        loader: impl Fn(&str) -> Option<crate::PluginPart> + Send + 'static,
    ) {
        self.canvas.set_plugin_loader(loader);
    }

    /// Copies a frame of layer `key`'s source: the picture fills `width` x `height` of
    /// one slice of `frame`. A frame of another size or format replaces our copy of it.
    pub fn load(
        &mut self,
        key: u64,
        frame: &ID3D11Texture2D,
        subresource: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { frame.GetDesc(&mut desc) };
        let size = (desc.Width, desc.Height);
        // These are copied as they are; any other format is drawn in.
        let bgra = [
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_FORMAT_B8G8R8A8_TYPELESS,
            DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        ]
        .contains(&desc.Format);
        let fits = self
            .slots
            .get(&key)
            .is_some_and(|s| s.size == size && s.format == desc.Format);
        if !fits {
            let texture = shared_texture(&self.device, size)?;
            let opened = open_shared(
                &self.d3d12,
                self.canvas.device(),
                &texture,
                size,
                wgpu::TextureUsages::TEXTURE_BINDING,
            )?;
            let other = if bgra {
                None
            } else {
                if self.converter.is_none() {
                    self.converter = Some(Converter::new(&self.device)?);
                }
                Some(Other::new(&self.device, &texture, size, desc.Format)?)
            };
            self.canvas.set_picture(key, opened, (width, height));
            self.slots.insert(
                key,
                Shared {
                    texture,
                    size,
                    format: desc.Format,
                    other,
                },
            );
        }
        let slot = &self.slots[&key];
        unsafe {
            // Other threads use this device (the encoder): what is done here is not to be
            // mixed with theirs.
            self.lock.Enter();
            match (&slot.other, &self.converter) {
                (Some(other), Some(converter)) => {
                    self.context.CopySubresourceRegion(
                        &other.copy,
                        0,
                        0,
                        0,
                        0,
                        frame,
                        subresource,
                        None,
                    );
                    converter.draw(&self.context, other, size);
                }
                _ => self.context.CopySubresourceRegion(
                    &slot.texture,
                    0,
                    0,
                    0,
                    0,
                    frame,
                    subresource,
                    None,
                ),
            }
            self.lock.Leave();
        }
        self.canvas.changed(key, (width, height));
        self.loaded = true;
        Ok(())
    }

    /// Lets go of a layer's picture.
    pub fn forget(&mut self, key: u64) {
        self.slots.remove(&key);
        self.canvas.forget(key);
    }

    /// Whether layer `key` has had a frame.
    pub fn has(&self, key: u64) -> bool {
        self.canvas.has(key)
    }

    /// The size of layer `key`'s picture once `effects` are applied; None before its
    /// first frame.
    pub fn size_of(&self, key: u64, effects: &[Effect]) -> Option<(u32, u32)> {
        self.canvas.size_of(key, effects)
    }

    /// Draws the layers, the first at the bottom, on a black canvas. A layer with no
    /// frame yet is left out. Whatever Direct3D 11 does with the canvas after this
    /// waits, on the graphics card, until it is drawn.
    pub fn render(&mut self, layers: &[LayerSpec]) -> Result<()> {
        self.draw(|canvas, out| canvas.render(layers, out))
    }

    /// The same, with `over` on top of the layers: a scene on its way to another.
    pub fn render_over(&mut self, layers: &[LayerSpec], over: &Over) -> Result<()> {
        self.draw(|canvas, out| canvas.render_over(layers, over, out))
    }

    /// Layer `key`'s picture from memory (blue, green, red, alpha for each pixel, rows
    /// packed) instead of from a Direct3D 11 texture.
    pub fn upload(&mut self, key: u64, width: u32, height: u32, bgra: &[u8]) -> Result<()> {
        self.slots.remove(&key);
        self.canvas.upload(key, width, height, bgra)
    }

    /// As [`upload`](Self::upload), for a picture that is see-through where its alpha
    /// says so: one made to be laid over the others.
    pub fn upload_see_through(&mut self, key: u64, width: u32, height: u32, bgra: &[u8]) -> Result<()> {
        self.upload(key, width, height, bgra)?;
        self.canvas.set_see_through(key, true);
        Ok(())
    }

    /// Has the canvas drawn into, between the two fences.
    fn draw(
        &mut self,
        draw: impl FnOnce(&mut Canvas, &wgpu::TextureView) -> Result<()>,
    ) -> Result<()> {
        self.hand_over()?;
        let queue = unsafe { self.canvas.queue().as_hal::<Dx12>() }
            .context("the canvas's queue is not a Direct3D 12 one")?;
        self.drawn.value += 1;
        queue.add_signal_fence(self.drawn.d3d12.clone(), self.drawn.value);
        if let Err(e) = draw(&mut self.canvas, &self.out_view) {
            // Nothing was sent, or it was refused: nobody waits for it.
            queue.remove_signal_fence(&self.drawn.d3d12);
            queue.remove_wait_fence(&self.arrived.d3d12);
            return Err(e);
        }
        drop(queue);
        unsafe {
            self.lock.Enter();
            let waited = self.signals.Wait(&self.drawn.d3d11, self.drawn.value);
            self.lock.Leave();
            waited.context("Direct3D 11 could not be told to wait for the canvas")
        }
    }

    /// Draws other layers than the canvas shows (a scene that is not on the program)
    /// as the canvas would show them, small enough to fit [`crate::SMALL`]. The canvas is
    /// left as it is.
    pub fn render_small(&mut self, layers: &[LayerSpec]) -> Result<Picture> {
        self.hand_over()?;
        self.canvas.render_small(layers)
    }

    /// Layer `key`'s picture with `effects` applied, small enough to fit
    /// [`crate::SNAPSHOT`], grey squares where it is see-through. None before its first
    /// frame.
    pub fn snapshot(&mut self, key: u64, effects: &[Effect]) -> Result<Option<Picture>> {
        self.hand_over()?;
        self.canvas.snapshot(key, effects)
    }

    /// Sends the copies Direct3D 11 was asked for on their way, and has Direct3D 12's
    /// next work wait for them.
    fn hand_over(&mut self) -> Result<()> {
        if !self.loaded {
            return Ok(());
        }
        self.arrived.value += 1;
        unsafe {
            self.lock.Enter();
            let signalled = self.signals.Signal(&self.arrived.d3d11, self.arrived.value);
            self.context.Flush();
            self.lock.Leave();
            signalled.context("Direct3D 11 could not say when its copies are done")?;
        }
        let queue = unsafe { self.canvas.queue().as_hal::<Dx12>() }
            .context("the canvas's queue is not a Direct3D 12 one")?;
        queue.add_wait_fence(self.arrived.d3d12.clone(), self.arrived.value);
        self.loaded = false;
        Ok(())
    }
}

/// Makes what a plugin's helper shares with the canvas: three pairs of BGRA pictures and
/// a fence, made on Direct3D 11 and opened on Direct3D 12 for wgpu, as the layers'
/// pictures are, with an NT handle of each for the helper. A helper opens them with
/// Direct3D 11, 12 or CUDA.
struct Lender {
    d3d11: ID3D11Device,
    d3d12: ID3D12Device,
    device: wgpu::Device,
}

// Direct3D devices are free-threaded (the Direct3D 11 one is made with multithread
// protection); the canvas that holds this is used on one thread at a time.
unsafe impl Send for Lender {}

/// What an exchange holds on to: the Direct3D 11 pictures and fence, and the handles lent
/// out, which are closed when it goes.
struct Lent {
    _pictures: Vec<ID3D11Texture2D>,
    handles: Vec<HANDLE>,
}

unsafe impl Send for Lent {}

impl Drop for Lent {
    fn drop(&mut self) {
        for h in &self.handles {
            unsafe {
                let _ = CloseHandle(*h);
            }
        }
    }
}

/// The exchange's fence, as Direct3D 12 sees it.
struct LentFence(ID3D12Fence);

unsafe impl Send for LentFence {}

impl crate::ExchangeFence for LentFence {
    fn completed(&self) -> u64 {
        unsafe { self.0.GetCompletedValue() }
    }

    fn signal_next(&self, queue: &wgpu::Queue, value: u64) {
        if let Some(q) = unsafe { queue.as_hal::<Dx12>() } {
            q.add_signal_fence(self.0.clone(), value);
        }
    }

    fn wait_next(&self, queue: &wgpu::Queue, value: u64) {
        if let Some(q) = unsafe { queue.as_hal::<Dx12>() } {
            q.add_wait_fence(self.0.clone(), value);
        }
    }
}

impl Lender {
    fn exchange(&self, size: (u32, u32)) -> Result<crate::Exchange> {
        let mut pictures = Vec::new();
        let mut handles = Vec::new();
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let mut pairs = [(0u64, 0u64); 3];
        let share = |t: &ID3D11Texture2D| -> Result<HANDLE> {
            Ok(unsafe {
                t.cast::<IDXGIResource1>()?.CreateSharedHandle(
                    None,
                    DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                    PCWSTR_NONE,
                )?
            })
        };
        for pair in &mut pairs {
            let input = shared_texture(&self.d3d11, size)?;
            let output = shared_texture(&self.d3d11, size)?;
            let (ih, oh) = (share(&input)?, share(&output)?);
            handles.extend([ih, oh]);
            *pair = (ih.0 as usize as u64, oh.0 as usize as u64);
            inputs.push(open_shared(&self.d3d12, &self.device, &input, size, wgpu::TextureUsages::RENDER_ATTACHMENT)?);
            outputs.push(open_shared(&self.d3d12, &self.device, &output, size, wgpu::TextureUsages::TEXTURE_BINDING)?);
            pictures.extend([input, output]);
        }
        // The fence is Direct3D 12's own: the canvas's queue signals it, and a helper
        // opens it as one.
        let fence: ID3D12Fence = unsafe { self.d3d12.CreateFence(0, D3D12_FENCE_FLAG_SHARED)? };
        let fence_handle = unsafe { self.d3d12.CreateSharedHandle(&fence, None, GENERIC_ALL.0, PCWSTR_NONE)? };
        handles.push(fence_handle);
        let three = |v: Vec<wgpu::Texture>| -> [wgpu::Texture; 3] { v.try_into().expect("three pictures") };
        Ok(crate::Exchange {
            inputs: three(inputs),
            outputs: three(outputs),
            handles: pairs,
            fence_handle: fence_handle.0 as usize as u64,
            fence: Box::new(LentFence(fence)),
            keep: Box::new(Lent {
                _pictures: pictures,
                handles,
            }),
        })
    }
}

/// Which graphics card a wgpu adapter is, as Windows names it.
fn luid_of(adapter: &wgpu::Adapter) -> Option<LUID> {
    let raw = unsafe { adapter.as_hal::<Dx12>() }?;
    unsafe { raw.raw_adapter().GetDesc() }
        .ok()
        .map(|d| d.AdapterLuid)
}

/// A fence made on the Direct3D 11 device and opened on the Direct3D 12 one.
fn gate(device: &ID3D11Device5, d3d12: &ID3D12Device) -> Result<Gate> {
    unsafe {
        let mut made: Option<ID3D11Fence> = None;
        device
            .CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut made)
            .context("could not make a fence to share between Direct3D 11 and 12")?;
        let d3d11 = made.context("Direct3D 11 made no fence")?;
        let handle = d3d11.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR_NONE)?;
        let mut opened: Option<ID3D12Fence> = None;
        let result = d3d12.OpenSharedHandle(handle, &mut opened);
        let _ = CloseHandle(handle);
        result.context("Direct3D 12 could not open Direct3D 11's fence")?;
        Ok(Gate {
            d3d11,
            d3d12: opened.context("Direct3D 12 opened no fence")?,
            value: 0,
        })
    }
}

const PCWSTR_NONE: windows::core::PCWSTR = windows::core::PCWSTR::null();

/// A BGRA texture on the Direct3D 11 device that another device can open.
fn shared_texture(device: &ID3D11Device, size: (u32, u32)) -> Result<ID3D11Texture2D> {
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
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED.0) as u32,
    };
    let mut made = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut made)) }
        .with_context(|| format!("could not make a shared picture of {} x {}", size.0, size.1))?;
    made.context("CreateTexture2D returned nothing")
}

/// The same texture on the Direct3D 12 device, as a wgpu one.
fn open_shared(
    d3d12: &ID3D12Device,
    device: &wgpu::Device,
    texture: &ID3D11Texture2D,
    size: (u32, u32),
    usage: wgpu::TextureUsages,
) -> Result<wgpu::Texture> {
    let extent = wgpu::Extent3d {
        width: size.0,
        height: size.1,
        depth_or_array_layers: 1,
    };
    unsafe {
        let handle: HANDLE = texture.cast::<IDXGIResource1>()?.CreateSharedHandle(
            None,
            DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
            PCWSTR_NONE,
        )?;
        let mut opened: Option<ID3D12Resource> = None;
        let result = d3d12.OpenSharedHandle(handle, &mut opened);
        let _ = CloseHandle(handle);
        result.context("Direct3D 12 could not open a picture shared by Direct3D 11")?;
        let resource = opened.context("Direct3D 12 opened no picture")?;
        let raw = wgpu::hal::dx12::Device::texture_from_raw(
            resource,
            FORMAT,
            wgpu::TextureDimension::D2,
            extent,
            1,
            1,
        );
        Ok(device.create_texture_from_hal::<Dx12>(
            raw,
            &wgpu::TextureDescriptor {
                label: Some("shared with Direct3D 11"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage,
                view_formats: &[],
            },
            // As Direct3D 12 sees a texture it has just opened.
            wgpu::TextureUses::UNINITIALIZED,
        ))
    }
}

impl Other {
    fn new(
        device: &ID3D11Device,
        shared: &ID3D11Texture2D,
        size: (u32, u32),
        format: DXGI_FORMAT,
    ) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        unsafe {
            let mut copy = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut copy))
                .with_context(|| format!("a picture's format ({format:?}) cannot be drawn"))?;
            let copy = copy.context("CreateTexture2D returned nothing")?;
            let mut read = None;
            device
                .CreateShaderResourceView(&copy, None, Some(&mut read))
                .with_context(|| format!("a picture's format ({format:?}) cannot be read"))?;
            let mut target = None;
            device.CreateRenderTargetView(shared, None, Some(&mut target))?;
            Ok(Self {
                copy,
                read: read.context("no shader resource view")?,
                target: target.context("no render target view")?,
            })
        }
    }
}

/// Draws a picture of any format Direct3D 11 can read into a BGRA one, pixel for pixel.
/// This is the only drawing left to Direct3D 11: it is not an effect, only the way in
/// for a picture whose format cannot be copied (a camera's, with no alpha).
struct Converter {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
}

const CONVERT: &str = r#"
Texture2D tex : register(t0);
float4 vs(uint id : SV_VertexID) : SV_Position {
    return float4((id & 1) * 2.0 - 1.0, 1.0 - (id >> 1) * 2.0, 0, 1);
}
float4 ps(float4 pos : SV_Position) : SV_Target {
    return float4(tex.Load(int3(pos.xy, 0)).rgb, 1);
}
"#;

impl Converter {
    fn new(device: &ID3D11Device) -> Result<Self> {
        let vs = compile(b"vs\0", b"vs_4_0\0")?;
        let ps = compile(b"ps\0", b"ps_4_0\0")?;
        unsafe {
            let mut vertex = None;
            device.CreateVertexShader(&vs, None, Some(&mut vertex))?;
            let mut pixel = None;
            device.CreatePixelShader(&ps, None, Some(&mut pixel))?;
            Ok(Self {
                vertex: vertex.context("no vertex shader")?,
                pixel: pixel.context("no pixel shader")?,
            })
        }
    }

    /// Called with the device's lock held.
    unsafe fn draw(&self, c: &ID3D11DeviceContext, other: &Other, size: (u32, u32)) {
        unsafe {
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.VSSetShader(&self.vertex, None);
            c.PSSetShader(&self.pixel, None);
            c.RSSetState(None);
            c.OMSetBlendState(None, None, u32::MAX);
            c.OMSetRenderTargets(Some(&[Some(other.target.clone())]), None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: size.0 as f32,
                Height: size.1 as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            c.PSSetShaderResources(0, Some(&[Some(other.read.clone())]));
            c.Draw(4, 0);
            // Nothing here is held by the device between frames.
            c.PSSetShaderResources(0, Some(&[None]));
            c.OMSetRenderTargets(None, None);
        }
    }
}

fn compile(entry: &[u8], target: &[u8]) -> Result<Vec<u8>> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let result = unsafe {
        D3DCompile(
            CONVERT.as_ptr() as *const c_void,
            CONVERT.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr()),
            PCSTR(target.as_ptr()),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    let bytes = |blob: &ID3DBlob| unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
            .to_vec()
    };
    if let Err(e) = result {
        let said = errors
            .as_ref()
            .map(|b| String::from_utf8_lossy(&bytes(b)).into_owned())
            .unwrap_or_default();
        bail!("the shader that takes in pictures of other formats did not compile: {e} {said}");
    }
    code.as_ref()
        .map(bytes)
        .ok_or_else(|| anyhow!("the shader compiler gave nothing back"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Place;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
        D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_USAGE_STAGING,
        D3D11CreateDevice,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8X8_UNORM;

    fn device() -> (ID3D11Device, ID3D11DeviceContext) {
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .unwrap();
        }
        let device: ID3D11Device = device.unwrap();
        unsafe {
            let _ = device
                .cast::<ID3D11Multithread>()
                .unwrap()
                .SetMultithreadProtected(true);
        }
        (device, context.unwrap())
    }

    /// A picture of one color.
    fn solid(
        device: &ID3D11Device,
        size: (u32, u32),
        format: DXGI_FORMAT,
        bgra: [u8; 4],
    ) -> ID3D11Texture2D {
        let pixels: Vec<u8> = (0..size.0 * size.1).flat_map(|_| bgra).collect();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr() as *const c_void,
            SysMemPitch: size.0 * 4,
            SysMemSlicePitch: 0,
        };
        let mut made = None;
        unsafe {
            device
                .CreateTexture2D(&desc, Some(&data), Some(&mut made))
                .unwrap()
        };
        made.unwrap()
    }

    /// The canvas's pixel at (x, y) as Direct3D 11 reads it: blue, green, red, alpha.
    fn pixel(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        c: &Compositor,
        x: u32,
        y: u32,
    ) -> [u8; 4] {
        let (w, h) = c.size();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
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
        unsafe {
            let mut staging = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .unwrap();
            let staging = staging.unwrap();
            context.CopyResource(&staging, c.canvas());
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .unwrap();
            let at = mapped
                .pData
                .cast::<u8>()
                .add((y * mapped.RowPitch + x * 4) as usize);
            let found = std::slice::from_raw_parts(at, 4).try_into().unwrap();
            context.Unmap(&staging, 0);
            found
        }
    }

    fn close(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter()
            .zip(b)
            .all(|(x, y)| (*x as i32 - y as i32).abs() <= 3)
    }

    const RED: [u8; 4] = [0, 0, 255, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];

    #[test]
    fn direct3d_11_pictures_are_drawn_and_the_canvas_comes_back_as_one() {
        let (device, context) = device();
        let mut c = Compositor::new(&device, &context, 640, 360, Filter::Fast).unwrap();
        let red = solid(&device, (320, 180), DXGI_FORMAT_B8G8R8A8_UNORM, RED);
        c.load(1, &red, 0, 320, 180).unwrap();
        // A camera's format: no alpha, whatever its fourth byte says.
        let green = solid(
            &device,
            (100, 100),
            DXGI_FORMAT_B8G8R8X8_UNORM,
            [0, 255, 0, 0],
        );
        c.load(2, &green, 0, 100, 100).unwrap();
        let corner = Place {
            x: 0.75,
            y: 0.75,
            w: 0.5,
            h: 0.5,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
        };
        c.render(&[
            LayerSpec {
                key: 1,
                effects: &[],
                place: None,
            },
            LayerSpec {
                key: 2,
                effects: &[],
                place: Some(corner),
            },
        ])
        .unwrap();
        let found = pixel(&device, &context, &c, 100, 100);
        assert!(close(found, RED), "{found:?}");
        let found = pixel(&device, &context, &c, 500, 300);
        assert!(close(found, GREEN), "{found:?}");
        assert_eq!(c.size_of(2, &[]), Some((100, 100)));

        let small = c
            .render_small(&[LayerSpec {
                key: 2,
                effects: &[],
                place: None,
            }])
            .unwrap();
        let middle = ((small.height / 2 * small.width + small.width / 2) * 4) as usize;
        assert!(close(
            small.pixels[middle..middle + 4].try_into().unwrap(),
            GREEN
        ));
        assert!(c.snapshot(1, &[]).unwrap().is_some());
        c.forget(1);
        assert!(!c.has(1) && c.snapshot(1, &[]).unwrap().is_none());
    }

    /// A picture drawn much smaller is drawn from a copy with smaller copies of itself,
    /// kept until the picture changes: a new frame must be seen as a change.
    #[test]
    fn a_new_frame_is_seen_when_the_picture_is_drawn_small() {
        let (device, context) = device();
        let mut c = Compositor::new(&device, &context, 640, 360, Filter::Smooth).unwrap();
        let small = Place {
            x: 0.5,
            y: 0.5,
            w: 0.2,
            h: 0.2,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
        };
        let layers = [LayerSpec {
            key: 1,
            effects: &[],
            place: Some(small),
        }];
        for color in [RED, GREEN, RED] {
            let picture = solid(&device, (1280, 720), DXGI_FORMAT_B8G8R8A8_UNORM, color);
            c.load(1, &picture, 0, 1280, 720).unwrap();
            c.render(&layers).unwrap();
            // Drawn again with nothing new: the same.
            c.render(&layers).unwrap();
            let found = pixel(&device, &context, &c, 320, 180);
            assert!(close(found, color), "{found:?}, not {color:?}");
        }
    }

    /// Every frame a new color goes in and the canvas is read straight after: with the
    /// two devices out of step, a frame would show the color before, or none.
    #[test]
    fn each_frame_shows_what_was_loaded_for_it() {
        let (device, context) = device();
        let mut c = Compositor::new(&device, &context, 1920, 1080, Filter::Fast).unwrap();
        let pictures: Vec<([u8; 4], ID3D11Texture2D)> = (0..8u8)
            .map(|i| {
                let color = [i * 30, 255 - i * 30, 40 + i * 20, 255];
                (
                    color,
                    solid(&device, (2560, 1440), DXGI_FORMAT_B8G8R8A8_UNORM, color),
                )
            })
            .collect();
        let started = std::time::Instant::now();
        let mut asking = std::time::Duration::ZERO;
        let frames = 240;
        for frame in 0..frames {
            let (color, picture) = &pictures[frame % pictures.len()];
            let asked = std::time::Instant::now();
            c.load(1, picture, 0, 2560, 1440).unwrap();
            c.render(&[LayerSpec {
                key: 1,
                effects: &[Effect::Sharpen { amount: 0.0 }],
                place: None,
            }])
            .unwrap();
            asking += asked.elapsed();
            let found = pixel(&device, &context, &c, 960, 540);
            assert!(
                close(found, *color),
                "frame {frame}: {found:?}, not {color:?}"
            );
        }
        eprintln!(
            "{:.2} ms a frame with the canvas read back, {:.2} ms of it asking for the frame",
            started.elapsed().as_secs_f64() * 1000.0 / frames as f64,
            asking.as_secs_f64() * 1000.0 / frames as f64
        );
    }
}
