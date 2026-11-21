//! The streaming services' accounts (`aw-services`) for the page: signing in and out,
//! chat and events as they come, sending chat, and emote pictures.
//!
//! Sign-ins are kept in Windows Credential Manager. Nothing connects at launch: the
//! page starts the readers when the Studio opens, and going live starts them too.
//!
//! To the page: `stream-event` (an `aw_services::event::StreamEvent`), `stream-status`
//! (a service's `Status`) and `service-signin` (how a sign-in ended).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aw_services::Service;
use aw_services::account::Secrets;
use aw_services::clients::{Clients, Hosts};
use aw_services::http::Http;
use aw_services::hub::{Hub, Status};
use aw_services::images;
use aw_services::totals::Totals;
use aw_services::event::{Event, Fragment, StreamEvent};
use aw_services::hub::State as Reading;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::settings::Settings;

/// The stream's running totals (`aw_services::totals`), kept between runs.
const TOTALS: &str = "studio.totals";

/// Kick's chat room number, when the person typed it in (`services.kickRoom`).
const KICK_ROOM: &str = "services.kickRoom";

/// Sign-ins in Credential Manager, one entry a service.
struct Vault {
    /// `AnchorWatch/service` in the app; a test copy (a debug build with a data folder
    /// of its own) gets another, so it never touches the person's real sign-ins.
    prefix: &'static str,
}

impl Secrets for Vault {
    fn read(&self, name: &str) -> Option<String> {
        crate::secrets::read(&format!("{}/{name}", self.prefix))
    }
    fn write(&self, name: &str, value: &str) -> anyhow::Result<()> {
        crate::secrets::write(&format!("{}/{name}", self.prefix), value).map_err(anyhow::Error::msg)
    }
    fn delete(&self, name: &str) {
        crate::secrets::delete(&format!("{}/{name}", self.prefix));
    }
}

const REAL: &str = "AnchorWatch/service";
const TEST: &str = "AnchorWatch/service-test";

/// Forgets every sign-in (a reset of everything).
pub fn forget_all() {
    for service in Service::ALL {
        crate::secrets::delete(&format!("{REAL}/{}", service.id()));
    }
}

pub struct Services {
    pub hub: Arc<Hub>,
    /// The sign-ins under way, each with its switch to call it off.
    signing: Mutex<BTreeMap<Service, Arc<AtomicBool>>>,
    cache: PathBuf,
    totals: Arc<Mutex<Totals>>,
    /// How many were watching on each service when it was last asked, and when that was.
    viewers: Mutex<BTreeMap<Service, (Instant, Option<u64>)>>,
}

/// A JSON file named by a development switch, read into `T`; `T`'s defaults without it.
fn dev_file<T: serde::de::DeserializeOwned + Default>(name: &str) -> T {
    crate::dev_var_str(name)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| match serde_json::from_str(&text) {
            Ok(value) => Some(value),
            Err(e) => {
                eprintln!("{name}: {e}");
                None
            }
        })
        .unwrap_or_default()
}

