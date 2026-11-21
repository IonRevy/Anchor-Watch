//! The accounts and their connections in one place: who is signed in where, a reader
//! per service that turns what the service sends into [`StreamEvent`]s, and sending chat.
//!
//! Nothing here runs until it is asked to: [`Hub::start`] is called when the Studio
//! opens or a stream starts, never at launch.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde::Serialize;
use serde_json::Value;

use crate::account::{AccessError, Account, Secrets, Who};
use crate::clients::{self, Clients, Hosts};
use crate::event::{Author, Bus, Event, Fragment, Roles, StreamEvent};
use crate::http::{Http, Reply};
use crate::limits::{self, Limit};
use crate::oauth::{self, device, loopback};
use crate::{Service, kick, twitch, youtube};

/// How a service's connection is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Not reading: signed out, or not started.
    Off,
    Connecting,
    /// Reading chat and events.
    Connected,
    /// Signed in and fine, with nothing to read yet (YouTube with no broadcast on).
    Waiting,
    /// Not working; `note` says why. It is tried again by itself unless signed out.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub service: Service,
    /// Whether this build can sign in to the service at all.
    pub registered: bool,
    pub who: Option<Who>,
    pub state: State,
    /// For people: why it failed, or what it is waiting for.
    pub note: String,
    /// Chat messages the app may still send today, where the service has a daily limit.
    pub sends_left: Option<usize>,
}

type Watcher = Box<dyn Fn(&Status) + Send + Sync>;

struct Reader {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub struct Hub {
    pub hosts: Hosts,
    pub clients: Clients,
    accounts: BTreeMap<Service, Arc<Account>>,
    pub bus: Arc<Bus>,
    states: Mutex<BTreeMap<Service, (State, String)>>,
    watcher: Mutex<Option<Watcher>>,
    readers: Mutex<BTreeMap<Service, Reader>>,
    limits: Mutex<BTreeMap<Service, Limit>>,
    /// Kick's chat room number when the person had to give it by hand.
    kick_room: Mutex<Option<u64>>,
}

/// How many chat messages a day the app sends on YouTube unless told otherwise: each
/// costs 20 of the 10,000 units a day that every user of the app shares.
pub const YOUTUBE_SENDS_A_DAY: usize = 30;

impl Hub {
    pub fn new(hosts: Hosts, clients: Clients, secrets: Arc<dyn Secrets>) -> Arc<Self> {
        Arc::new(Self {
            accounts: Service::ALL
                .into_iter()
                .map(|s| (s, Arc::new(Account::open(s, secrets.clone()))))
                .collect(),
            limits: Mutex::new(
                Service::ALL
                    .into_iter()
                    .map(|s| (s, Limit::of(s, YOUTUBE_SENDS_A_DAY)))
                    .collect(),
            ),
            hosts,
            clients,
            bus: Arc::new(Bus::default()),
            states: Mutex::new(BTreeMap::new()),
            watcher: Mutex::new(None),
            readers: Mutex::new(BTreeMap::new()),
            kick_room: Mutex::new(None),
        })
    }

    pub fn account(&self, service: Service) -> &Arc<Account> {
        &self.accounts[&service]
    }

    pub fn subscribe(&self) -> Receiver<StreamEvent> {
        self.bus.subscribe()
    }

    /// Calls `watcher` whenever a service's status changes.
    pub fn watch(&self, watcher: impl Fn(&Status) + Send + Sync + 'static) {
        *lock(&self.watcher) = Some(Box::new(watcher));
    }

    pub fn status(&self, service: Service) -> Status {
        let (state, note) = lock(&self.states)
            .get(&service)
            .cloned()
            .unwrap_or((State::Off, String::new()));
        Status {
            service,
            registered: service.registered(&self.clients),
            who: self.account(service).who(),
            state,
            note,
            sends_left: lock(&self.limits)[&service].left_today(),
        }
    }

    pub fn statuses(&self) -> Vec<Status> {
        Service::ALL.into_iter().map(|s| self.status(s)).collect()
    }

    pub(crate) fn set(&self, service: Service, state: State, note: impl Into<String>) {
        let new = (state, note.into());
        {
            let mut states = lock(&self.states);
            if states.get(&service) == Some(&new) {
                return;
            }
            states.insert(service, new);
        }
        self.tell(service);
    }

    fn tell(&self, service: Service) {
        let status = self.status(service);
        if let Some(watcher) = lock(&self.watcher).as_ref() {
            watcher(&status);
        }
    }

    pub fn kick_room(&self) -> Option<u64> {
        *lock(&self.kick_room)
    }

