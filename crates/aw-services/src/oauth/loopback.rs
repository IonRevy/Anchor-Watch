//! Sign-in in the browser with the answer sent back to this PC (RFC 8252): the app
//! listens on a loopback port, opens the service's sign-in page with that address as
//! where to return, and takes the one-time code from the request the browser then makes.
//! The listener answers nothing but that one address, takes nothing from another
//! machine, and is gone as soon as the code is in.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

use super::{Tokens, pkce};
use crate::http::{self, Http};

/// How long a sign-in in the browser may take.
pub const PATIENCE: Duration = Duration::from_secs(300);

/// A service's way of signing in.
#[derive(Debug, Clone)]
pub struct Flow {
    pub authorize_url: String,
    pub token_url: String,
    pub client_id: String,
    /// Empty when the service asks for none.
    pub client_secret: String,
    pub scopes: String,
    /// The host name the service was told the browser returns to: `127.0.0.1` or
    /// `localhost`. It must be what the app is registered with, letter for letter.
    pub host: &'static str,
    /// The port to listen on; 0 for any free one.
    pub port: u16,
    /// The path the browser returns to, starting with `/`.
    pub path: &'static str,
    /// More fields for the sign-in page's address.
    pub extra: Vec<(&'static str, &'static str)>,
}

/// A sign-in that has its listener and is waiting for the browser.
pub struct Waiting {
    /// The page to open in the browser.
    pub page: String,
    listeners: Vec<TcpListener>,
    redirect: String,
    /// The path part of `redirect`.
    path: &'static str,
    verifier: String,
    state: String,
}

/// Starts listening and makes the sign-in page's address.
pub fn begin(flow: &Flow) -> Result<Waiting> {
    let busy = || {
        anyhow!(
            "port {} on this PC is in use by another program; close it and try again",
            flow.port
        )
    };
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, flow.port)).map_err(|e| {
        if flow.port == 0 {
            anyhow!("could not listen for the sign-in: {e}")
        } else {
            busy()
        }
    })?;
    let port = first.local_addr()?.port();
    let mut listeners = vec![first];
    // A browser may take `localhost` to be ::1 first. Without IPv6 there is nothing to
    // bind and nothing a browser would try.
    if flow.host == "localhost"
        && let Ok(six) = TcpListener::bind((Ipv6Addr::LOCALHOST, port))
    {
        listeners.push(six);
    }
    for l in &listeners {
        l.set_nonblocking(true)?;
    }
    let redirect = format!("http://{}:{port}{}", flow.host, flow.path);
    let verifier = pkce::verifier()?;
    let state = pkce::random(24)?;
    let challenge = pkce::challenge(&verifier);
    let mut fields = vec![
        ("response_type", "code"),
        ("client_id", flow.client_id.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("scope", flow.scopes.as_str()),
        ("state", state.as_str()),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
    ];
    fields.extend(flow.extra.iter().copied());
    let page = format!("{}?{}", flow.authorize_url, http::form(&fields));
    Ok(Waiting {
        page,
        listeners,
        redirect,
        path: flow.path,
        verifier,
        state,
    })
}

impl Waiting {
    /// Where the browser returns to (what the service must have on file).
    pub fn redirect(&self) -> &str {
        &self.redirect
    }

