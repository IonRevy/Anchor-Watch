//! What the two captures that leave Windows's outline out share: textures of our own that
//! pictures are handed out from, and the mouse pointer drawn onto them (neither Desktop
//! Duplication nor `PrintWindow` puts it in the picture, as Windows Graphics Capture does).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND,
    D3D11_BLEND_DESC, D3D11_BLEND_INV_DEST_COLOR, D3D11_BLEND_INV_SRC_ALPHA,
    D3D11_BLEND_INV_SRC_COLOR, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BLEND_ZERO,
    D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER, D3D11_CULL_NONE,
    D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_RASTERIZER_DESC,
    D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetObjectW, HBITMAP, HDC, HGDIOBJ,
    SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, HCURSOR,
    ICONINFO,
};
use windows::core::{Interface, PCSTR};

use crate::clock::{Clock, TICKS_PER_SEC};

/// Direct3D 11 objects are free-threaded (the device is made with multithread protection),
/// but their Rust types do not say so.
pub(crate) struct Handover<T>(pub T);
unsafe impl<T> Send for Handover<T> {}

/// A picture ready for whoever asks for the newest frame.
pub(crate) struct Published {
    pub texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    /// Set while the frame is out: its texture is not drawn into until it is back.
    pub held: Arc<AtomicBool>,
}

/// What a capture's thread and the capture itself both see.
#[derive(Default)]
pub(crate) struct Shared {
    pub latest: Mutex<Option<Handover<Published>>>,
    pub stop: AtomicBool,
    /// What was captured is gone: the window closed, the monitor was unplugged.
    pub closed: AtomicBool,
    /// Nothing can be had this way (a window that prints black): Windows Graphics Capture
    /// is to take over.
    pub unfit: AtomicBool,
    /// How many pictures were made since this was last asked: more than are taken, when
    /// they come faster than whoever takes them looks.
    pub made: AtomicU32,
    /// When the next picture is wanted, in performance-counter ticks: a little before
    /// whoever takes them will next look. Pictures are drawn only from then on.
    wanted_at: AtomicI64,
    /// How long after one picture is taken the next is wanted; 0: at once.
    wait: AtomicI64,
}

impl Shared {
    /// Pictures are taken `fps` times a second (0: no telling, so each is drawn).
    pub fn set_rate(&self, fps: u32) {
        let wait = if fps == 0 {
            0
        } else {
            TICKS_PER_SEC / fps as i64 * 9 / 10
        };
        self.wait.store(wait, Ordering::Relaxed);
    }

    /// Whether a picture drawn at `now` would be wanted.
    pub fn due(&self, now: i64) -> bool {
        now >= self.wanted_at.load(Ordering::Relaxed)
    }

    pub fn take(&self) -> Option<Published> {
        let published = self.latest.lock().unwrap().take()?.0;
        published.held.store(true, Ordering::Release);
        let wait = self.wait.load(Ordering::Relaxed);
        self.wanted_at
            .store(Clock::new().now() + wait, Ordering::Relaxed);
        Some(published)
    }
}

struct Slot {
    texture: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
    held: Arc<AtomicBool>,
}

/// Three BGRA textures of one size. One can be with the consumer and one waiting to be
/// taken; the third is free to draw the next picture into.
pub(crate) struct Pool {
    device: ID3D11Device,
    size: (u32, u32),
    slots: Vec<Slot>,
    last: Option<usize>,
}

impl Pool {
    pub fn new(device: &ID3D11Device) -> Self {
        Self {
            device: device.clone(),
            size: (0, 0),
            slots: Vec::new(),
            last: None,
        }
    }

    /// A texture of `size` that nobody reads. Textures of another size are replaced; one
    /// still out stays alive for as long as it is held.
    pub fn next(&mut self, size: (u32, u32)) -> Result<usize> {
        if size != self.size || self.slots.is_empty() {
            let mut slots = Vec::with_capacity(3);
            for _ in 0..3 {
                let (texture, view, _) = target(&self.device, size)?;
                slots.push(Slot {
                    texture,
                    view,
                    held: Arc::new(AtomicBool::new(false)),
                });
            }
            self.slots = slots;
            self.size = size;
            self.last = None;
        }
        self.slots
            .iter()
            .enumerate()
            .position(|(i, slot)| Some(i) != self.last && !slot.held.load(Ordering::Acquire))
            .context("every capture texture is in use")
    }