    /// The chat room number to read on Kick when it cannot be looked up.
    pub fn set_kick_room(&self, room: Option<u64>) {
        *lock(&self.kick_room) = room;
    }

    // ---- signing in and out -----------------------------------------------------------

    fn need_registered(&self, service: Service) -> Result<()> {
        if !service.registered(&self.clients) {
            bail!("This build of Anchor Watch cannot sign in to {} yet.", service.name());
        }
        Ok(())
    }

    /// Twitch: asks for the code to show.
    pub fn twitch_code(&self) -> Result<device::Code> {
        self.need_registered(Service::Twitch)?;
        device::begin(
            &Http::new()?,
            &format!("{}/oauth2/device", self.hosts.twitch_id),
            &self.clients.twitch_id,
            clients::TWITCH_SCOPES,
        )
    }

    /// Twitch: waits until the code is approved, then signs in.
    pub fn twitch_finish(self: &Arc<Self>, code: &device::Code, stop: &AtomicBool) -> Result<Who> {
        let http = Http::new()?;
        let tokens = device::wait(
            &http,
            &Service::Twitch.token_url(&self.hosts),
            &self.clients.twitch_id,
            clients::TWITCH_SCOPES,
            code,
            stop,
        )?;
        self.adopt(Service::Twitch, &http, tokens)
    }

    /// YouTube and Kick: how each signs in through the browser.
    pub fn browser_flow(&self, service: Service) -> Result<loopback::Flow> {
        self.need_registered(service)?;
        let (id, secret) = service.client(&self.clients);
        Ok(match service {
            Service::Youtube => loopback::Flow {
                authorize_url: format!("{}/o/oauth2/v2/auth", self.hosts.google_auth),
                token_url: service.token_url(&self.hosts),
                client_id: id.into(),
                client_secret: secret.into(),
                scopes: clients::GOOGLE_SCOPES.into(),
                host: "127.0.0.1",
                port: 0,
                path: "/",
                // `offline` asks for a refresh token; `consent` makes Google give one
                // again to someone who signed in before.
                extra: vec![("access_type", "offline"), ("prompt", "consent")],
            },
            Service::Kick => loopback::Flow {
                authorize_url: format!("{}/oauth/authorize", self.hosts.kick_id),
                token_url: service.token_url(&self.hosts),
                client_id: id.into(),
                client_secret: secret.into(),
                scopes: clients::KICK_SCOPES.into(),
                host: "localhost",
                port: clients::KICK_PORT,
                path: clients::KICK_PATH,
                extra: vec![],
            },
            Service::Twitch => bail!("Twitch signs in with a code"),
        })
    }

    /// YouTube and Kick: waits for the browser, then signs in.
    pub fn browser_finish(
        self: &Arc<Self>,
        service: Service,
        flow: &loopback::Flow,
        waiting: loopback::Waiting,
        stop: &AtomicBool,
    ) -> Result<Who> {
        let http = Http::new()?;
        let tokens = waiting.finish(&http, flow, stop)?;
        self.adopt(service, &http, tokens)
    }

    /// Finds out whose tokens these are and keeps them.
    fn adopt(self: &Arc<Self>, service: Service, http: &Http, tokens: oauth::Tokens) -> Result<Who> {
        let who = match service {
            Service::Twitch => twitch::who(http, self, &tokens.access),
            Service::Youtube => youtube::who(http, self, &tokens.access),
            Service::Kick => kick::who(http, self, &tokens.access),
        }?;
        self.account(service).adopt(tokens, who.clone())?;
        self.tell(service);
        Ok(who)
    }

    /// Signs out: stops reading, forgets the tokens here, and asks the service to
    /// forget them too (which is not waited on for long, and may fail quietly).
    pub fn sign_out(&self, service: Service) {
        self.stop(service);
        if let Some(refresh) = self.account(service).forget()
            && let Ok(http) = Http::new()
        {
            let (id, _) = service.client(&self.clients);
            let _ = match service {
                Service::Twitch => oauth::revoke(
                    &http,
                    &format!("{}/oauth2/revoke", self.hosts.twitch_id),
                    &[("client_id", id), ("token", &refresh)],
                ),
                Service::Youtube => oauth::revoke(
                    &http,
                    &format!("{}/revoke", self.hosts.google_token),
                    &[("token", &refresh)],
                ),
                Service::Kick => oauth::revoke(
                    &http,
                    &format!(
                        "{}/oauth/revoke?token={}&token_hint_type=refresh_token",
                        self.hosts.kick_id,
                        crate::http::encode(&refresh)
                    ),
                    &[],
                ),
            };
        }
        self.set(service, State::Off, "");
        self.tell(service);
    }

    // ---- reading ----------------------------------------------------------------------

