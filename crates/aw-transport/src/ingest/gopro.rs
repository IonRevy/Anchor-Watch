//! GoPros as sources, through Open GoPro's HTTP API (port 8080, on USB or the camera's own
//! Wi-Fi): reached at the address the user gives, named by their camera info ("HERO13
//! Black"), and put in webcam mode, which sends MPEG-TS over UDP to the computer that
//! asked (port 8554 unless told another).
//!
//! What is used, as Open GoPro 2.0 documents it: `GET /gopro/camera/info` (the legacy
//! `/gp/gpControl/info` on older cameras), `/gopro/camera/control/wired_usb?p=1` (USB
//! control on, needed on USB), `/gopro/webcam/start?port=N`, `/gopro/webcam/stop`,
//! `/gopro/webcam/exit` and `/gopro/camera/keep_alive`.

use std::net::{IpAddr, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use super::http::{CameraUrl, get};
use super::{Feed, UdpTsListener};

/// Open GoPro's HTTP port.
pub const PORT: u16 = 8080;
const CALL_LIMIT: Duration = Duration::from_secs(3);
const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(3);
/// The webcam started, but no picture came for this long: start it again.
const FIRST_PICTURE: Duration = Duration::from_secs(10);
const RETRY: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
];

/// One GoPro's control.
#[derive(Debug, Clone)]
pub struct GoPro {
    base: CameraUrl,
}

impl GoPro {
    /// `172.25.190.51:8080`, `http://10.5.5.9:8080` or just the address (port 8080).
    pub fn new(address: &str) -> Result<Self> {
        let address = address.trim().trim_end_matches('/');
        let url = if address.contains("://") {
            address.to_string()
        } else {
            format!("http://{address}")
        };
        let mut base = CameraUrl::parse(&url)?;
        if !url.trim_start_matches("http://").contains(':') && !base.host.contains(':') {
            base.port = PORT;
        }
        base.path = String::new();
        Ok(Self { base })
    }

    /// `ip:port`, as found.
    pub fn address(&self) -> String {
        if self.base.host.contains(':') {
            format!("[{}]:{}", self.base.host, self.base.port)
        } else {
            format!("{}:{}", self.base.host, self.base.port)
        }
    }

    /// The camera's IP address, which its pictures come from.
    pub fn ip(&self) -> Option<IpAddr> {
        (self.base.host.as_str(), self.base.port)
            .to_socket_addrs()
            .ok()?
            .map(|a| a.ip())
            .next()
    }

    fn call(&self, path: &str) -> Result<(u16, Vec<u8>)> {
        let mut url = self.base.clone();
        url.path = path.to_string();
        get(&url, CALL_LIMIT)
            .map_err(|e| anyhow!("the GoPro at {} did not answer: {e:#}", self.address()))
    }

    /// A call that must succeed, with the JSON it gives (if any).
    fn command(&self, path: &str) -> Result<serde_json::Value> {
        let (status, body) = self.call(path)?;
        if !(200..300).contains(&status) {
            bail!("the GoPro refused {path} ({status})");
        }
        Ok(serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null))
    }

    /// The model, e.g. "HERO13 Black".
    pub fn model_name(&self) -> Result<String> {
        let mut last = None;
        for path in ["/gopro/camera/info", "/gp/gpControl/info"] {
            match self.command(path) {
                Ok(json) => {
                    let name = json
                        .get("model_name")
                        .or_else(|| json.get("info").and_then(|i| i.get("model_name")))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let Some(name) = name {
                        return Ok(clean_name(name));
                    }
                    last = Some(anyhow!("the GoPro did not say its model"));
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| anyhow!("the GoPro did not say its model")))
    }

    /// Lets the computer control the camera over USB (needed there; harmless on Wi-Fi).
    pub fn enable_wired_control(&self) -> Result<()> {
        self.command("/gopro/camera/control/wired_usb?p=1")
            .map(|_| ())
    }

    /// Starts webcam mode, sending to UDP `port` on this computer.
    pub fn start_webcam(&self, port: u16) -> Result<()> {
        let json = match self.command(&format!("/gopro/webcam/start?port={port}")) {
            // An older camera that takes no port sends to 8554.
            Err(_) if port == super::GOPRO_UDP_PORT => self.command("/gopro/webcam/start")?,
            other => other?,
        };
        match json.get("error").and_then(|e| e.as_i64()).unwrap_or(0) {
            0 => Ok(()),
            6 => {
                // INVALID_PARAM: the port, on older firmware.
                let json = self.command("/gopro/webcam/start")?;
                match json.get("error").and_then(|e| e.as_i64()).unwrap_or(0) {
                    0 => Ok(()),
                    e => Err(webcam_error(e)),
                }
            }
            e => Err(webcam_error(e)),
        }
    }

    pub fn stop_webcam(&self) -> Result<()> {
        self.command("/gopro/webcam/stop").map(|_| ())
    }

    pub fn exit_webcam(&self) -> Result<()> {
        self.command("/gopro/webcam/exit").map(|_| ())
    }

    pub fn keep_alive(&self) -> Result<()> {
        self.command("/gopro/camera/keep_alive").map(|_| ())
    }
}

