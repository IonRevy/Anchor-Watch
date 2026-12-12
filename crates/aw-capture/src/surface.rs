//! A video surface of the app's own: a child window that decoded pictures (NV12, on the
//! graphics card) are drawn into directly, laid over the page where a stream is shown.
//!
//! The page's player shows what the web view decodes itself. A stream it cannot decode
//! (HEVC, decoded by a plugin's program) has no way into it short of being encoded again,
//! so its pictures are drawn here instead: converted to RGB by a small shader, fitted into
//! the window with its shape kept, and presented.
//!
//! The window takes no clicks and no pointer: everything goes through it to the page
//! underneath, which keeps deciding what a click on the stream does. Nothing of the page
//! can be drawn over it, though: what the page shows on top of a stream has to sit beside
//! it, or go without, while a surface is up.
//!
//! The window is made on the thread that owns its parent ([`make_window`]); drawing
//! happens on whichever thread decodes ([`Surface`]).

use std::ffi::c_void;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_SAMPLER_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_VIEWPORT, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11PixelShader, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1,
};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetParent, HTTRANSPARENT, HWND_TOP, IsWindow, RegisterClassW, SWP_HIDEWINDOW, SWP_NOACTIVATE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SetParent, SetWindowPos, WINDOW_EX_STYLE, WM_NCHITTEST, WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_DISABLED,
};
use windows::core::{Interface, PCSTR, w};

use crate::gpu::Gpu;

/// One triangle over the whole target, and NV12 (BT.709, limited range, as the app's
/// streams are) turned to RGB.
const SHADERS: &str = r#"
Texture2D<float> luma : register(t0);
Texture2D<float2> chroma : register(t1);
SamplerState smooth : register(s0);
struct Across { float4 at : SV_Position; float2 uv : TEXCOORD0; };
Across vs(uint id : SV_VertexID) {
    Across o;
    o.uv = float2((id << 1) & 2, id & 2);
    o.at = float4(o.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}
float4 ps(Across i) : SV_Target {
    float y = (luma.Sample(smooth, i.uv) - 16.0 / 255.0) * (255.0 / 219.0);
    float2 c = (chroma.Sample(smooth, i.uv) - 128.0 / 255.0) * (255.0 / 224.0);
    return float4(saturate(float3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x)), 1);
}
"#;

fn compile(entry: &[u8], target: &[u8]) -> Result<Vec<u8>> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let result = unsafe { D3DCompile(SHADERS.as_ptr() as *const c_void, SHADERS.len(), PCSTR::null(), None, None, PCSTR(entry.as_ptr()), PCSTR(target.as_ptr()), 0, 0, &mut code, Some(&mut errors)) };
    let bytes = |blob: &ID3DBlob| unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()).to_vec() };
    if let Err(e) = result {
        let said = errors.as_ref().map(|b| String::from_utf8_lossy(&bytes(b)).into_owned()).unwrap_or_default();
        anyhow::bail!("the shader that draws a video surface did not compile: {e} {said}");
    }
    code.as_ref().map(bytes).context("the shader compiler gave nothing back")
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // Not there for the pointer: whatever is under it gets the click.
    if message == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// Makes the surface's window as a child of `parent`, hidden and of no size. To be called
/// on the thread that owns `parent`. Gives its handle.
pub fn make_window(parent: isize) -> Result<isize> {
    unsafe {
        let class = w!("AnchorWatchVideoSurface");
        // Registered once; a second registration fails and changes nothing.
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(window_proc), lpszClassName: class, hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), ..Default::default() });
        let window = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WS_CHILD | WS_CLIPSIBLINGS | WS_DISABLED, 0, 0, 0, 0, Some(HWND(parent as *mut _)), None, Some(HINSTANCE::default()), None)
            .context("the video surface's window could not be made")?;
        Ok(window.0 as isize)
    }
}

