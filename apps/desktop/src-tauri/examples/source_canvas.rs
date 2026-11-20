//! Runs a plugin's helper as a *source* on the real compositor, with no app: a
//! see-through picture the helper draws into, over a plain background, as a layer of a
//! scene is. It tells the helper texts, totals and made-up events as the app would,
//! draws some frames, and says how much of a magenta background shows through (and
//! saves the canvas as a JPEG).
//!
//! ```text
//! cargo run -p anchor-watch --example source_canvas -- <helper.exe> <part> [frames] [WxH] [out.jpg] [v0,v1,...]
//! ```
//!
//! The steps a new helper is tried in: `frames` 0 only says hello and opens a session;
//! 1 draws one frame; then many.

use std::collections::BTreeMap;
use std::sync::Arc;

use aw_canvas::d3d11::Compositor;
use aw_canvas::{Effect, Filter, HelperLink, HelperState, LayerSpec, PluginHelper, PluginPart, PluginValue};
use aw_plugin::helper::{Helper, Session, ToHelper};
use serde_json::json;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11Multithread};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::core::Interface;

struct Link(Arc<Helper>, String);

impl HelperLink for Link {
    fn open(&self, size: (u32, u32), pictures: [(u64, u64); 3], fence: u64, values: &[f32]) -> Option<u32> {
        let s = self.0.open(&self.1, size, pictures, fence, values).ok();
        println!("open {size:?} with {values:?} -> session {s:?}");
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
        println!("STOPPED session {session}: {reason}");
    }
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let program = std::path::PathBuf::from(args.next().expect("the helper's path"));
    let part = args.next().expect("the part");
    let frames: u32 = args.next().map_or(30, |f| f.parse().unwrap());
    let (w, h): (u32, u32) = args.next().and_then(|s| s.split_once('x').map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap()))).unwrap_or((800, 140));
    let out = args.next().filter(|o| !o.is_empty());
    let values: Vec<f32> = args.next().map(|v| v.split(',').filter(|x| !x.is_empty()).map(|x| x.parse().unwrap()).collect()).unwrap_or_default();

    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
    }
    let device: ID3D11Device = device.unwrap();
    unsafe {
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    }
    let luid = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()? }.AdapterLuid;
    let adapter = format!("0x{:08x}{:08x}", luid.HighPart as u32, luid.LowPart);
    let helper = Arc::new(Helper::start(&program, program.parent().unwrap(), &adapter, &BTreeMap::new(), |l| println!("  helper says: {l}"))?);
    println!("helper ready; it can run {:?}", helper.parts);
    // What the app tells a helper at the start.
    helper.send(&ToHelper::Texts { part: part.clone(), texts: BTreeMap::from([("title".to_string(), "Road to 50 subs".to_string())]) })?;
    helper.send(&ToHelper::Totals {
        totals: json!({"subscribers": {"twitch": 30, "kick": 4}, "new_subscribers": 6, "follows": 2, "money": {"BITS": 2_750_000_000i64, "EUR": 12_500_000}}),
    })?;

    let mut c = Compositor::new(&device, context.as_ref().unwrap(), w, h, Filter::Fast)?;
    let link: Arc<dyn HelperLink> = Arc::new(Link(helper.clone(), part.clone()));
    let settings: Vec<PluginValue> = values.iter().enumerate().map(|(i, v)| PluginValue { key: format!("v{i}"), default: *v, min: f32::MIN, max: f32::MAX }).collect();
    let made = PluginPart::Helper(Arc::new(PluginHelper { version: "1".into(), link, settings, premultiplied: true }));
    c.set_plugin_loader(move |_| Some(made.clone()));

    // The source's own picture: see-through, the size of the canvas here.
    c.upload_see_through(1, w, h, &vec![0u8; (w * h * 4) as usize])?;
    // Under it, a plain magenta nothing else here draws: what shows through is seen.
    c.upload(2, 8, 8, &[255, 0, 255, 255].repeat(64))?;
    let effects = [Effect::Plugin { part: format!("test/{part}"), settings: BTreeMap::new() }];
    let layers = [LayerSpec { key: 2, effects: &[], place: None }, LayerSpec { key: 1, effects: &effects, place: None }];
    if frames == 0 {
        c.render(&layers)?;
        std::thread::sleep(std::time::Duration::from_millis(300));
        println!("opened only; sessions: {}", helper.sessions());
        return Ok(());
    }
    let chat = |i: u32| {
        let at = i as usize % 3;
        let name = ["Ada", "NightOwl_42", "cozy_gamer"][at];
        let color = ["#ff7f50", "#1e90ff", ""][at];
        let text = ["hello Kappa", "this is a much longer message so that a line has to wrap onto two or three lines in the panel", "GG that was clean"][at];
        json!({"service": if i % 2 == 0 { "twitch" } else { "kick" }, "own": false, "time": 0, "event": {"kind": "chat", "id": format!("m{i}"),
            "author": {"id": "7", "name": name, "color": color, "roles": {}, "badges": []},
            "fragments": [{"kind": "text", "text": "hello "}, {"kind": "emote", "name": "Kappa", "image": {"url": "https://static-cdn.jtvnw.net/emoticons/v2/25/static/dark/2.0", "animated": false}}],
            "text": text}})
    };
    let mut seen = None;
    for frame in 1..=frames {
        // Events as a stream would bring them: chat all along, then a subscription.
        if frame % 6 == 2 {
            helper.send(&ToHelper::Event { event: chat(frame / 6) })?;
        }
        if frame == 4 {
            // An emote's picture, if a test put one beside the helper.
            // By its whole path: the helper runs in a folder of its own.
            let emote = std::env::current_dir()?.join(&program).with_file_name("test-emote.png");
            if emote.is_file() {
                helper.send(&ToHelper::Resource { url: "https://static-cdn.jtvnw.net/emoticons/v2/25/static/dark/2.0".into(), path: emote.to_string_lossy().into_owned() })?;
            }
        }
        if frame == 8 {
            helper.send(&ToHelper::Event { event: json!({"service": "twitch", "event": {"kind": "sub", "author": {"name": "Di"}, "months": 1}}) })?;
            helper.send(&ToHelper::Event { event: json!({"service": "kick", "event": {"kind": "follow", "author": {"name": "Hal"}}}) })?;
        }
        c.render(&layers)?;
        std::thread::sleep(std::time::Duration::from_millis(16));
        if frame <= 3 || frame % 10 == 0 || frame == frames {
            let picture = c.render_small(&layers)?;
            let through = picture.pixels.chunks(4).filter(|p| p[0] > 250 && p[1] < 5 && p[2] > 250).count();
            let black = picture.pixels.chunks(4).filter(|p| p[0] < 3 && p[1] < 3 && p[2] < 3).count();
            let all = (picture.pixels.len() / 4) as f64;
            println!(
                "frame {frame}: {}x{}, {:.1}% shows the background through, {:.1}% black, animating {}",
                picture.width,
                picture.height,
                100.0 * through as f64 / all,
                100.0 * black as f64 / all,
                helper.animating()
            );
            seen = Some(picture);
        }
    }
    if let (Some(path), Some(p)) = (out, seen) {
        let jpeg = aw_capture::snapshot::jpeg_of_picture(&aw_capture::snapshot::Picture { width: p.width, height: p.height, pixels: p.pixels })?;
        std::fs::write(&path, jpeg)?;
        println!("saved {path}");
    }
    drop(c);
    println!("sessions left: {}", helper.sessions());
    Ok(())
}