    /// Starts reading every signed-in service that is not being read already.
    pub fn start(self: &Arc<Self>) {
        for service in Service::ALL {
            self.start_one(service);
        }
    }

    pub fn start_one(self: &Arc<Self>, service: Service) {
        if self.account(service).who().is_none() {
            return;
        }
        let mut readers = lock(&self.readers);
        if readers.get(&service).is_some_and(|r| !r.thread.is_finished()) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (hub, flag) = (self.clone(), stop.clone());
        let thread = thread::Builder::new()
            .name(format!("service-{}", service.id()))
            .spawn(move || hub.read(service, &flag))
            .expect("a thread for a service");
        readers.insert(service, Reader { stop, thread });
    }

    /// Stops reading every service.
    pub fn stop_all(&self) {
        for service in Service::ALL {
            self.stop(service);
        }
    }

    pub fn stop(&self, service: Service) {
        let reader = lock(&self.readers).remove(&service);
        if let Some(reader) = reader {
            reader.stop.store(true, Ordering::Relaxed);
            let _ = reader.thread.join();
            if self.account(service).who().is_some() {
                self.set(service, State::Off, "");
            }
        }
    }

    pub fn reading(&self) -> bool {
        lock(&self.readers).values().any(|r| !r.thread.is_finished())
    }

    /// One service's reader: connect, read until it breaks, wait, again.
    fn read(self: &Arc<Self>, service: Service, stop: &AtomicBool) {
        let mut wait = Duration::from_secs(2);
        while !stop.load(Ordering::Relaxed) {
            self.set(service, State::Connecting, "");
            let started = Instant::now();
            let result = Http::new().and_then(|http| {
                let link = Link {
                    http: &http,
                    hub: self,
                    service,
                };
                match service {
                    Service::Twitch => twitch::read(&link, stop),
                    Service::Youtube => youtube::read(&link, stop),
                    Service::Kick => kick::read(&link, stop),
                }
            });
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let error = match result {
                Ok(()) => anyhow!("the connection ended"),
                Err(e) => e,
            };
            if signed_out(&error) || self.account(service).who().is_none() {
                self.set(service, State::Off, "Sign in again: the sign-in is no longer accepted.");
                return;
            }
            if let Some(stay) = error.downcast_ref::<Stay>() {
                // Nothing more to try until something changes (a quota, a missing room).
                self.set(service, stay.state, stay.note.clone());
                pause(stay.again, stop);
                continue;
            }
            self.set(service, State::Failed, first_upper(&format!("{error:#}")));
            // A connection that held for a while starts the waits over.
            if started.elapsed() > Duration::from_secs(60) {
                wait = Duration::from_secs(2);
            }
            pause(wait, stop);
            wait = (wait * 2).min(Duration::from_secs(30));
        }
    }

    // ---- sending ----------------------------------------------------------------------

    /// Sends a chat message on `service` as the signed-in account. The message comes
    /// back on the bus marked `own`, so the chat panel shows it and nothing answers it.
    pub fn send_chat(self: &Arc<Self>, service: Service, text: &str) -> Result<()> {
        let Some(who) = self.account(service).who() else {
            bail!("Not signed in to {}.", service.name());
        };
        let most = match service {
            Service::Youtube => 200,
            _ => 500,
        };
        let Some(text) = limits::tidy(text, most) else {
            bail!("There is nothing to send.");
        };
        if let Err(held) = lock(&self.limits)
            .get_mut(&service)
            .expect("a limit for every service")
            .take(&text, Instant::now())
        {
            bail!("Not sent to {}: {}.", service.name(), held.words());
        }
        let http = Http::new()?;
        let link = Link {
            http: &http,
            hub: self,
            service,
        };
        let id = match service {
            Service::Twitch => twitch::send(&link, &who, &text),
            Service::Youtube => youtube::send(&link, &text),
            Service::Kick => kick::send(&link, &who, &text),
        }?;
        if service == Service::Youtube {
            self.tell(service);
        }
        let mut event = StreamEvent::now(
            service,
            Event::Chat {
                id,
                author: Author {
                    id: who.id,
                    name: who.name,
                    color: None,
                    roles: Roles {
                        broadcaster: true,
                        ..Roles::default()
                    },
                    badges: vec![],
                },
                fragments: vec![Fragment::Text { text: text.clone() }],
                text,
            },
        );
        event.own = true;
        self.bus.publish(event);
        Ok(())
    }

    // ---- streaming --------------------------------------------------------------------