/// Puts the window at `x`, `y` in its parent, `width` by `height` (in the parent's own
/// pixels), over its siblings, and shows it; or hides it.
pub fn place_window(window: isize, x: i32, y: i32, width: i32, height: i32, shown: bool) {
    let flags = SWP_NOACTIVATE | if shown && width > 0 && height > 0 { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
    unsafe {
        let _ = SetWindowPos(HWND(window as *mut _), Some(HWND_TOP), x, y, width.max(0), height.max(0), flags);
    }
}

/// Whether the window is still there: it goes with its parent, if that is closed with
/// the window still in it.
pub fn is_window(window: isize) -> bool {
    unsafe { IsWindow(Some(HWND(window as *mut _))).as_bool() }
}

/// Moves the window into another parent (the app's main window, or a POP window while
/// the stream is in one), hidden until it is placed there. On the thread that owns the
/// windows. Nothing happens if it is there already.
pub fn move_window(window: isize, parent: isize) {
    unsafe {
        let (window, parent) = (HWND(window as *mut _), HWND(parent as *mut _));
        if !IsWindow(Some(window)).as_bool() || !IsWindow(Some(parent)).as_bool() || GetParent(window).ok() == Some(parent) {
            return;
        }
        let _ = SetWindowPos(window, None, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOZORDER | SWP_HIDEWINDOW);
        let _ = SetParent(window, Some(parent));
    }
}

/// The window's parent, if it has one.
pub fn parent_of(window: isize) -> Option<isize> {
    unsafe { GetParent(HWND(window as *mut _)).ok().map(|p| p.0 as isize) }
}

/// Takes the window away. On the thread that made it.
pub fn close_window(window: isize) {
    unsafe {
        let _ = DestroyWindow(HWND(window as *mut _));
    }
}

/// What draws into a surface's window.
pub struct Surface {
    window: isize,
    swap: IDXGISwapChain1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    lock: ID3D11Multithread,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    /// The view of what is drawn into, and the size it was made for.
    target: Option<(ID3D11RenderTargetView, u32, u32)>,
    /// The pictures' views, by the picture: brightness and color.
    views: Vec<(usize, ID3D11ShaderResourceView, ID3D11ShaderResourceView)>,
}

// Used on one thread at a time (the one that decodes); the device is told to guard itself.
unsafe impl Send for Surface {}

impl Surface {
    /// Draws into `window` (from [`make_window`]) with `gpu`'s device, which is the one
    /// the pictures are on.
    pub fn new(gpu: &Gpu, window: isize) -> Result<Self> {
        unsafe {
            let device = gpu.device.clone();
            let context = gpu.context.clone();
            let lock: ID3D11Multithread = context.cast()?;
            let _ = lock.SetMultithreadProtected(true);
            let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                // The window's own size, taken again whenever it changes.
                Width: 8,
                Height: 8,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let swap = factory.CreateSwapChainForHwnd(&device, HWND(window as *mut _), &desc, None, None).context("the video surface could not be given pictures to show")?;
            let _ = factory.MakeWindowAssociation(HWND(window as *mut _), DXGI_MWA_NO_ALT_ENTER);
            let code = compile(b"vs\0", b"vs_4_0\0")?;
            let mut vertex = None;
            device.CreateVertexShader(&code, None, Some(&mut vertex))?;
            let code = compile(b"ps\0", b"ps_4_0\0")?;
            let mut pixel = None;
            device.CreatePixelShader(&code, None, Some(&mut pixel))?;
            let mut sampler = None;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            Ok(Self {
                window,
                swap,
                device,
                context,
                lock,
                vertex: vertex.context("no vertex shader")?,
                pixel: pixel.context("no pixel shader")?,
                sampler: sampler.context("no sampler")?,
                target: None,
                views: Vec::new(),
            })
        }
    }

    fn views(&mut self, picture: &ID3D11Texture2D) -> Result<(ID3D11ShaderResourceView, ID3D11ShaderResourceView)> {
        let key = picture.as_raw() as usize;
        if let Some((_, luma, chroma)) = self.views.iter().find(|(k, _, _)| *k == key) {
            return Ok((luma.clone(), chroma.clone()));
        }
        // An NV12 picture is read as two: its brightness, and its color at half the size.
        let view = |format: DXGI_FORMAT| -> Result<ID3D11ShaderResourceView> {
            let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 } },
            };
            let mut made = None;
            unsafe { self.device.CreateShaderResourceView(picture, Some(&desc), Some(&mut made))? };
            made.context("no view of a decoded picture")
        };
        let (luma, chroma) = (view(DXGI_FORMAT_R8_UNORM)?, view(DXGI_FORMAT_R8G8_UNORM)?);
        if self.views.len() >= 8 {
            self.views.remove(0);
        }
        self.views.push((key, luma.clone(), chroma.clone()));
        Ok((luma, chroma))
    }

    /// Draws `picture` (NV12, `width` by `height`) as large as fits the window, its shape
    /// kept, and shows it. A window of no size shows nothing.
    pub fn draw(&mut self, picture: &ID3D11Texture2D, width: u32, height: u32) -> Result<()> {
        let mut client = RECT::default();
        unsafe { GetClientRect(HWND(self.window as *mut _), &mut client)? };
        let (across, down) = ((client.right - client.left).max(0) as u32, (client.bottom - client.top).max(0) as u32);
        if across == 0 || down == 0 || width == 0 || height == 0 {
            return Ok(());
        }
        let (luma, chroma) = self.views(picture)?;
        unsafe {
            if self.target.as_ref().is_none_or(|(_, w, h)| (*w, *h) != (across, down)) {
                self.target = None;
                self.swap.ResizeBuffers(0, across, down, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
                let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
                let mut view = None;
                self.device.CreateRenderTargetView(&back, None, Some(&mut view))?;
                self.target = Some((view.context("no view to draw the video into")?, across, down));
            }
            let target = self.target.as_ref().expect("made above").0.clone();
            // As large as fits, in the middle.
            let scale = (across as f32 / width as f32).min(down as f32 / height as f32);
            let (w, h) = (width as f32 * scale, height as f32 * scale);
            self.lock.Enter();
            let c = &self.context;
            c.ClearRenderTargetView(&target, &[0.0, 0.0, 0.0, 1.0]);
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vertex, None);
            c.PSSetShader(&self.pixel, None);
            c.GSSetShader(None, None);
            c.PSSetShaderResources(0, Some(&[Some(luma), Some(chroma)]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.RSSetState(None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: (across as f32 - w) / 2.0, TopLeftY: (down as f32 - h) / 2.0, Width: w, Height: h, MinDepth: 0.0, MaxDepth: 1.0 }]));
            c.OMSetBlendState(None, None, u32::MAX);
            c.OMSetDepthStencilState(None, 0);
            c.OMSetRenderTargets(Some(&[Some(target)]), None);
            c.Draw(3, 0);
            c.OMSetRenderTargets(None, None);
            c.PSSetShaderResources(0, Some(&[None, None]));
            self.lock.Leave();
            // Shown at once: the stream has its own pace.
            self.swap.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}

/// For trying a surface outside the app (`aw-encode`'s `surface_show` example): a plain
/// window to be its parent, and its messages handled.
#[doc(hidden)]
pub mod testing {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WS_OVERLAPPEDWINDOW, WS_VISIBLE};

    unsafe extern "system" fn plain(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(window, message, w, l) }
    }

    /// A window of `width` by `height` at the top left of the screen.
    pub fn parent_window(width: i32, height: i32) -> Result<isize> {
        unsafe {
            let class = w!("AnchorWatchSurfaceTest");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), lpszClassName: class, hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), ..Default::default() });
            let window = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("Anchor Watch surface test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 40, 40, width, height, None, None, Some(HINSTANCE::default()), None)?;
            Ok(window.0 as isize)
        }
    }

    /// Handles what the windows of this thread were sent.
    pub fn pump() {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}