impl Services {
    /// Sets the accounts up from what Credential Manager has. Connects to nothing.
    ///
    /// Debug builds honour `AW_SERVICE_HOSTS` and `AW_SERVICE_CLIENTS` (JSON files with
    /// any of `Hosts`' or `Clients`' fields) and `AW_FAKE_EVENTS` (see
    /// `aw_services::fake`).
    pub fn start(app: &AppHandle, settings: &Settings) -> Self {
        let hosts: Hosts = dev_file("AW_SERVICE_HOSTS");
        let clients: Clients = dev_file("AW_SERVICE_CLIENTS");
        let test = crate::dev_var("AW_DATA_DIR").is_some();
        let hub = Hub::new(
            hosts,
            clients,
            Arc::new(Vault {
                prefix: if test { TEST } else { REAL },
            }),
        );
        hub.set_kick_room(settings.get::<u64>(KICK_ROOM));
        let totals = Arc::new(Mutex::new(settings.get::<Totals>(TOTALS).unwrap_or_default()));
        crate::plugins::feed_totals(serde_json::to_value(&*totals.lock().unwrap()).unwrap_or_default());
        let cache = crate::dev_var("AW_DATA_DIR")
            .map(PathBuf::from)
            .or_else(|| crate::folders::local().ok())
            .unwrap_or_else(std::env::temp_dir)
            .join("cache")
            .join("stream-images");
        let handle = app.clone();
        let (weak, counted) = (Arc::downgrade(&hub), totals.clone());
        // Each service's reader that has just connected: how it was last seen.
        let last: Mutex<BTreeMap<Service, Reading>> = Mutex::new(BTreeMap::new());
        hub.watch(move |status| {
            let _ = handle.emit("stream-status", status);
            // A service that has just connected is asked how many subscribers the
            // channel has, for the totals. Not on this thread: it is a request.
            let before = last.lock().unwrap().insert(status.service, status.state);
            if status.state == Reading::Connected && before != Some(Reading::Connected) {
                let (weak, counted, handle, service) = (weak.clone(), counted.clone(), handle.clone(), status.service);
                std::thread::spawn(move || {
                    let Some(hub) = weak.upgrade() else { return };
                    if let Ok(Some(count)) = hub.subscribers(service) {
                        let changed = counted.lock().unwrap().set_subscribers(service, count);
                        if changed {
                            told(&handle, &counted);
                        }
                    }
                });
            }
        });
        // One reader hands every event to the page, for as long as the app runs.
        let (handle, events) = (app.clone(), hub.subscribe());
        let (counted_too, cache_too) = (totals.clone(), cache.clone());
        std::thread::Builder::new()
            .name("stream-events".into())
            .spawn(move || {
                let (counted, cache) = (counted_too, cache_too);
                for event in events {
                    let _ = handle.emit("stream-event", &event);
                    if event.own {
                        continue;
                    }
                    if counted.lock().unwrap().take(&event) {
                        told(&handle, &counted);
                    }
                    // Plugins' helpers that are told the stream's events (`stream_events`).
                    if crate::plugins::helpers_listening() {
                        if let Ok(value) = serde_json::to_value(&event) {
                            crate::plugins::feed_event(value);
                        }
                        fetch_pictures(&event, &cache);
                    }
                }
            })
            .expect("a thread for stream events");
        if let Some(path) = crate::dev_var("AW_FAKE_EVENTS") {
            let bus = hub.bus.clone();
            std::thread::spawn(move || {
                // Long enough for the page to be listening.
                std::thread::sleep(std::time::Duration::from_secs(6));
                match aw_services::fake::replay(&PathBuf::from(path), &bus, &AtomicBool::new(false)) {
                    Ok(n) => println!("AW_FAKE_EVENTS: played {n} events"),
                    Err(e) => eprintln!("AW_FAKE_EVENTS: {e:#}"),
                }
            });
        }
        Self {
            hub,
            signing: Mutex::new(BTreeMap::new()),
            cache,
            totals,
            viewers: Mutex::new(BTreeMap::new()),
        }
    }

