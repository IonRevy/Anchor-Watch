//! A signed-in account on one service: who it is, the refresh token kept in the
//! system's secret store, and the access token of the moment, renewed when it is about
//! to run out.
//!
//! Only the refresh token is kept between runs. Windows' Credential Manager takes at
//! most 2,560 bytes an entry, and an access token is of no use once the app has closed.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::Service;
use crate::clients::{Clients, Hosts};
use crate::http::Http;
use crate::oauth::{self, RefreshError, Tokens};

/// Where refresh tokens are kept: the system's secret store in the app, memory in tests.
pub trait Secrets: Send + Sync {
    fn read(&self, name: &str) -> Option<String>;
    fn write(&self, name: &str, value: &str) -> Result<()>;
    fn delete(&self, name: &str);
}

/// Whose account it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    /// The service's own ID for the account (a channel or user ID).
    pub id: String,
    /// The name to show.
    pub name: String,
    /// The channel's name in addresses, where the service has one (Twitch's login,
    /// Kick's slug).
    #[serde(default)]
    pub handle: String,
}

/// What is written to the secret store.
#[derive(Serialize, Deserialize)]
struct Kept {
    refresh: String,
    who: Who,
}

/// An access token is renewed when it has less than this left.
const EARLY: Duration = Duration::from_secs(300);

/// Why there is no access token.
#[derive(Debug)]
pub enum AccessError {
    /// Nobody is signed in, or the service stopped accepting the sign-in.
    SignedOut,
    /// The service could not be asked; trying later may work.
    Failed(anyhow::Error),
}

impl std::fmt::Display for AccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AccessError::SignedOut => write!(f, "not signed in"),
            AccessError::Failed(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for AccessError {}

pub struct Account {
    service: Service,
    secrets: Arc<dyn Secrets>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    kept: Option<Kept>,
    tokens: Option<Tokens>,
}

impl Account {
    /// The account as the secret store has it: signed in if a refresh token is there.
    pub fn open(service: Service, secrets: Arc<dyn Secrets>) -> Self {
        let kept = secrets
            .read(service.id())
            .and_then(|text| serde_json::from_str::<Kept>(&text).ok())
            .filter(|k| !k.refresh.is_empty());
        Self {
            service,
            secrets,
            inner: Mutex::new(Inner { kept, tokens: None }),
        }
    }

    pub fn service(&self) -> Service {
        self.service
    }

    pub fn who(&self) -> Option<Who> {
        self.lock().kept.as_ref().map(|k| k.who.clone())
    }

    /// Takes a fresh sign-in.
    pub fn adopt(&self, tokens: Tokens, who: Who) -> Result<()> {
        let refresh = tokens
            .refresh
            .clone()
            .context("the service gave no way to stay signed in")?;
        let kept = Kept { refresh, who };
        self.secrets
            .write(self.service.id(), &serde_json::to_string(&kept)?)
            .context("the sign-in could not be saved")?;
        let mut inner = self.lock();
        inner.kept = Some(kept);
        inner.tokens = Some(tokens);
        Ok(())
    }

    /// Signs out here: the tokens are dropped and the secret deleted. The refresh token
    /// is handed back so the caller can tell the service to forget it too.
    pub fn forget(&self) -> Option<String> {
        let mut inner = self.lock();
        inner.tokens = None;
        self.secrets.delete(self.service.id());
        inner.kept.take().map(|k| k.refresh)
    }

    /// The service refused the access token (a 401): the next [`access`](Self::access)
    /// gets a new one.
    pub fn expire(&self, access: &str) {
        let mut inner = self.lock();
        if inner.tokens.as_ref().is_some_and(|t| t.access == access) {
            inner.tokens = None;
        }
    }

    /// An access token that is good for a few minutes at least, renewing it first if
    /// need be. One renewal at a time: the lock is held across it, so two callers never
    /// spend the same one-time refresh token.
    pub fn access(&self, http: &Http, hosts: &Hosts, clients: &Clients) -> Result<String, AccessError> {
        let mut inner = self.lock();
        if let Some(t) = inner.tokens.as_ref().filter(|t| t.good_for(EARLY)) {
            return Ok(t.access.clone());
        }
        let Some(kept) = inner.kept.as_mut() else {
            return Err(AccessError::SignedOut);
        };
        let (id, secret) = self.service.client(clients);
        match oauth::refresh(http, &self.service.token_url(hosts), id, secret, &kept.refresh) {
            Ok(tokens) => {
                // A new refresh token is saved before anything uses the access token:
                // Twitch's old one is dead from this moment, and a crash between the
                // two must not leave the dead one as the only one on disk.
                if let Some(new) = tokens.refresh.as_ref().filter(|r| **r != kept.refresh) {
                    kept.refresh = new.clone();
                    let text = serde_json::to_string(kept)
                        .map_err(|e| AccessError::Failed(anyhow!(e)))?;
                    self.secrets
                        .write(self.service.id(), &text)
                        .map_err(|e| AccessError::Failed(e.context("the sign-in could not be saved")))?;
                }
                let access = tokens.access.clone();
                inner.tokens = Some(tokens);
                Ok(access)
            }
            Err(RefreshError::Refused(_)) => {
                inner.kept = None;
                inner.tokens = None;
                self.secrets.delete(self.service.id());
                Err(AccessError::SignedOut)
            }
            Err(RefreshError::Failed(e)) => Err(AccessError::Failed(e)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Secrets held in memory: for tests, and for a system with no secret store.
#[derive(Default)]
pub struct MemorySecrets(Mutex<std::collections::BTreeMap<String, String>>);

impl Secrets for MemorySecrets {
    fn read(&self, name: &str) -> Option<String> {
        self.0.lock().unwrap().get(name).cloned()
    }
    fn write(&self, name: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(name.into(), value.into());
        Ok(())
    }
    fn delete(&self, name: &str) {
        self.0.lock().unwrap().remove(name);
    }
}
