//! Whether a picture is the one before it, told on the graphics card.
//!
//! Windows Graphics Capture hands over pictures at the screen's rate whether anything on
//! them changed or not (before Windows 11 24H2 it does not say which parts did), and
//! every picture taken for new is converted and encoded: 60 a second of a desktop nothing
//! moves on. So the two pictures are compared where they are: one pass over every pixel
//! that draws only where they differ, counted by the card. Nothing comes back to the
//! processor but that count.
//!
//! Costs one small draw for each picture that comes in, and a wait of a fraction of a
//! millisecond for the count. A card with other work (an encoder, a game) can be late
//! with it: the count is then asked for again when the next picture is wanted
//! ([`Told::Later`]), and the picture waits until it is known what it shows. Taking a
//! late count for "changed" had a still window encoded as a moving one whenever the card
//! was busy.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_QUERY_DESC, D3D11_QUERY_OCCLUSION, D3D11_RASTERIZER_DESC,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11PixelShader,
    ID3D11Query, ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC};
use windows::core::{Interface, PCSTR};

/// How long the card's count is waited for on the spot. It comes in about a tenth of a
/// millisecond with the card to ourselves; later than this, it is asked for again when
/// the next picture is wanted.
const SOON: Duration = Duration::from_millis(2);

/// What the card says of two pictures.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Told {
    Same,
    Changed,
    /// Not yet: ask again ([`Same::answer`]).
    Later,
}
/// Pictures whose views are kept: the capture's pool has three, and a resized window a
/// new three.
const VIEWS: usize = 6;

/// One triangle over the whole target; a pixel is drawn only where the two pictures
/// differ in color.
const SHADERS: &str = r#"
Texture2D<float4> one : register(t0);
Texture2D<float4> other : register(t1);
float4 vs(uint id : SV_VertexID) : SV_Position {
    return float4(id == 2 ? 3.0 : -1.0, id == 1 ? 3.0 : -1.0, 0, 1);
}
float4 ps(float4 at : SV_Position) : SV_Target {
    int3 p = int3(at.xy, 0);
    float3 apart = one.Load(p).rgb - other.Load(p).rgb;
    if (!any(apart)) discard;
    return 1;
}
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
    let bytes = |blob: &ID3DBlob| unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()).to_vec() };
    if let Err(e) = result {
        let said = errors.as_ref().map(|b| String::from_utf8_lossy(&bytes(b)).into_owned()).unwrap_or_default();
        return Err(anyhow!("the shader that compares pictures did not compile: {e} {said}"));
    }
    code.as_ref().map(bytes).context("the shader compiler gave nothing back")
}

struct Made {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    lock: ID3D11Multithread,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    raster: ID3D11RasterizerState,
    query: ID3D11Query,
    /// What is drawn into, and its size: as large as the pictures compared.
    target: Option<(ID3D11RenderTargetView, u32, u32)>,
    /// The pictures' views, by the picture.
    views: Vec<(usize, ID3D11ShaderResourceView)>,
}

