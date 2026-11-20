//! The apps Anchor Watch is registered as with each streaming service, and where each
//! service is reached. A person signs in to their own account; these only say which app
//! is asking.
//!
//! None of these values is a secret in the sense of a password:
//!
//! * Twitch's app is a *public* client: it has an ID and nothing else.
//! * Google gives a desktop app a "client secret" and says itself that it cannot be kept
//!   one. It has to be sent all the same.
//! * Kick asks for a client secret on every token request and has no public kind of
//!   client. Anyone can read it out of the program and then pass for Anchor Watch on
//!   Kick's consent page (not for any user: that still takes the user's own approval).
//!   Should Kick withdraw it, the value here is replaced and a new build released.
//!
//! An empty ID means this build cannot sign in to that service yet, and says so.

use serde::Deserialize;

/// The app's registrations.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Clients {
    pub twitch_id: String,
    pub google_id: String,
    pub google_secret: String,
    pub kick_id: String,
    pub kick_secret: String,
}

impl Default for Clients {
    fn default() -> Self {
        Self {
            twitch_id: String::new(),
            google_id: String::new(),
            google_secret: String::new(),
            kick_id: String::new(),
            kick_secret: String::new(),
        }
    }
}

/// The port Kick sends the browser back to. Kick takes only the exact address the app
/// was registered with, `http://localhost:47821/kick`, so it cannot be any free port.
pub const KICK_PORT: u16 = 47821;
pub const KICK_PATH: &str = "/kick";

/// What each sign-in asks to be allowed.
pub const TWITCH_SCOPES: &str = "user:read:chat user:write:chat channel:read:subscriptions \
     bits:read moderator:read:followers channel:read:stream_key";
pub const GOOGLE_SCOPES: &str = "https://www.googleapis.com/auth/youtube.force-ssl";
pub const KICK_SCOPES: &str = "user:read channel:read chat:write streamkey:read";

/// Where the services are. Tests put stand-in servers here.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hosts {
    pub twitch_id: String,
    pub twitch_api: String,
    pub twitch_events: String,
    pub google_auth: String,
    pub google_token: String,
    pub youtube_api: String,
    pub kick_id: String,
    pub kick_api: String,
    pub kick_site: String,
    pub kick_events: String,
}

impl Default for Hosts {
    fn default() -> Self {
        Self {
            twitch_id: "https://id.twitch.tv".into(),
            twitch_api: "https://api.twitch.tv".into(),
            twitch_events: "wss://eventsub.wss.twitch.tv/ws".into(),
            google_auth: "https://accounts.google.com".into(),
            google_token: "https://oauth2.googleapis.com".into(),
            youtube_api: "https://www.googleapis.com".into(),
            kick_id: "https://id.kick.com".into(),
            kick_api: "https://api.kick.com".into(),
            kick_site: "https://kick.com".into(),
            // Kick's public chat socket (Pusher), as its own site opens it.
            kick_events: "wss://ws-us2.pusher.com/app/32cbd69e4b950bf97679\
                          ?protocol=7&client=js&version=8.4.0&flash=false"
                .into(),
        }
    }
}