    fn cancel(&self, service: Service) {
        if let Some(stop) = self.signing.lock().unwrap().remove(&service) {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

/// The totals changed: they are kept, and the page and plugins' helpers are told.
fn told(app: &AppHandle, totals: &Mutex<Totals>) {
    let now = totals.lock().unwrap().clone();
    if let Some(settings) = app.try_state::<Settings>() {
        settings.set(TOTALS, &now);
    }
    let _ = app.emit("stream-totals", &now);
    crate::plugins::feed_totals(serde_json::to_value(&now).unwrap_or_default());
}

/// Fetches the emote pictures a chat message names, off this thread, and tells the
/// helpers where each is once it is on this PC. A picture already kept costs nothing.
fn fetch_pictures(event: &StreamEvent, cache: &std::path::Path) {
    let Event::Chat { fragments, .. } = &event.event else {
        return;
    };
    let urls: Vec<String> = fragments
        .iter()
        .filter_map(|f| match f {
            Fragment::Emote { image, .. } if images::allowed(&image.url) => Some(image.url.clone()),
            _ => None,
        })
        .take(8)
        .collect();
    if urls.is_empty() {
        return;
    }
    let cache = cache.to_path_buf();
    std::thread::spawn(move || {
        let Ok(http) = Http::new() else { return };
        for url in urls {
            if images::get(&http, &cache, &url).is_ok() {
                crate::plugins::feed_resource(&url, &images::file(&cache, &url));
            }
        }
    });
}

/// How often a service is asked how many are watching, at most. YouTube less often:
/// every time costs some of the day's allowance its chat needs too.
fn viewers_every(service: Service) -> Duration {
    Duration::from_secs(if service == Service::Youtube { 60 } else { 20 })
}

/// How many are watching the stream on `service` now. None while not signed in, not live
/// there, or not told. The service is asked only when the last answer is old
/// (`viewers_every`), and only when the page asks: nothing runs while no one looks.
#[tauri::command]
pub async fn stream_viewers(services: State<'_, Services>, service: Service) -> Result<Option<u64>, String> {
    if let Some((at, count)) = services.viewers.lock().unwrap().get(&service)
        && at.elapsed() < viewers_every(service)
    {
        return Ok(*count);
    }
    let hub = services.hub.clone();
    let asked = tauri::async_runtime::spawn_blocking(move || hub.viewers(service))
        .await
        .map_err(|e| e.to_string())?;
    // A request that failed is not made again at once either; what was known stays shown.
    let mut kept = services.viewers.lock().unwrap();
    let count = match asked {
        Ok(count) => count,
        Err(e) => {
            eprintln!("viewers of {}: {e:#}", service.id());
            kept.get(&service).and_then(|(_, count)| *count)
        }
    };
    kept.insert(service, (Instant::now(), count));
    Ok(count)
}

/// The stream's running totals: subscribers, and what came since the last reset.
#[tauri::command]
pub fn stream_totals(services: State<'_, Services>) -> Totals {
    services.totals.lock().unwrap().clone()
}

/// Starts the counts since the last reset over (new subscribers, follows, money).
#[tauri::command]
pub fn reset_stream_totals(app: AppHandle, services: State<'_, Services>) -> Totals {
    services.totals.lock().unwrap().reset();
    told(&app, &services.totals);
    services.totals.lock().unwrap().clone()
}

/// Opens a sign-in page in the default browser. Only https pages are opened, and the
/// address is handed to Windows whole (a sign-in address is long and full of `&`).
fn open_page(url: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};
    if !url.starts_with("https://") || url.bytes().any(|b| b <= b' ' || b == b'"') {
        return Err("That is not a page the app opens.".into());
    }
    let result = unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL)
    };
    // ShellExecute's old way of saying it worked: a value above 32.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err("Could not open the browser.".into())
    }
}

#[tauri::command]
pub fn services_status(services: State<'_, Services>) -> Vec<Status> {
    services.hub.statuses()
}

/// What the page shows while a sign-in is under way.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignIn {
    /// The code to type on the service's page (Twitch); None when the browser does it
    /// all.
    code: Option<String>,
    /// The page that was opened, for a button that opens it again.
    page: String,
}

#[derive(Serialize, Clone)]
struct SignedIn {
    service: Service,
    /// None when it worked.
    error: Option<String>,
}