impl Made {
    fn new(picture: &ID3D11Texture2D) -> Result<Self> {
        unsafe {
            let device = picture.GetDevice()?;
            let context = device.GetImmediateContext()?;
            let lock: ID3D11Multithread = context.cast()?;
            let code = compile(b"vs\0", b"vs_4_0\0")?;
            let mut vertex = None;
            device.CreateVertexShader(&code, None, Some(&mut vertex))?;
            let code = compile(b"ps\0", b"ps_4_0\0")?;
            let mut pixel = None;
            device.CreatePixelShader(&code, None, Some(&mut pixel))?;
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
            let mut query = None;
            device.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_OCCLUSION, MiscFlags: 0 }, Some(&mut query))?;
            Ok(Self {
                device,
                context,
                lock,
                vertex: vertex.context("no vertex shader")?,
                pixel: pixel.context("no pixel shader")?,
                raster: raster.context("no rasterizer state")?,
                query: query.context("no query")?,
                target: None,
                views: Vec::new(),
            })
        }
    }

    fn view(&mut self, picture: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        let key = picture.as_raw() as usize;
        if let Some((_, view)) = self.views.iter().find(|(k, _)| *k == key) {
            return Ok(view.clone());
        }
        let mut view = None;
        unsafe { self.device.CreateShaderResourceView(picture, None, Some(&mut view))? };
        let view = view.context("no view of a captured picture")?;
        if self.views.len() >= VIEWS {
            self.views.remove(0);
        }
        self.views.push((key, view.clone()));
        Ok(view)
    }

    fn target(&mut self, width: u32, height: u32) -> Result<ID3D11RenderTargetView> {
        if let Some((view, w, h)) = &self.target
            && (*w, *h) == (width, height)
        {
            return Ok(view.clone());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        unsafe {
            let mut texture = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let mut view = None;
            self.device.CreateRenderTargetView(&texture.context("no texture to compare into")?, None, Some(&mut view))?;
            let view = view.context("no view to compare into")?;
            self.target = Some((view.clone(), width, height));
            Ok(view)
        }
    }

    /// Has the card count the pixels of the two pictures' top-left `width` by `height`
    /// that differ, and waits `wait` for the count: None if it did not come in that time
    /// ([`Self::count`] asks again).
    fn differing(&mut self, one: &ID3D11Texture2D, other: &ID3D11Texture2D, width: u32, height: u32, wait: Duration) -> Result<Option<u64>> {
        let views = [Some(self.view(one)?), Some(self.view(other)?)];
        let target = self.target(width, height)?;
        unsafe {
            // Drawn with the device's lock held, as the Studio's canvas and the pointer's
            // painter draw, so nobody else's settings are mixed with these.
            self.lock.Enter();
            let c = &self.context;
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vertex, None);
            c.PSSetShader(&self.pixel, None);
            c.GSSetShader(None, None);
            c.PSSetShaderResources(0, Some(&views));
            c.RSSetState(&self.raster);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: width as f32, Height: height as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
            c.OMSetBlendState(None, None, u32::MAX);
            c.OMSetDepthStencilState(None, 0);
            c.OMSetRenderTargets(Some(&[Some(target)]), None);
            c.Begin(&self.query);
            c.Draw(3, 0);
            c.End(&self.query);
            // Nothing of ours stays set: the pictures go back to the capture's pool.
            c.OMSetRenderTargets(None, None);
            c.PSSetShaderResources(0, Some(&[None, None]));
            self.lock.Leave();
        }
        self.count(wait)
    }

    /// The count last asked for, waited for up to `wait`: None if it is not there yet.
    fn count(&mut self, wait: Duration) -> Result<Option<u64>> {
        unsafe {
            // The call as it is, not the wrapper: "not yet" is not a failure to Direct3D,
            // and the wrapper would call it done.
            let get = Interface::vtable(&self.context).GetData;
            let begun = Instant::now();
            loop {
                let mut count = 0u64;
                let answer = get(self.context.as_raw(), self.query.as_raw(), (&mut count as *mut u64).cast(), size_of::<u64>() as u32, 0);
                if answer.0 == 0 {
                    return Ok(Some(count));
                }
                answer.ok().context("the card would not count the pixels that differ")?;
                if begun.elapsed() >= wait {
                    return Ok(None);
                }
                // Nearly always there within the first few looks; after that the thread
                // sleeps rather than spins.
                if begun.elapsed() < Duration::from_micros(250) {
                    std::thread::yield_now();
                } else {
                    std::thread::sleep(Duration::from_micros(500));
                }
            }
        }
    }
}

/// Compares the pictures of one capture. Made on first use; one that cannot work on this
/// card says so once and calls every picture changed from then on.
#[derive(Default)]
pub(crate) struct Same {
    made: Option<Made>,
    broken: bool,
}