fn webcam_error(code: i64) -> anyhow::Error {
    match code {
        1 | 2 => anyhow!("the GoPro could not set up its webcam mode"),
        3 => anyhow!("the GoPro could not start its stream"),
        4 => anyhow!("the GoPro is recording: stop it and it starts as a webcam"),
        5 => anyhow!("the GoPro did not finish starting in time"),
        7 => anyhow!("the GoPro cannot be a webcam right now (is it busy, or in another mode?)"),
        8 => anyhow!("the GoPro was leaving webcam mode; it is tried again"),
        c => anyhow!("the GoPro could not start as a webcam (error {c})"),
    }
}

/// A GoPro sending its webcam picture to a UDP listener, until dropped.
pub struct GoProSource {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// A name as the camera (or its announcement) gave it, fit to show: no control
/// characters, and at most 40 characters.
fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect::<String>()
        .trim()
        .to_string()
}

impl GoProSource {
    /// Starts (and keeps restarting) `address`'s webcam mode, its pictures arriving at
    /// `udp` into `feed`.
    pub fn start(address: &str, udp: Arc<UdpTsListener>, feed: Arc<Feed>) -> Result<Self> {
        let camera = GoPro::new(address)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            thread::Builder::new().name("gopro".into()).spawn(move || {
                let route = udp.add(camera.ip(), feed.clone());
                supervise(&camera, udp.port(), &feed, &stop);
                udp.remove(route);
            })?
        };
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for GoProSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn supervise(camera: &GoPro, port: u16, feed: &Feed, stop: &AtomicBool) {
    let mut attempt = 0usize;
    let mut started: Option<Instant> = None;
    let mut last_alive = Instant::now();
    let mut wait_until = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(100));
        if Instant::now() < wait_until {
            continue;
        }
        match started {
            None => {
                let _ = camera.enable_wired_control();
                match camera.start_webcam(port) {
                    Ok(()) => {
                        started = Some(Instant::now());
                        last_alive = Instant::now();
                    }
                    Err(e) => {
                        feed.fail(format!("{e:#}"));
                        wait_until = Instant::now() + RETRY[attempt.min(RETRY.len() - 1)];
                        attempt += 1;
                    }
                }
            }
            Some(at) => {
                if last_alive.elapsed() >= KEEP_ALIVE_EVERY {
                    let _ = camera.keep_alive();
                    last_alive = Instant::now();
                }
                if feed.receiving() {
                    attempt = 0;
                    // Restart the clock: pictures that stop later get the same grace.
                    started = Some(Instant::now());
                } else if at.elapsed() > FIRST_PICTURE {
                    feed.fail(format!(
                        "the GoPro started as a webcam, but no picture arrived on UDP port {port}: Windows Firewall may be blocking it"
                    ));
                    let _ = camera.stop_webcam();
                    started = None;
                    wait_until = Instant::now() + RETRY[attempt.min(RETRY.len() - 1)];
                    attempt += 1;
                }
            }
        }
    }
    if started.is_some() {
        let _ = camera.stop_webcam();
        let _ = camera.exit_webcam();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_names_are_shown_without_control_characters() {
        assert_eq!(clean_name("HERO13 Black"), "HERO13 Black");
        assert_eq!(clean_name(" HERO12\r\nBlack\x07 "), "HERO12Black");
        assert_eq!(clean_name(&"x".repeat(50)).len(), 40);
    }
}
