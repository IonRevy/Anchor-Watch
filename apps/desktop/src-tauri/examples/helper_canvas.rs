//! A plugin's helper on the Studio's canvas, without the rest of the app: a made-up
//! grainy picture goes through the Direct3D 11 compositor with the helper effect on it,
//! frame after frame, and what comes back is measured.
//!
//! ```text
//! cargo run -p anchor-watch --example helper_canvas -- <helper.exe> [part] [frames] [setting] [WxH]
//! ```

use std::collections::BTreeMap;
use std::sync::Arc;

use aw_canvas::d3d11::Compositor;
use aw_canvas::{Effect, Filter, HelperLink, HelperState, LayerSpec, PluginHelper, PluginPart, PluginValue};
use aw_plugin::helper::{Helper, Session, ToHelper};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::core::Interface;

struct Link(Arc<Helper>, String);

impl HelperLink for Link {
    fn open(&self, size: (u32, u32), pictures: [(u64, u64); 3], fence: u64, values: &[f32]) -> Option<u32> {
        let s = self.0.open(&self.1, size, pictures, fence, values).ok();
        println!("open {size:?} -> {s:?}");
        s
    }
    fn state(&self, session: u32) -> HelperState {
        match self.0.session(session) {
            Session::Opening => HelperState::Opening,
            Session::Open => HelperState::Open,
            Session::Failed(why) => HelperState::Failed(why),
        }
    }
    fn set(&self, session: u32, setting: u32, value: f32) {
        let _ = self.0.send(&ToHelper::Set { session, setting, value });
    }
    fn frame(&self, session: u32, n: u64, slot: u32) {
        let _ = self.0.send(&ToHelper::Frame { session, n, slot });
    }
    fn close(&self, session: u32) {
        self.0.close(session);
    }
    fn stopped(&self, session: u32, reason: &str) {
        println!("stopped {session}: {reason}");
    }
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let program = std::path::PathBuf::from(args.next().expect("the helper's path"));
    let part = args.next().unwrap_or_else(|| "maxine".into());
    let frames: u32 = args.next().map_or(30, |f| f.parse().unwrap());
    let setting: f32 = args.next().map_or(1.0, |s| s.parse().unwrap());
    let (w, h): (u32, u32) = args
        .next()
        .and_then(|s| s.split_once('x').map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap())))
        .unwrap_or((1280, 720));

    let (mut device, mut context) = (None, None);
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
        )?;
    }
    let device: ID3D11Device = device.unwrap();
    unsafe {
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    }
    let luid = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()? }.AdapterLuid;
    let adapter = format!("0x{:08x}{:08x}", luid.HighPart as u32, luid.LowPart);
    let helper = Arc::new(Helper::start(&program, program.parent().unwrap(), &adapter, &BTreeMap::new(), |l| println!("  helper: {l}"))?);
    println!("helper ready: {:?}", helper.parts);

    let mut c = Compositor::new(&device, context.as_ref().unwrap(), w, h, Filter::Fast)?;
    let link: Arc<dyn HelperLink> = Arc::new(Link(helper.clone(), part.clone()));
    let made = PluginPart::Helper(Arc::new(PluginHelper {
        version: "1".into(),
        link,
        settings: vec![PluginValue { key: "strength".into(), default: setting, min: 0.0, max: 1.0 }],
        premultiplied: false,
    }));
    c.set_plugin_loader(move |_| Some(made.clone()));

    // Mid grey with grain, and a bright square: easy to tell from black.
    let mut seed = 0x2545_f491u32;
    let picture: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let (x, y) = (i % w, i / w);
            let base: i32 = if (w / 3..2 * w / 3).contains(&x) && (h / 3..2 * h / 3).contains(&y) { 220 } else { 120 };
            let v = (base + (seed % 25) as i32 - 12).clamp(0, 255) as u8;
            [v, v, v, 255]
        })
        .collect();
    c.upload(1, w, h, &picture)?;
    let mean = |p: &aw_canvas::Picture| {
        let n = p.pixels.len() / 4;
        let sum: u64 = p.pixels.chunks(4).map(|px| px[0] as u64 + px[1] as u64 + px[2] as u64).sum();
        sum as f64 / (3 * n) as f64
    };
    let effects = [Effect::Plugin { part: format!("test/{part}"), settings: BTreeMap::new() }];
    let layers = [LayerSpec { key: 1, effects: &effects, place: None }];
    let plain = c.snapshot(1, &[])?.unwrap();
    println!("without the effect: mean {:.1}", mean(&plain));
    for frame in 1..=frames {
        c.render(&layers)?;
        std::thread::sleep(std::time::Duration::from_millis(16));
        if frame % 5 == 0 || frame <= 3 {
            let seen = c.snapshot(1, &effects)?.unwrap();
            let middle = ((seen.height / 2 * seen.width + seen.width / 2) * 4) as usize;
            println!("frame {frame}: mean {:.1}, middle {:?}", mean(&seen), &seen.pixels[middle..middle + 4]);
        }
    }
    drop(c);
    println!("sessions left: {}", helper.sessions());
    Ok(())
}