    /// The address and stream key to send the stream to, asked of the service now.
    pub fn ingest(self: &Arc<Self>, service: Service) -> Result<(String, String)> {
        let Some(who) = self.account(service).who() else {
            bail!(
                "Sign in to {} in Settings › Studio › Connections.",
                service.name()
            );
        };
        let http = Http::new()?;
        let link = Link {
            http: &http,
            hub: self,
            service,
        };
        match service {
            Service::Twitch => twitch::ingest(&link, &who),
            Service::Youtube => youtube::ingest(&link),
            Service::Kick => kick::ingest(&link),
        }
    }

    /// How many are watching the stream on `service` now, asked of it now. None while
    /// not signed in, not live there, or not told.
    pub fn viewers(self: &Arc<Self>, service: Service) -> Result<Option<u64>> {
        let Some(who) = self.account(service).who() else {
            return Ok(None);
        };
        let http = Http::new()?;
        let link = Link {
            http: &http,
            hub: self,
            service,
        };
        match service {
            Service::Twitch => twitch::viewers(&link, &who),
            Service::Youtube => youtube::viewers(&link),
            Service::Kick => kick::viewers(&link, &who),
        }
    }

    /// How many subscribers or members the channel has, where the service tells.
    pub fn subscribers(self: &Arc<Self>, service: Service) -> Result<Option<u64>> {
        let Some(who) = self.account(service).who() else {
            return Ok(None);
        };
        let http = Http::new()?;
        let link = Link {
            http: &http,
            hub: self,
            service,
        };
        match service {
            Service::Twitch => twitch::subscribers(&link, &who).map(Some),
            Service::Youtube => Ok(None),
            Service::Kick => kick::subscribers(&link),
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        for (_, reader) in std::mem::take(&mut *lock(&self.readers)) {
            reader.stop.store(true, Ordering::Relaxed);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn first_upper(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Sleeps `time`, or until `stop` is set.
pub(crate) fn pause(time: Duration, stop: &AtomicBool) {
    let until = Instant::now() + time;
    while Instant::now() < until && !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(100).min(time));
    }
}

fn signed_out(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|e| matches!(e.downcast_ref::<AccessError>(), Some(AccessError::SignedOut)))
}

/// A reader's way of saying "this is how things are for now": no error to back off
/// from, a state to show, and when to look again.
#[derive(Debug)]
pub(crate) struct Stay {
    pub state: State,
    pub note: String,
    pub again: Duration,
}

impl std::fmt::Display for Stay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.note)
    }
}

impl std::error::Error for Stay {}

/// One thread's way to a service's API as the signed-in account.
pub(crate) struct Link<'a> {
    pub http: &'a Http,
    pub hub: &'a Arc<Hub>,
    pub service: Service,
}

impl Link<'_> {
    /// A request with the account's token. A 401 gets the token renewed and the
    /// request sent once more.
    pub fn api(&self, method: &str, url: &str, body: Option<&Value>) -> Result<Reply> {
        let account = self.hub.account(self.service);
        let mut reply = None;
        for _ in 0..2 {
            let access = account.access(self.http, &self.hub.hosts, &self.hub.clients)?;
            let got = send(self.http, self.service, &self.hub.clients, &access, method, url, body)?;
            if got.status != 401 {
                return Ok(got);
            }
            account.expire(&access);
            reply = Some(got);
        }
        Ok(reply.expect("two tries"))
    }

    /// As [`api`](Self::api), with anything but a 2xx turned into an error that names
    /// what was being done.
    pub fn ask(&self, method: &str, url: &str, body: Option<&Value>, doing: &str) -> Result<Value> {
        let reply = self.api(method, url, body)?;
        if !reply.ok() {
            bail!("{} could not {doing}: {}", self.service.name(), reply.reason());
        }
        reply.json()
    }

    pub fn set(&self, state: State, note: impl Into<String>) {
        self.hub.set(self.service, state, note);
    }

    pub fn publish(&self, event: Event) {
        self.hub.bus.publish(StreamEvent::now(self.service, event));
    }
}

/// One request with a token and the headers the service wants with it.
pub(crate) fn send(
    http: &Http,
    service: Service,
    clients: &Clients,
    access: &str,
    method: &str,
    url: &str,
    body: Option<&Value>,
) -> Result<Reply> {
    let bearer = format!("Bearer {access}");
    let mut headers = vec![("Authorization", bearer.as_str()), ("Accept", "application/json")];
    if service == Service::Twitch {
        headers.push(("Client-Id", clients.twitch_id.as_str()));
    }
    let text = body.map(Value::to_string).unwrap_or_default();
    if body.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    http.send(method, url, &headers, text.as_bytes())
}

/// Text at a JSON pointer, `""` when it is not there.
pub(crate) fn text(value: &Value, pointer: &str) -> String {
    value
        .pointer(pointer)
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default()
}
