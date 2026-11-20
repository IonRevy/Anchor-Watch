//! Sign-in with a device code (RFC 8628), as Twitch offers it to apps that cannot keep
//! a secret: the app asks for a code, shows it, and asks again every few seconds until
//! the person has approved it on the service's own page.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::Tokens;
use crate::http::Http;

/// The code to show, and what to ask with.
#[derive(Debug, Clone)]
pub struct Code {
    /// What the person types, such as `ABCD-EFGH`.
    pub user_code: String,
    /// The page to open; the service's link already carries the code.
    pub page: String,
    device_code: String,
    /// How long the code is good for.
    pub lasts: Duration,
    /// How long to wait between asks.
    every: Duration,
}

/// Asks the service for a code. `device_url` is its device endpoint.
pub fn begin(http: &Http, device_url: &str, client_id: &str, scopes: &str) -> Result<Code> {
    let reply = http.post_form(device_url, &[("client_id", client_id), ("scopes", scopes)])?;
    if !reply.ok() {
        bail!("the service did not start the sign-in: {}", reply.reason());
    }
    let v = reply.json()?;
    let text = |key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .with_context(|| format!("the service's answer has no {key}"))
    };
    let page = text("verification_uri")?;
    if !page.starts_with("https://") {
        bail!("the service sent a sign-in page that is not https");
    }
    Ok(Code {
        user_code: text("user_code")?,
        page,
        device_code: text("device_code")?,
        lasts: Duration::from_secs(v.get("expires_in").and_then(Value::as_u64).unwrap_or(1800))
            .min(Duration::from_secs(3600)),
        every: Duration::from_secs(v.get("interval").and_then(Value::as_u64).unwrap_or(5))
            .clamp(Duration::from_secs(1), Duration::from_secs(60)),
    })
}

/// Asks until the person approved the code, it ran out, or `stop` was set. The wait
/// between asks is cut short when `stop` is set.
pub fn wait(
    http: &Http,
    token_url: &str,
    client_id: &str,
    scopes: &str,
    code: &Code,
    stop: &AtomicBool,
) -> Result<Tokens> {
    let started = Instant::now();
    let mut every = code.every;
    loop {
        let wake = Instant::now() + every;
        while Instant::now() < wake {
            if stop.load(Ordering::Relaxed) {
                bail!("the sign-in was cancelled");
            }
            thread::sleep(Duration::from_millis(100).min(every));
        }
        if started.elapsed() > code.lasts {
            bail!("the code ran out before it was approved");
        }
        let reply = http.post_form(
            token_url,
            &[
                ("client_id", client_id),
                ("scopes", scopes),
                ("device_code", &code.device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        );
        // A request that failed on the way is tried again: the code is still good.
        let Ok(reply) = reply else { continue };
        if reply.ok() {
            return Tokens::read(&reply.json()?);
        }
        // The word is in `message` on Twitch and in `error` where the RFC is followed
        // to the letter: look at the whole answer.
        let why = String::from_utf8_lossy(&reply.body).into_owned();
        if why.contains("authorization_pending") {
            continue;
        }
        if why.contains("slow_down") {
            every += Duration::from_secs(5);
            continue;
        }
        if why.contains("access_denied") {
            bail!("the sign-in was declined");
        }
        if why.contains("expired") || why.contains("invalid device code") {
            bail!("the code ran out before it was approved");
        }
        bail!("the service refused the sign-in: {}", reply.reason());
    }
}
