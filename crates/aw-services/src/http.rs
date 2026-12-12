//! Requests to the services' web APIs, through the app's own HTTP client
//! (`aw_transport::web`): forms out for sign-in, JSON both ways for the rest.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use aw_transport::web::{Server, Web};
use serde_json::Value;

/// How long one request may take.
pub const TIMEOUT: Duration = Duration::from_secs(15);

pub struct Http(Web);

/// A server's answer.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body as JSON; an empty body reads as `null`.
    pub fn json(&self) -> Result<Value> {
        if self.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&self.body).context("the service's answer could not be read")
    }

    /// The reason a service gave for refusing, as far as its JSON names one.
    pub fn reason(&self) -> String {
        let said = self.json().ok().and_then(|v| {
            let at = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| v.pointer(k).and_then(Value::as_str))
                    .map(str::to_string)
            };
            at(&[
                "/error/message",
                "/error_description",
                "/message",
                "/error",
            ])
        });
        match said {
            Some(said) if !said.is_empty() => format!("{said} (HTTP {})", self.status),
            _ => format!("HTTP {}", self.status),
        }
    }
}

impl Http {
    pub fn new() -> Result<Self> {
        Ok(Self(Web::new()?))
    }

    pub fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Reply> {
        let (base, path) = split(url)?;
        let server = Server::parse(base)?;
        let answer = self.0.send(&server, method, path, headers, body, TIMEOUT)?;
        Ok(Reply {
            status: answer.status,
            body: answer.body,
        })
    }

    pub fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Reply> {
        self.send("GET", url, headers, &[])
    }

    /// Fetches something large, handing its body on a piece at a time (see
    /// `Web::download`); the reply's body is empty unless the server refused.
    pub fn download(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        piece: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<Reply> {
        let (base, path) = split(url)?;
        let answer = self.0.download(&Server::parse(base)?, path, headers, TIMEOUT, piece)?;
        Ok(Reply {
            status: answer.status,
            body: answer.body,
        })
    }

    /// A form, as sign-in servers take them.
    pub fn post_form(&self, url: &str, fields: &[(&str, &str)]) -> Result<Reply> {
        self.send(
            "POST",
            url,
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("Accept", "application/json"),
            ],
            form(fields).as_bytes(),
        )
    }

    pub fn post_json(&self, url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Reply> {
        let mut all = vec![("Content-Type", "application/json")];
        all.extend_from_slice(headers);
        self.send("POST", url, &all, body.to_string().as_bytes())
    }
}

/// `https://host[:port]` and the path with its query (`""` when there is none).
fn split(url: &str) -> Result<(&str, &str)> {
    let Some(scheme) = url.find("://") else {
        bail!("a service address starts with https://");
    };
    Ok(match url[scheme + 3..].find(['/', '?']) {
        Some(at) => url.split_at(scheme + 3 + at),
        None => (url, ""),
    })
}

/// Percent-encodes everything but the characters a URL part may always hold.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The opposite of [`encode`], taking `+` for a space as forms and queries write it.
pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push(h << 4 | l);
                        i += 3;
                        continue;
                    }
                    _ => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `a=1&b=2`, each part encoded.
pub fn form(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// A query or form split into its fields.
pub fn fields(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_split_at_the_path() {
        assert_eq!(
            split("https://api.twitch.tv/helix/users?id=1").unwrap(),
            ("https://api.twitch.tv", "/helix/users?id=1")
        );
        assert_eq!(
            split("http://127.0.0.1:8080").unwrap(),
            ("http://127.0.0.1:8080", "")
        );
        assert!(split("api.twitch.tv/x").is_err());
    }

    #[test]
    fn encoding_goes_there_and_back() {
        let text = "a b&c=d/é+~%";
        assert_eq!(encode("a b&c"), "a%20b%26c");
        assert_eq!(decode(&encode(text)), text);
        assert_eq!(decode("a+b%2"), "a b%2");
        assert_eq!(decode("%"), "%");
        assert_eq!(decode("%zz"), "%zz");
        assert_eq!(
            fields("code=4%2F0A&state=x+y&flag"),
            vec![
                ("code".to_string(), "4/0A".to_string()),
                ("state".to_string(), "x y".to_string()),
                ("flag".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn a_refusal_names_its_reason() {
        let r = |body: &str| Reply {
            status: 400,
            body: body.as_bytes().to_vec(),
        };
        assert_eq!(
            r(r#"{"status":400,"message":"authorization_pending"}"#).reason(),
            "authorization_pending (HTTP 400)"
        );
        assert_eq!(
            r(r#"{"error":{"code":403,"message":"quota"}}"#).reason(),
            "quota (HTTP 400)"
        );
        assert_eq!(
            r(r#"{"error":"invalid_grant","error_description":"Bad Request"}"#).reason(),
            "Bad Request (HTTP 400)"
        );
        assert_eq!(r("<html>").reason(), "HTTP 400");
    }
}