    /// Waits for the browser to come back, then trades the code for tokens.
    pub fn finish(self, http: &Http, flow: &Flow, stop: &AtomicBool) -> Result<Tokens> {
        let code = self.code(stop, PATIENCE)?;
        let mut fields = vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", self.redirect.as_str()),
            ("client_id", flow.client_id.as_str()),
            ("code_verifier", self.verifier.as_str()),
        ];
        if !flow.client_secret.is_empty() {
            fields.push(("client_secret", flow.client_secret.as_str()));
        }
        let reply = http.post_form(&flow.token_url, &fields)?;
        if !reply.ok() {
            bail!("the service refused the sign-in: {}", reply.reason());
        }
        Tokens::read(&reply.json()?)
    }

    /// The code the browser brings, within `patience`.
    fn code(&self, stop: &AtomicBool, patience: Duration) -> Result<String> {
        let started = Instant::now();
        loop {
            if stop.load(Ordering::Relaxed) {
                bail!("the sign-in was cancelled");
            }
            if started.elapsed() > patience {
                bail!("the sign-in in the browser was not finished in time");
            }
            let mut any = false;
            for listener in &self.listeners {
                let Ok((stream, from)) = listener.accept() else {
                    continue;
                };
                any = true;
                if !from.ip().is_loopback() {
                    continue;
                }
                if let Some(result) = self.answer(stream) {
                    return result;
                }
            }
            if !any {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// Reads one request and answers it. `None` when it was not the browser coming back
    /// (a favicon, a stray request): the wait goes on.
    fn answer(&self, mut stream: TcpStream) -> Option<Result<String>> {
        stream.set_nonblocking(false).ok()?;
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .ok()?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .ok()?;
        let mut head = Vec::new();
        let mut buf = [0u8; 2048];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 * 1024 {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => head.extend_from_slice(&buf[..n]),
            }
        }
        let head = String::from_utf8_lossy(&head);
        let mut line = head.lines().next().unwrap_or_default().split(' ');
        let (method, target) = (line.next().unwrap_or_default(), line.next().unwrap_or_default());
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if method != "GET" || path != self.path {
            respond(&mut stream, "404 Not Found", "Nothing here.");
            return None;
        }
        let fields = http::fields(query);
        let get = |key: &str| {
            fields
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        // Anything without our own state did not come from the sign-in we started.
        if get("state") != Some(self.state.as_str()) {
            respond(
                &mut stream,
                "400 Bad Request",
                "This is not the sign-in Anchor Watch is waiting for.",
            );
            return None;
        }
        Some(match (get("code"), get("error")) {
            (Some(code), _) if !code.is_empty() => {
                respond(
                    &mut stream,
                    "200 OK",
                    "You are signed in. You can close this tab and go back to Anchor Watch.",
                );
                Ok(code.to_string())
            }
            (_, Some("access_denied")) => {
                respond(&mut stream, "200 OK", "The sign-in was declined. You can close this tab.");
                Err(anyhow!("the sign-in was declined"))
            }
            (_, error) => {
                respond(&mut stream, "200 OK", "The sign-in did not work. You can close this tab.");
                Err(anyhow!(
                    "the service did not sign in: {}",
                    error.unwrap_or("it sent no code")
                ))
            }
        })
    }
}

/// A small page of our own: one line of text, no scripts, nothing fetched.
fn respond(stream: &mut TcpStream, status: &str, text: &str) {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Anchor Watch</title>\
         <body style=\"font:16px system-ui,sans-serif;margin:3em;color:#222;background:#fafafa\">\
         <p>{text}</p></body>"
    );
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
             Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
    let _ = stream.flush();
}

/// Checks a redirect address has the shape services accept for apps on a PC.
pub fn check_redirect(address: &str) -> Result<()> {
    let rest = address
        .strip_prefix("http://")
        .context("the return address must be http:// on this PC")?;
    let host = rest.split([':', '/']).next().unwrap_or_default();
    if host != "127.0.0.1" && host != "localhost" {
        bail!("the return address must be this PC");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(port: u16, host: &'static str, path: &'static str) -> Flow {
        Flow {
            authorize_url: "https://id.example/authorize".into(),
            token_url: String::new(),
            client_id: "client".into(),
            client_secret: String::new(),
            scopes: "a b".into(),
            host,
            port,
            path,
            extra: vec![("access_type", "offline")],
        }
    }

    fn get(port: u16, target: &str) -> String {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        s.write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }

    fn port_of(w: &Waiting) -> u16 {
        w.listeners[0].local_addr().unwrap().port()
    }

    fn state_of(w: &Waiting) -> String {
        http::fields(w.page.split_once('?').unwrap().1)
            .into_iter()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
    }

    #[test]
    fn the_page_address_carries_the_request() {
        let w = begin(&flow(0, "127.0.0.1", "/")).unwrap();
        let (base, query) = w.page.split_once('?').unwrap();
        assert_eq!(base, "https://id.example/authorize");
        let f = http::fields(query);
        let get = |k: &str| f.iter().find(|(key, _)| key == k).unwrap().1.clone();
        assert_eq!(get("response_type"), "code");
        assert_eq!(get("client_id"), "client");
        assert_eq!(get("scope"), "a b");
        assert_eq!(get("code_challenge_method"), "S256");
        assert_eq!(get("code_challenge"), pkce::challenge(&w.verifier));
        assert_eq!(get("access_type"), "offline");
        assert_eq!(get("redirect_uri"), format!("http://127.0.0.1:{}/", port_of(&w)));
        check_redirect(w.redirect()).unwrap();
        assert!(check_redirect("https://evil.example/").is_err());
        assert!(check_redirect("http://evil.example:80/").is_err());
    }

    #[test]
    fn the_code_comes_back_past_stray_requests() {
        let w = begin(&flow(0, "localhost", "/kick")).unwrap();
        assert_eq!(w.redirect(), format!("http://localhost:{}/kick", port_of(&w)));
        let (port, state) = (port_of(&w), state_of(&w));
        let browser = thread::spawn(move || {
            assert!(get(port, "/favicon.ico").starts_with("HTTP/1.1 404"));
            // Someone else's sign-in, or a made-up one: refused, and the wait goes on.
            assert!(get(port, "/kick?code=stolen&state=wrong").starts_with("HTTP/1.1 400"));
            assert!(get(port, "/kick?code=stolen").starts_with("HTTP/1.1 400"));
            let page = get(port, &format!("/kick?state={state}&code=4%2Fabc"));
            assert!(page.starts_with("HTTP/1.1 200"));
            assert!(page.contains("You are signed in"));
        });
        let stop = AtomicBool::new(false);
        assert_eq!(w.code(&stop, Duration::from_secs(10)).unwrap(), "4/abc");
        browser.join().unwrap();
    }

    #[test]
    fn a_declined_sign_in_says_so() {
        let w = begin(&flow(0, "127.0.0.1", "/")).unwrap();
        let (port, state) = (port_of(&w), state_of(&w));
        let browser =
            thread::spawn(move || get(port, &format!("/?error=access_denied&state={state}")));
        let stop = AtomicBool::new(false);
        let error = w.code(&stop, Duration::from_secs(10)).unwrap_err();
        assert!(error.to_string().contains("declined"), "{error}");
        assert!(browser.join().unwrap().contains("declined"));
    }

    #[test]
    fn waiting_ends_on_stop_and_on_time() {
        let w = begin(&flow(0, "127.0.0.1", "/")).unwrap();
        let stop = AtomicBool::new(false);
        let error = w.code(&stop, Duration::from_millis(120)).unwrap_err();
        assert!(error.to_string().contains("in time"), "{error}");
        stop.store(true, Ordering::Relaxed);
        let error = w.code(&stop, Duration::from_secs(10)).unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error}");
    }

    #[test]
    fn a_port_in_use_is_named() {
        let w = begin(&flow(0, "127.0.0.1", "/")).unwrap();
        let error = begin(&flow(port_of(&w), "127.0.0.1", "/")).err().unwrap();
        assert!(error.to_string().contains("in use"), "{error}");
    }
}