    pub fn texture(&self, index: usize) -> &ID3D11Texture2D {
        &self.slots[index].texture
    }

    pub fn view(&self, index: usize) -> &ID3D11RenderTargetView {
        &self.slots[index].view
    }

    /// Makes texture `index` the newest picture and says so.
    pub fn publish(&mut self, index: usize, shared: &Shared, arrived: &Sender<()>) {
        let slot = &self.slots[index];
        *shared.latest.lock().unwrap() = Some(Handover(Published {
            texture: slot.texture.clone(),
            width: self.size.0,
            height: self.size.1,
            held: slot.held.clone(),
        }));
        self.last = Some(index);
        shared.made.fetch_add(1, Ordering::Relaxed);
        let _ = arrived.send(());
    }
}

/// A BGRA texture that can be drawn into and read from.
pub(crate) fn target(
    device: &ID3D11Device,
    size: (u32, u32),
) -> Result<(
    ID3D11Texture2D,
    ID3D11RenderTargetView,
    ID3D11ShaderResourceView,
)> {
    let texture = texture(
        device,
        size,
        (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        None,
    )?;
    let mut view = None;
    let mut read = None;
    unsafe {
        device.CreateRenderTargetView(&texture, None, Some(&mut view))?;
        device.CreateShaderResourceView(&texture, None, Some(&mut read))?;
    }
    Ok((
        texture,
        view.context("no render target view")?,
        read.context("no shader resource view")?,
    ))
}

fn texture(
    device: &ID3D11Device,
    size: (u32, u32),
    bind: u32,
    pixels: Option<&[u8]>,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0.max(1),
        Height: size.1.max(1),
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let data = pixels.map(|p| D3D11_SUBRESOURCE_DATA {
        pSysMem: p.as_ptr() as *const c_void,
        SysMemPitch: size.0 * 4,
        SysMemSlicePitch: 0,
    });
    let mut made = None;
    unsafe {
        device.CreateTexture2D(&desc, data.as_ref().map(|d| d as *const _), Some(&mut made))?;
    }
    made.context("no texture")
}

// ---------------------------------------------------------------------------------
// A bitmap GDI can draw into

/// A 32-bit top-down bitmap with a device context to draw into it.
pub(crate) struct Bitmap {
    pub dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *mut u8,
    pub size: (i32, i32),
}

impl Bitmap {
    pub fn new(size: (i32, i32)) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.0,
                // Negative: the first row is the top one.
                biHeight: -size.1,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(anyhow!("Windows gave no device context to draw into"));
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(bitmap) if !bits.is_null() => bitmap,
                _ => {
                    let _ = DeleteDC(dc);
                    return Err(anyhow!(
                        "Windows gave no {} x {} bitmap to draw into",
                        size.0,
                        size.1
                    ));
                }
            };
            let before = SelectObject(dc, bitmap.into());
            Ok(Self {
                dc,
                bitmap,
                before,
                bits: bits as *mut u8,
                size,
            })
        }
    }

    /// Bytes from one row to the next.
    pub fn stride(&self) -> usize {
        self.size.0 as usize * 4
    }

    /// The pixels, blue green red and a fourth byte GDI leaves meaningless, rows packed.
    pub fn pixels(&mut self) -> &mut [u8] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.stride() * self.size.1 as usize)
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

// ---------------------------------------------------------------------------------
// Drawing

const SHADERS: &str = r#"
cbuffer C : register(b0) {
    float4 turn;    // The picture read is turned: uv = 0.5 + (dot(turn.xy, c), dot(turn.zw, c)).
};
Texture2D picture : register(t0);
SamplerState nearest : register(s0);
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint id : SV_VertexID) {
    float2 p = float2(id & 1, id >> 1);
    float2 c = p - 0.5;
    V o;
    o.pos = float4(p.x * 2 - 1, 1 - p.y * 2, 0, 1);
    o.uv = 0.5 + float2(dot(turn.xy, c), dot(turn.zw, c));
    return o;
}
float4 ps(V i) : SV_Target { return picture.Sample(nearest, i.uv); }
"#;

