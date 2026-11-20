//! Signing in to a streaming service (OAuth 2). Twitch is asked with a *device code*:
//! the app shows a short code and the person approves it on twitch.tv. Google and Kick
//! send the browser back to a listener on this PC with a one-time code ([`loopback`]).
//! Either way the app ends up with an access token that lasts hours and a refresh token
//! that gets the next one.

pub mod device;
pub mod loopback;
pub mod pkce;

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::http::Http;

/// What a sign-in or a refresh gives.
#[derive(Debug, Clone)]
pub struct Tokens {
    pub access: String,
    /// The token that gets the next access token. A refresh that returns none keeps the
    /// one it was made with (Google's way); Twitch gives a new one each time and the old
    /// one stops working.
    pub refresh: Option<String>,
    /// When the access token stops being good.
    pub until: Instant,
}

impl Tokens {
    /// Reads a token answer: `access_token`, `refresh_token`, `expires_in`.
    pub fn read(answer: &Value) -> Result<Self> {
        let access = answer
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .context("the service's answer has no access token")?;
        let seconds = answer
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600)
            .min(366 * 24 * 3600);
        Ok(Self {
            access: access.to_string(),
            refresh: answer
                .get("refresh_token")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_string),
            until: Instant::now() + Duration::from_secs(seconds),
        })
    }

    /// Still good `margin` from now?
    pub fn good_for(&self, margin: Duration) -> bool {
        self.until.saturating_duration_since(Instant::now()) > margin
    }
}

/// A refresh that did not work.
#[derive(Debug)]
pub enum RefreshError {
    /// The service no longer takes this refresh token: the person has to sign in again.
    Refused(String),
    /// The service could not be asked, or answered something else; trying later may work.
    Failed(anyhow::Error),
}

impl std::fmt::Display for RefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RefreshError::Refused(why) => write!(f, "the sign-in is no longer accepted: {why}"),
            RefreshError::Failed(e) => write!(f, "{e:#}"),
        }
    }
}

/// Trades a refresh token for new tokens at `token_url`.
pub fn refresh(
    http: &Http,
    token_url: &str,
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
) -> Result<Tokens, RefreshError> {
    let mut fields = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", client_id),
    ];
    if !client_secret.is_empty() {
        fields.push(("client_secret", client_secret));
    }
    let reply = http
        .post_form(token_url, &fields)
        .map_err(RefreshError::Failed)?;
    if reply.ok() {
        return reply
            .json()
            .and_then(|v| Tokens::read(&v))
            .map_err(RefreshError::Failed);
    }
    // 400 and 401 are the service saying no to the token itself.
    if reply.status == 400 || reply.status == 401 {
        Err(RefreshError::Refused(reply.reason()))
    } else {
        Err(RefreshError::Failed(anyhow::anyhow!(
            "the service did not renew the sign-in: {}",
            reply.reason()
        )))
    }
}

/// Tells the service to forget a token (signing out). `fields` are the form's fields.
pub fn revoke(http: &Http, revoke_url: &str, fields: &[(&str, &str)]) -> Result<()> {
    let reply = http.post_form(revoke_url, fields)?;
    if !reply.ok() {
        bail!("the service did not confirm the sign-out: {}", reply.reason());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn token_answers_are_read() {
        // Twitch lists scopes as an array, Google as text: neither is needed here.
        let t = Tokens::read(&json!({"access_token": "a", "refresh_token": "r",
            "expires_in": 14000, "scope": ["x"], "token_type": "bearer"}))
        .unwrap();
        assert_eq!((t.access.as_str(), t.refresh.as_deref()), ("a", Some("r")));
        assert!(t.good_for(Duration::from_secs(13000)));
        assert!(!t.good_for(Duration::from_secs(15000)));
        let t = Tokens::read(&json!({"access_token": "a", "scope": "x y"})).unwrap();
        assert_eq!(t.refresh, None);
        assert!(Tokens::read(&json!({"access_token": ""})).is_err());
        assert!(Tokens::read(&json!({"error": "invalid_grant"})).is_err());
        // An absurd lifetime must not overflow the clock.
        assert!(Tokens::read(&json!({"access_token": "a", "expires_in": u64::MAX})).is_ok());
    }
}
