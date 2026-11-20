//! The streaming services a person signs in to: Twitch, YouTube and Kick. Sign-in,
//! renewing it, reading chat and events, sending chat, and the address and key to
//! stream to. Everything goes straight from this PC to the service; there is no server
//! of ours in between.

pub mod account;
pub mod clients;
pub mod event;
pub mod fake;
pub mod http;
pub mod hub;
pub mod images;
mod kick;
pub mod limits;
pub mod oauth;
pub mod totals;
mod twitch;
pub mod youtube;

#[cfg(test)]
mod mock;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

use clients::{Clients, Hosts};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Twitch,
    Youtube,
    Kick,
}

impl Service {
    pub const ALL: [Service; 3] = [Service::Twitch, Service::Youtube, Service::Kick];

    /// The name in settings, events and secret names.
    pub fn id(self) -> &'static str {
        match self {
            Service::Twitch => "twitch",
            Service::Youtube => "youtube",
            Service::Kick => "kick",
        }
    }

    /// The name people know it by.
    pub fn name(self) -> &'static str {
        match self {
            Service::Twitch => "Twitch",
            Service::Youtube => "YouTube",
            Service::Kick => "Kick",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }

    /// The app's ID and secret on this service (the secret empty where there is none).
    pub fn client(self, clients: &Clients) -> (&str, &str) {
        match self {
            Service::Twitch => (&clients.twitch_id, ""),
            Service::Youtube => (&clients.google_id, &clients.google_secret),
            Service::Kick => (&clients.kick_id, &clients.kick_secret),
        }
    }

    /// Whether this build can sign in to the service at all.
    pub fn registered(self, clients: &Clients) -> bool {
        !self.client(clients).0.is_empty()
    }

    /// Where tokens are asked for and renewed.
    pub fn token_url(self, hosts: &Hosts) -> String {
        match self {
            Service::Twitch => format!("{}/oauth2/token", hosts.twitch_id),
            Service::Youtube => format!("{}/token", hosts.google_token),
            Service::Kick => format!("{}/oauth/token", hosts.kick_id),
        }
    }
}