fn compile(entry: &[u8], target: &[u8]) -> Result<Vec<u8>> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let result = unsafe {
        D3DCompile(
            SHADERS.as_ptr() as *const c_void,
            SHADERS.len(),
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
        return Err(anyhow!(
            "a shader of the capture did not compile: {e} {said}"
        ));
    }
    code.as_ref()
        .map(bytes)
        .context("the shader compiler gave nothing back")
}

/// The pointer as it looks now: what is drawn over the picture, and what turns the
/// picture's colors round (the text pointer does).
struct Shape {
    cursor: isize,
    size: (i32, i32),
    hot: (i32, i32),
    over: ID3D11ShaderResourceView,
    inverts: Option<ID3D11ShaderResourceView>,
}

/// How a picture read is turned on its way into the one drawn (a monitor on its side).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Turn {
    None,
    Quarter,
    Half,
    ThreeQuarters,
}

impl Turn {
    fn matrix(self) -> [f32; 4] {
        match self {
            Turn::None => [1.0, 0.0, 0.0, 1.0],
            Turn::Quarter => [0.0, 1.0, -1.0, 0.0],
            Turn::Half => [-1.0, 0.0, 0.0, -1.0],
            Turn::ThreeQuarters => [0.0, -1.0, 1.0, 0.0],
        }
    }
}

/// Draws pictures and the mouse pointer into capture textures. Everything it sets on the
/// device context is set again by whoever draws next, and it draws with the device's lock
/// held, as the Studio's canvas does, so the two are never mixed.
pub(crate) struct Painter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    lock: ID3D11Multithread,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    over: ID3D11BlendState,
    inverting: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    shape: Option<Shape>,
    /// A pointer that could not be read is not tried again until it changes.
    failed: isize,
}