fn say(text: impl std::fmt::Display) -> String {
    let text = format!("{text:#}");
    let mut chars = text.chars();
    let mut out: String = match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => return text,
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

/// Starts signing in to `service`: opens its page in the browser and waits, in the
/// background, for the person to approve. `service-signin` says how it ended.
#[tauri::command]
pub async fn service_sign_in(
    app: AppHandle,
    services: State<'_, Services>,
    service: Service,
) -> Result<SignIn, String> {
    services.cancel(service);
    let hub = services.hub.clone();
    let stop = Arc::new(AtomicBool::new(false));
    services.signing.lock().unwrap().insert(service, stop.clone());
    // Asking for a code and binding a port both take a moment and can fail: off the
    // page's thread, and reported as this command's own error.
    let (hub2, stop2) = (hub.clone(), stop.clone());
    let started = tauri::async_runtime::spawn_blocking(move || -> Result<SignIn, String> {
        let done = move |result: anyhow::Result<aw_services::account::Who>| {
            let error = result.err().map(say);
            if error.is_none() {
                hub2.start_one(service);
            }
            // A sign-in that was called off says nothing: the page already knows.
            if !stop2.load(Ordering::Relaxed) || error.is_none() {
                let _ = app.emit("service-signin", SignedIn { service, error });
            }
        };
        match service {
            Service::Twitch => {
                let code = hub.twitch_code().map_err(say)?;
                let start = SignIn {
                    code: Some(code.user_code.clone()),
                    page: code.page.clone(),
                };
                std::thread::spawn(move || done(hub.twitch_finish(&code, &stop)));
                Ok(start)
            }
            Service::Youtube | Service::Kick => {
                let flow = hub.browser_flow(service).map_err(say)?;
                let waiting = aw_services::oauth::loopback::begin(&flow).map_err(say)?;
                let start = SignIn {
                    code: None,
                    page: waiting.page.clone(),
                };
                std::thread::spawn(move || done(hub.browser_finish(service, &flow, waiting, &stop)));
                Ok(start)
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    let start = match started {
        Ok(start) => start,
        Err(e) => {
            services.cancel(service);
            return Err(e);
        }
    };
    open_page(&start.page)?;
    Ok(start)
}

/// Opens a sign-in's page again (the person closed the tab).
#[tauri::command]
pub fn service_open_page(services: State<'_, Services>, service: Service, page: String) -> Result<(), String> {
    // Only while that sign-in is under way, and only to the service's own sign-in host.
    if !services.signing.lock().unwrap().contains_key(&service) {
        return Err("That sign-in is over.".into());
    }
    let hosts = &services.hub.hosts;
    let allowed = match service {
        Service::Twitch => page.starts_with("https://www.twitch.tv/") || page.starts_with("https://twitch.tv/"),
        Service::Youtube => page.starts_with(&format!("{}/", hosts.google_auth)),
        Service::Kick => page.starts_with(&format!("{}/", hosts.kick_id)),
    };
    if !allowed {
        return Err("That is not a page the app opens.".into());
    }
    open_page(&page)
}

#[tauri::command]
pub fn service_cancel_sign_in(services: State<'_, Services>, service: Service) {
    services.cancel(service);
}

#[tauri::command]
pub async fn service_sign_out(services: State<'_, Services>, service: Service) -> Result<(), String> {
    services.cancel(service);
    let hub = services.hub.clone();
    tauri::async_runtime::spawn_blocking(move || hub.sign_out(service))
        .await
        .map_err(|e| e.to_string())
}

/// Starts reading chat and events on every signed-in service (the Studio opened).
#[tauri::command]
pub fn services_start(services: State<'_, Services>) {
    services.hub.start();
}

/// Stops reading (the Studio closed), unless a stream is being sent.
#[tauri::command]
pub async fn services_stop(
    services: State<'_, Services>,
    host: State<'_, crate::host::HostState>,
) -> Result<(), String> {
    if crate::host::sending(&host) {
        return Ok(());
    }
    let hub = services.hub.clone();
    tauri::async_runtime::spawn_blocking(move || hub.stop_all())
        .await
        .map_err(|e| e.to_string())
}

/// Sends a chat message as the signed-in account.
#[tauri::command]
pub async fn send_stream_chat(
    services: State<'_, Services>,
    service: Service,
    text: String,
) -> Result<(), String> {
    let hub = services.hub.clone();
    tauri::async_runtime::spawn_blocking(move || hub.send_chat(service, &text).map_err(say))
        .await
        .map_err(|e| e.to_string())?
}

/// Kick's chat room number, for when Kick will not give it; None to look it up again.
#[tauri::command]
pub fn set_kick_room(services: State<'_, Services>, settings: State<'_, Settings>, room: Option<u64>) {
    settings.set(KICK_ROOM, &room);
    services.hub.set_kick_room(room);
    // A reader waiting for the number starts over with it.
    if services.hub.reading() {
        services.hub.start_one(Service::Kick);
    }
}

#[tauri::command]
pub fn kick_room(settings: State<'_, Settings>) -> Option<u64> {
    settings.get::<u64>(KICK_ROOM)
}

/// An emote or badge picture as a `data:` address the page can show. The page may not
/// load pictures from the internet itself.
#[tauri::command]
pub async fn stream_image(services: State<'_, Services>, url: String) -> Result<String, String> {
    let cache = services.cache.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (bytes, kind) = Http::new()
            .and_then(|http| images::get(&http, &cache, &url))
            .map_err(say)?;
        Ok(format!("data:{kind};base64,{}", aw_turn::crypto::base64(&bytes)))
    })
    .await
    .map_err(|e| e.to_string())?
}