impl Same {
    /// Asks whether the top-left `width` by `height` of the two pictures (of one device,
    /// BGRA) show the same. Changed whenever that cannot be told; Later when the card has
    /// not said yet, to be asked again with [`Self::answer`] before anything else is.
    pub fn ask(&mut self, one: &ID3D11Texture2D, other: &ID3D11Texture2D, width: u32, height: u32) -> Told {
        if self.broken || width == 0 || height == 0 {
            return Told::Changed;
        }
        let told = (|| -> Result<Option<u64>> {
            if self.made.is_none() {
                self.made = Some(Made::new(one)?);
            }
            self.made.as_mut().expect("just made").differing(one, other, width, height, SOON)
        })();
        self.told(told)
    }

    /// What the card says now of the pictures last asked about.
    pub fn answer(&mut self) -> Told {
        match &mut self.made {
            Some(made) if !self.broken => {
                let told = made.count(Duration::ZERO);
                self.told(told)
            }
            _ => Told::Changed,
        }
    }

    fn told(&mut self, told: Result<Option<u64>>) -> Told {
        match told {
            Ok(Some(0)) => Told::Same,
            Ok(Some(_)) => Told::Changed,
            Ok(None) => Told::Later,
            Err(e) => {
                eprintln!("capture: pictures are not compared, so a still screen is sent as a moving one: {e:#}");
                self.broken = true;
                Told::Changed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{Gpu, GpuPriority};
    use windows::Win32::Graphics::Direct3D11::{D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    fn picture(gpu: &Gpu, size: (u32, u32), pixels: &[u8]) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let data = D3D11_SUBRESOURCE_DATA { pSysMem: pixels.as_ptr().cast(), SysMemPitch: size.0 * 4, SysMemSlicePitch: 0 };
        let mut texture = None;
        unsafe { gpu.device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)).unwrap() };
        texture.unwrap()
    }

    #[test]
    fn one_pixel_apart_is_not_the_same_and_a_copy_is() {
        let gpu = Gpu::new(GpuPriority::Off).unwrap();
        let size = (1366u32, 768u32);
        let mut pixels: Vec<u8> = (0..size.0 * size.1 * 4).map(|i| (i * 7 % 251) as u8).collect();
        let first = picture(&gpu, size, &pixels);
        let copy = picture(&gpu, size, &pixels);
        // The last pixel's blue, one step off.
        let last = pixels.len() - 4;
        pixels[last] ^= 1;
        let corner = picture(&gpu, size, &pixels);
        pixels[last] ^= 1;
        // Only the alpha of a pixel in the middle: not a color.
        let middle = ((size.1 / 2 * size.0 + size.0 / 2) * 4 + 3) as usize;
        pixels[middle] ^= 0xff;
        let alpha = picture(&gpu, size, &pixels);

        let mut same = Same::default();
        // A count that is late (the first waits for the pictures to reach the card) is
        // asked for again until it is there.
        let mut told = |one: &ID3D11Texture2D, other: &ID3D11Texture2D, height: u32| {
            let mut told = same.ask(one, other, size.0, height);
            let begun = Instant::now();
            while told == Told::Later && begun.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(1));
                told = same.answer();
            }
            told
        };
        assert_eq!(told(&first, &copy, size.1), Told::Same);
        assert_eq!(told(&first, &corner, size.1), Told::Changed);
        assert_eq!(told(&first, &alpha, size.1), Told::Same);
        // The part compared can leave the pixel that differs out.
        assert_eq!(told(&first, &corner, size.1 - 1), Told::Same);
        assert_eq!(told(&copy, &first, size.1), Told::Same);
        assert!(!same.broken);
        let made = same.made.as_mut().unwrap();
        assert_eq!(made.differing(&first, &corner, size.0, size.1, Duration::from_secs(5)).unwrap(), Some(1));
    }
}