impl Painter {
    pub fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self> {
        unsafe {
            let code = compile(b"vs\0", b"vs_4_0\0")?;
            let mut vertex = None;
            device.CreateVertexShader(&code, None, Some(&mut vertex))?;
            let code = compile(b"ps\0", b"ps_4_0\0")?;
            let mut pixel = None;
            device.CreatePixelShader(&code, None, Some(&mut pixel))?;
            let mut constants = None;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )?;
            let mut sampler = None;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_POINT,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            // The picture's own alpha is left as it is by both.
            let blend = |source: D3D11_BLEND, dest: D3D11_BLEND| -> Result<ID3D11BlendState> {
                let mut desc = D3D11_BLEND_DESC::default();
                desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                    BlendEnable: true.into(),
                    SrcBlend: source,
                    DestBlend: dest,
                    BlendOp: D3D11_BLEND_OP_ADD,
                    SrcBlendAlpha: D3D11_BLEND_ZERO,
                    DestBlendAlpha: D3D11_BLEND_ONE,
                    BlendOpAlpha: D3D11_BLEND_OP_ADD,
                    RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
                };
                let mut state = None;
                device.CreateBlendState(&desc, Some(&mut state))?;
                state.context("no blend state")
            };
            let mut raster = None;
            device.CreateRasterizerState(
                &D3D11_RASTERIZER_DESC {
                    FillMode: D3D11_FILL_SOLID,
                    CullMode: D3D11_CULL_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                Some(&mut raster),
            )?;
            Ok(Self {
                device: device.clone(),
                context: context.clone(),
                lock: device.cast()?,
                vertex: vertex.context("no vertex shader")?,
                pixel: pixel.context("no pixel shader")?,
                constants: constants.context("no constant buffer")?,
                sampler: sampler.context("no sampler")?,
                // The pointer's colors come multiplied by its alpha already.
                over: blend(D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA)?,
                // White gives the opposite of what is there, black leaves it.
                inverting: blend(D3D11_BLEND_INV_DEST_COLOR, D3D11_BLEND_INV_SRC_COLOR)?,
                raster: raster.context("no rasterizer state")?,
                shape: None,
                failed: 0,
            })
        }
    }

    /// Runs `draw` with the device's lock held: nothing another thread does with the
    /// device comes between its calls.
    pub fn locked<R>(&mut self, draw: impl FnOnce(&mut Self) -> R) -> R {
        unsafe { self.lock.Enter() };
        let result = draw(self);
        unsafe { self.lock.Leave() };
        result
    }

    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    /// The state every draw here shares. Call with the lock held.
    fn begin(&self, target: &ID3D11RenderTargetView) {
        unsafe {
            let c = &self.context;
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.VSSetShader(&self.vertex, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            c.PSSetShader(&self.pixel, None);
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.RSSetState(&self.raster);
            c.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
        }
    }

    /// Lets go of what was bound.
    fn end(&self) {
        unsafe {
            let c = &self.context;
            c.PSSetShaderResources(0, Some(&[None]));
            c.OMSetRenderTargets(None, None);
            c.OMSetBlendState(None, None, u32::MAX);
        }
    }

    fn quad(
        &self,
        picture: &ID3D11ShaderResourceView,
        place: (i32, i32, i32, i32),
        turn: Turn,
        blend: Option<&ID3D11BlendState>,
    ) {
        unsafe {
            let c = &self.context;
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: place.0 as f32,
                TopLeftY: place.1 as f32,
                Width: place.2 as f32,
                Height: place.3 as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            match blend {
                Some(blend) => c.OMSetBlendState(blend, None, u32::MAX),
                None => c.OMSetBlendState(None, None, u32::MAX),
            }
            let matrix = turn.matrix();
            c.UpdateSubresource(
                &self.constants,
                0,
                None,
                matrix.as_ptr() as *const c_void,
                0,
                0,
            );
            c.PSSetShaderResources(0, Some(&[Some(picture.clone())]));
            c.Draw(4, 0);
        }
    }

    /// Fills `target` (`size` pixels) with `picture`, turned. Call with the lock held.
    pub fn turned(
        &self,
        target: &ID3D11RenderTargetView,
        size: (u32, u32),
        picture: &ID3D11ShaderResourceView,
        turn: Turn,
    ) {
        self.begin(target);
        self.quad(picture, (0, 0, size.0 as i32, size.1 as i32), turn, None);
        self.end();
    }

    /// Draws the mouse pointer onto `target`, whose top left corner is at `origin` on the
    /// desktop, if it is showing and `wanted` says so for where it points. Call with the
    /// lock held.
    pub fn pointer(
        &mut self,
        target: &ID3D11RenderTargetView,
        origin: (i32, i32),
        wanted: impl FnOnce(POINT) -> bool,
    ) {
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetCursorInfo(&mut info) }.is_err()
            || info.flags.0 & CURSOR_SHOWING.0 == 0
            || info.hCursor.is_invalid()
            || !wanted(info.ptScreenPos)
        {
            return;
        }
        self.pointer_at(target, origin, info.hCursor, info.ptScreenPos);
    }

    /// Draws pointer `pointer`, pointing at `at` on the desktop, onto `target`, whose top
    /// left corner is at `origin`. Call with the lock held.
    pub(crate) fn pointer_at(&mut self, target: &ID3D11RenderTargetView, origin: (i32, i32), pointer: HCURSOR, at: POINT) {
        let cursor = pointer.0 as isize;
        if self.shape.as_ref().is_none_or(|s| s.cursor != cursor) {
            if self.failed == cursor {
                return;
            }
            match shape(&self.device, pointer) {
                Ok(shape) => self.shape = Some(shape),
                Err(e) => {
                    // Said once for each pointer: it is left out of the picture.
                    eprintln!("capture: this mouse pointer's shape could not be read, so it is not drawn: {e:#}");
                    self.failed = cursor;
                    return;
                }
            }
        }
        let Some(shape) = &self.shape else { return };
        let place = (
            at.x - shape.hot.0 - origin.0,
            at.y - shape.hot.1 - origin.1,
            shape.size.0,
            shape.size.1,
        );
        self.begin(target);
        self.quad(&shape.over, place, Turn::None, Some(&self.over));
        if let Some(inverts) = &shape.inverts {
            self.quad(inverts, place, Turn::None, Some(&self.inverting));
        }
        self.end();
    }
}

/// Where the mouse pointer points on the desktop, if it is showing.
pub(crate) fn pointer_at() -> Option<POINT> {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    (unsafe { GetCursorInfo(&mut info) }.is_ok() && info.flags.0 & CURSOR_SHOWING.0 != 0)
        .then_some(info.ptScreenPos)
}

/// Whether a point of the desktop lies in a rectangle of it.
pub(crate) fn inside(point: POINT, area: &RECT) -> bool {
    point.x >= area.left && point.x < area.right && point.y >= area.top && point.y < area.bottom
}

/// Where the pointer's picture lies on the desktop, given where it points. Used to tell
/// whether any of it is on a monitor.
pub(crate) fn near(point: POINT, area: &RECT) -> bool {
    // No pointer is larger than this in any direction from where it points.
    const REACH: i32 = 256;
    point.x >= area.left - REACH
        && point.x < area.right + REACH
        && point.y >= area.top - REACH
        && point.y < area.bottom + REACH
}

/// Reads a pointer's look by drawing it on black and on white: what differs between the
/// two is see-through, and what comes out lighter on black than on white turns the
/// colors under it round.
fn shape(device: &ID3D11Device, cursor: HCURSOR) -> Result<Shape> {
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(cursor.into(), &mut info)?;
        let mut measured = BITMAP::default();
        let colored = !info.hbmColor.is_invalid();
        let source = if colored { info.hbmColor } else { info.hbmMask };
        let read = GetObjectW(
            source.into(),
            size_of::<BITMAP>() as i32,
            Some(&mut measured as *mut BITMAP as *mut c_void),
        );
        if colored {
            let _ = DeleteObject(info.hbmColor.into());
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(info.hbmMask.into());
        }
        if read == 0 {
            return Err(anyhow!("the pointer has no picture"));
        }
        // A pointer of two colors keeps both its masks in one bitmap, one over the other.
        let size = (
            measured.bmWidth,
            if colored {
                measured.bmHeight
            } else {
                measured.bmHeight / 2
            },
        );
        if size.0 <= 0 || size.1 <= 0 || size.0 > 1024 || size.1 > 1024 {
            return Err(anyhow!("the pointer has no size"));
        }
        let mut bitmap = Bitmap::new(size)?;
        let mut on = |fill: u8| -> Result<Vec<u8>> {
            bitmap.pixels().fill(fill);
            DrawIconEx(
                bitmap.dc,
                0,
                0,
                cursor.into(),
                size.0,
                size.1,
                0,
                None,
                DI_NORMAL,
            )?;
            Ok(bitmap.pixels().to_vec())
        };
        let black = on(0)?;
        let white = on(255)?;
        let mut over = vec![0u8; black.len()];
        let mut inverts = vec![0u8; black.len()];
        let mut any_inverts = false;
        let pixels = black
            .as_chunks::<4>()
            .0
            .iter()
            .zip(white.as_chunks::<4>().0);
        for (i, (b, w)) in pixels.enumerate() {
            let at = i * 4;
            if (0..3).any(|c| b[c] > w[c]) {
                inverts[at..at + 4].fill(255);
                any_inverts = true;
            } else {
                let through = (0..3).map(|c| w[c] - b[c]).max().unwrap_or(0);
                over[at..at + 3].copy_from_slice(&b[..3]);
                over[at + 3] = 255 - through;
            }
        }
        let view = |pixels: &[u8]| -> Result<ID3D11ShaderResourceView> {
            let texture = texture(
                device,
                (size.0 as u32, size.1 as u32),
                D3D11_BIND_SHADER_RESOURCE.0 as u32,
                Some(pixels),
            )?;
            let mut read = None;
            device.CreateShaderResourceView(&texture, None, Some(&mut read))?;
            read.context("no shader resource view")
        };
        Ok(Shape {
            cursor: cursor.0 as isize,
            size,
            hot: (info.xHotspot as i32, info.yHotspot as i32),
            over: view(&over)?,
            inverts: if any_inverts {
                Some(view(&inverts)?)
            } else {
                None
            },
        })
    }
}
