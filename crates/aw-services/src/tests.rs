//! Sign-in and renewal against stand-in servers.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::json;

use crate::Service;
use crate::account::{AccessError, Account, MemorySecrets, Secrets, Who};
use crate::clients::{Clients, Hosts};
use crate::http::{self, Http};
use crate::mock::Mock;
use crate::oauth::{Tokens, device, loopback};

fn who() -> Who {
    Who {
        id: "42".into(),
        name: "Chris".into(),
        handle: "chris".into(),
    }
}

fn clients() -> Clients {
    Clients {
        twitch_id: "tw-client".into(),
        google_id: "g-client".into(),
        google_secret: "g-secret".into(),
        kick_id: "k-client".into(),
        kick_secret: "k-secret".into(),
    }
}

#[test]
fn a_device_code_is_asked_for_until_approved() {
    let asks = Arc::new(AtomicUsize::new(0));
    let n = asks.clone();
    let mock = Mock::start(move |seen| match seen.path() {
        "/oauth2/device" => (
            200,
            json!({"device_code": "dev", "user_code": "ABCD-EFGH", "expires_in": 1800,
                "interval": 1, "verification_uri": "https://www.twitch.tv/activate?device-code=ABCD"}),
        ),
        "/oauth2/token" => match n.fetch_add(1, Ordering::SeqCst) {
            0 => (400, json!({"status": 400, "message": "authorization_pending"})),
            _ => (
                200,
                json!({"access_token": "acc", "refresh_token": "ref", "expires_in": 14000,
                    "scope": ["user:read:chat"], "token_type": "bearer"}),
            ),
        },
        _ => (404, json!({})),
    });
    let http = Http::new().unwrap();
    let code = device::begin(
        &http,
        &format!("{}/oauth2/device", mock.url),
        "tw-client",
        "user:read:chat user:write:chat",
    )
    .unwrap();
    assert_eq!(code.user_code, "ABCD-EFGH");
    assert!(code.page.starts_with("https://www.twitch.tv/activate"));
    let tokens = device::wait(
        &http,
        &format!("{}/oauth2/token", mock.url),
        "tw-client",
        "user:read:chat user:write:chat",
        &code,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(tokens.access, "acc");
    assert_eq!(tokens.refresh.as_deref(), Some("ref"));

    let seen = mock.seen();
    assert_eq!(seen[0].field("client_id").as_deref(), Some("tw-client"));
    assert_eq!(
        seen[0].field("scopes").as_deref(),
        Some("user:read:chat user:write:chat")
    );
    assert_eq!(seen[1].field("device_code").as_deref(), Some("dev"));
    assert_eq!(
        seen[1].field("grant_type").as_deref(),
        Some("urn:ietf:params:oauth:grant-type:device_code")
    );
    assert_eq!(asks.load(Ordering::SeqCst), 2);
}

#[test]
fn a_device_sign_in_can_be_declined_or_cancelled() {
    let mock = Mock::start(|seen| match seen.path() {
        "/oauth2/device" => (
            200,
            json!({"device_code": "dev", "user_code": "A", "interval": 1,
                "verification_uri": "https://www.twitch.tv/activate"}),
        ),
        _ => (400, json!({"status": 400, "message": "access_denied"})),
    });
    let http = Http::new().unwrap();
    let code = device::begin(&http, &format!("{}/oauth2/device", mock.url), "c", "s").unwrap();
    let token_url = format!("{}/oauth2/token", mock.url);
    let error =
        device::wait(&http, &token_url, "c", "s", &code, &AtomicBool::new(false)).unwrap_err();
    assert!(error.to_string().contains("declined"), "{error}");
    let error =
        device::wait(&http, &token_url, "c", "s", &code, &AtomicBool::new(true)).unwrap_err();
    assert!(error.to_string().contains("cancelled"), "{error}");

    // A sign-in page that is not https is not shown to anyone.
    let bad = Mock::start(|_| {
        (
            200,
            json!({"device_code": "d", "user_code": "A", "verification_uri": "http://evil.example"}),
        )
    });
    assert!(device::begin(&http, &format!("{}/oauth2/device", bad.url), "c", "s").is_err());
}

#[test]
fn a_browser_sign_in_trades_its_code_with_the_verifier() {
    let mock = Mock::start(|seen| match seen.path() {
        "/token" => (
            200,
            json!({"access_token": "acc", "refresh_token": "ref", "expires_in": 3599}),
        ),
        _ => (404, json!({})),
    });
    let flow = loopback::Flow {
        authorize_url: "https://accounts.example/o/oauth2/v2/auth".into(),
        token_url: format!("{}/token", mock.url),
        client_id: "g-client".into(),
        client_secret: "g-secret".into(),
        scopes: "scope".into(),
        host: "127.0.0.1",
        port: 0,
        path: "/",
        extra: vec![],
    };
    let waiting = loopback::begin(&flow).unwrap();
    let query = http::fields(waiting.page.split_once('?').unwrap().1);
    let get = |k: &str| query.iter().find(|(key, _)| key == k).unwrap().1.clone();
    let (state, redirect, challenge) = (get("state"), get("redirect_uri"), get("code_challenge"));
    let port: u16 = redirect
        .rsplit(':')
        .next()
        .unwrap()
        .trim_end_matches('/')
        .parse()
        .unwrap();
    let browser = thread::spawn(move || {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(format!("GET /?state={state}&code=the-code HTTP/1.1\r\n\r\n").as_bytes())
            .unwrap();
        let mut page = String::new();
        let _ = s.read_to_string(&mut page);
        page
    });
    let http = Http::new().unwrap();
    let tokens = waiting.finish(&http, &flow, &AtomicBool::new(false)).unwrap();
    assert_eq!(tokens.access, "acc");
    assert!(browser.join().unwrap().contains("You are signed in"));

    let seen = mock.seen();
    let trade = &seen[0];
    assert_eq!(trade.field("grant_type").as_deref(), Some("authorization_code"));
    assert_eq!(trade.field("code").as_deref(), Some("the-code"));
    assert_eq!(trade.field("redirect_uri"), Some(redirect));
    assert_eq!(trade.field("client_secret").as_deref(), Some("g-secret"));
    let verifier = trade.field("code_verifier").unwrap();
    assert_eq!(crate::oauth::pkce::challenge(&verifier), challenge);
}

/// Secrets that record each write, to see what was on disk when.
#[derive(Default)]
struct Watched {
    inner: MemorySecrets,
    writes: Mutex<Vec<String>>,
}

impl Secrets for Watched {
    fn read(&self, name: &str) -> Option<String> {
        self.inner.read(name)
    }
    fn write(&self, name: &str, value: &str) -> anyhow::Result<()> {
        self.writes.lock().unwrap().push(value.to_string());
        self.inner.write(name, value)
    }
    fn delete(&self, name: &str) {
        self.inner.delete(name)
    }
}

fn tokens(access: &str, refresh: &str, seconds: u64) -> Tokens {
    Tokens::read(&json!({"access_token": access, "refresh_token": refresh, "expires_in": seconds}))
        .unwrap()
}

#[test]
fn an_account_renews_itself_and_keeps_the_new_refresh_token() {
    let turn = Arc::new(AtomicUsize::new(0));
    let n = turn.clone();
    let mock = Mock::start(move |seen| {
        let turn = n.fetch_add(1, Ordering::SeqCst) + 1;
        // Twitch's way: each refresh token works once.
        if seen.field("refresh_token") != Some(format!("ref{turn}")) {
            return (400, json!({"status": 400, "message": "Invalid refresh token"}));
        }
        (
            200,
            json!({"access_token": format!("acc{}", turn + 1),
                "refresh_token": format!("ref{}", turn + 1), "expires_in": 14000}),
        )
    });
    let hosts = Hosts {
        twitch_id: mock.url.clone(),
        ..Hosts::default()
    };
    let (http, clients) = (Http::new().unwrap(), clients());
    let secrets = Arc::new(Watched::default());
    let account = Account::open(Service::Twitch, secrets.clone());
    assert!(account.who().is_none());
    assert!(matches!(
        account.access(&http, &hosts, &clients),
        Err(AccessError::SignedOut)
    ));

    // Signed in with a token that is about to run out: the first use renews it.
    account.adopt(tokens("acc1", "ref1", 60), who()).unwrap();
    assert_eq!(account.who(), Some(who()));
    assert_eq!(account.access(&http, &hosts, &clients).unwrap(), "acc2");
    // And a good one is not renewed again.
    assert_eq!(account.access(&http, &hosts, &clients).unwrap(), "acc2");
    assert_eq!(mock.count("/oauth2/token"), 1);
    let sent = &mock.seen()[0];
    assert_eq!(sent.field("grant_type").as_deref(), Some("refresh_token"));
    assert_eq!(sent.field("client_id").as_deref(), Some("tw-client"));
    assert_eq!(sent.field("client_secret"), None);
    assert!(secrets.writes.lock().unwrap().last().unwrap().contains("ref2"));

    // The service says 401 to the token: the next use gets another.
    account.expire("acc2");
    assert_eq!(account.access(&http, &hosts, &clients).unwrap(), "acc3");

    // A new run of the app finds the account and the newest refresh token.
    let again = Account::open(Service::Twitch, secrets.clone());
    assert_eq!(again.who(), Some(who()));
    assert_eq!(again.access(&http, &hosts, &clients).unwrap(), "acc4");

    // The first account still holds ref3, which is spent: the service refuses it, and
    // that signs it out rather than leaving it asking for ever.
    account.expire("acc3");
    assert!(matches!(
        account.access(&http, &hosts, &clients),
        Err(AccessError::SignedOut)
    ));
    assert!(account.who().is_none());
    assert!(secrets.read("twitch").is_none());
}

#[test]
fn a_service_that_is_down_does_not_sign_anyone_out() {
    let mock = Mock::start(|_| (503, json!({"message": "try later"})));
    let hosts = Hosts {
        google_token: mock.url.clone(),
        ..Hosts::default()
    };
    let (http, clients) = (Http::new().unwrap(), clients());
    let secrets = Arc::new(MemorySecrets::default());
    let account = Account::open(Service::Youtube, secrets.clone());
    account.adopt(tokens("acc", "ref", 1), who()).unwrap();
    assert!(matches!(
        account.access(&http, &hosts, &clients),
        Err(AccessError::Failed(_))
    ));
    assert!(account.who().is_some());
    assert!(secrets.read("youtube").is_some());
    // Google's app has a secret, and it goes with the refresh.
    assert_eq!(mock.seen()[0].field("client_secret").as_deref(), Some("g-secret"));

    // Unreachable altogether: the same.
    let nowhere = Hosts {
        google_token: "http://127.0.0.1:9".into(),
        ..Hosts::default()
    };
    assert!(matches!(
        account.access(&http, &nowhere, &clients),
        Err(AccessError::Failed(_))
    ));
    assert!(account.who().is_some());
}

#[test]
fn renewals_do_not_race() {
    let mock = Mock::start(|seen| {
        thread::sleep(Duration::from_millis(100));
        if seen.field("refresh_token").as_deref() != Some("ref1") {
            return (400, json!({"message": "Invalid refresh token"}));
        }
        (
            200,
            json!({"access_token": "acc2", "refresh_token": "ref2", "expires_in": 14000}),
        )
    });
    let hosts = Arc::new(Hosts {
        twitch_id: mock.url.clone(),
        ..Hosts::default()
    });
    let account = Arc::new(Account::open(
        Service::Twitch,
        Arc::new(MemorySecrets::default()),
    ));
    account.adopt(tokens("acc1", "ref1", 1), who()).unwrap();
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (account, hosts) = (account.clone(), hosts.clone());
            thread::spawn(move || {
                account
                    .access(&Http::new().unwrap(), &hosts, &clients())
                    .unwrap()
            })
        })
        .collect();
    for t in threads {
        assert_eq!(t.join().unwrap(), "acc2");
    }
    assert_eq!(mock.count("/oauth2/token"), 1);
}

#[test]
fn signing_out_hands_back_the_token_to_revoke() {
    let secrets = Arc::new(MemorySecrets::default());
    let account = Account::open(Service::Kick, secrets.clone());
    account.adopt(tokens("acc", "ref", 3600), who()).unwrap();
    assert_eq!(account.forget().as_deref(), Some("ref"));
    assert!(account.who().is_none());
    assert!(secrets.read("kick").is_none());
    assert_eq!(account.forget(), None);
    // A sign-in that gives no refresh token cannot be kept.
    let once = Tokens::read(&json!({"access_token": "a"})).unwrap();
    assert!(account.adopt(once, who()).is_err());
    // Something else's text under our name does not count as signed in.
    secrets.write("kick", "not json").unwrap();
    assert!(Account::open(Service::Kick, secrets).who().is_none());
}

// ---- a whole service, end to end --------------------------------------------------------

use std::net::TcpListener;

use crate::event::{Event, StreamEvent};
use crate::hub::{Hub, State};

/// A stand-in event socket: does the WebSocket handshake, then hands the stream to
/// `then`. Gives back its `ws://` address.
fn socket(then: impl FnOnce(TcpStream) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut head = Vec::new();
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let mut b = [0u8; 1024];
            let n = s.read(&mut b).unwrap();
            head.extend_from_slice(&b[..n]);
        }
        let head = String::from_utf8(head).unwrap();
        let key = head
            .lines()
            .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
            .unwrap();
        let accept = aw_turn::crypto::base64(&aw_turn::crypto::sha1(
            format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        ));
        s.write_all(
            format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
        then(s);
    });
    format!("ws://127.0.0.1:{port}/ws")
}

/// A text frame from the server.
fn say(s: &mut TcpStream, value: serde_json::Value) {
    let text = value.to_string();
    let mut frame = vec![0x81];
    if text.len() < 126 {
        frame.push(text.len() as u8);
    } else {
        frame.push(126);
        frame.extend_from_slice(&(text.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(text.as_bytes());
    s.write_all(&frame).unwrap();
}

/// Waits for an event that `want` takes.
fn expect(
    reader: &std::sync::mpsc::Receiver<StreamEvent>,
    want: impl Fn(&StreamEvent) -> bool,
) -> StreamEvent {
    let until = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        let event = reader.recv_timeout(left).expect("the event did not come");
        if want(&event) {
            return event;
        }
    }
}

fn wait_for(hub: &Hub, service: Service, state: State) {
    for _ in 0..100 {
        if hub.status(service).state == state {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("{:?} never became {state:?}: {:?}", service, hub.status(service));
}

#[test]
fn twitch_from_sign_in_to_chat_and_back() {
    let api = Mock::start(|seen| match seen.path() {
        "/oauth2/device" => (
            200,
            json!({"device_code": "dev", "user_code": "WXYZ", "interval": 1,
                "verification_uri": "https://www.twitch.tv/activate"}),
        ),
        "/oauth2/token" => (
            200,
            json!({"access_token": "acc", "refresh_token": "ref", "expires_in": 14000}),
        ),
        "/oauth2/revoke" => (200, json!({})),
        "/helix/users" => (
            200,
            json!({"data": [{"id": "100", "login": "chris", "display_name": "Chris"}]}),
        ),
        "/helix/chat/badges/global" => (
            200,
            json!({"data": [{"set_id": "moderator", "versions": [{"id": "1",
                "image_url_2x": "https://static-cdn.jtvnw.net/badges/v1/mod/2"}]}]}),
        ),
        "/helix/chat/badges" => (200, json!({"data": []})),
        // The sign-in has no leave to see followers: that kind alone is refused.
        "/helix/eventsub/subscriptions" => match seen.json()["type"].as_str() {
            Some("channel.follow") => (
                403,
                json!({"message": "subscription missing proper authorization"}),
            ),
            _ => (202, json!({"data": [{}]})),
        },
        "/helix/chat/messages" => (
            200,
            json!({"data": [{"message_id": "sent-1", "is_sent": true, "drop_reason": null}]}),
        ),
        "/helix/streams/key" => (200, json!({"data": [{"stream_key": "live_100_secret"}]})),
        "/helix/subscriptions" => (200, json!({"data": [], "total": 13, "points": 13})),
        "/helix/streams" => (200, json!({"data": [{"user_id": "100", "type": "live", "viewer_count": 240}]})),
        _ => (404, json!({})),
    });
    let events = socket(|mut s| {
        say(
            &mut s,
            json!({"metadata": {"message_id": "w", "message_type": "session_welcome"},
                "payload": {"session": {"id": "sess-1", "status": "connected",
                    "keepalive_timeout_seconds": 30}}}),
        );
        thread::sleep(Duration::from_millis(600));
        let chat = json!({"metadata": {"message_id": "n1", "message_type": "notification",
                "subscription_type": "channel.chat.message"},
            "payload": {"event": {"chatter_user_id": "7", "chatter_user_name": "Ada",
                "message_id": "m1", "color": "#FF0000",
                "message": {"text": "!hype", "fragments": [{"type": "text", "text": "!hype"}]},
                "badges": [{"set_id": "moderator", "id": "1", "info": ""}]}}});
        // Twice, as Twitch sometimes does: it must come out once.
        say(&mut s, chat.clone());
        say(&mut s, chat);
        say(
            &mut s,
            json!({"metadata": {"message_id": "n2", "message_type": "notification",
                    "subscription_type": "channel.cheer"},
                "payload": {"event": {"user_name": "Bo", "bits": 250, "message": "cheer250"}}}),
        );
        thread::sleep(Duration::from_secs(5));
    });
    let hosts = Hosts {
        twitch_id: api.url.clone(),
        twitch_api: api.url.clone(),
        twitch_events: events,
        ..Hosts::default()
    };
    let secrets = Arc::new(MemorySecrets::default());
    let hub = Hub::new(hosts, clients(), secrets.clone());
    let changes = Arc::new(Mutex::new(Vec::new()));
    let log = changes.clone();
    hub.watch(move |status| log.lock().unwrap().push(status.state));

    // Signed out: nothing starts, nothing sends.
    hub.start();
    assert!(!hub.reading());
    assert!(hub.send_chat(Service::Twitch, "hi").is_err());
    assert!(
        hub.ingest(Service::Twitch)
            .unwrap_err()
            .to_string()
            .contains("Sign in to Twitch")
    );

    let code = hub.twitch_code().unwrap();
    assert_eq!(code.user_code, "WXYZ");
    let who = hub.twitch_finish(&code, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        (who.id.as_str(), who.name.as_str(), who.handle.as_str()),
        ("100", "Chris", "chris")
    );
    assert!(secrets.read("twitch").unwrap().contains("ref"));
    assert_eq!(hub.status(Service::Twitch).who, Some(who));

    let reader = hub.subscribe();
    hub.start();
    wait_for(&hub, Service::Twitch, State::Connected);
    assert!(hub.status(Service::Twitch).note.contains("Some events"));

    let chat = expect(&reader, |e| matches!(e.event, Event::Chat { .. }));
    let Event::Chat { author, text, .. } = &chat.event else {
        unreachable!()
    };
    assert_eq!((author.name.as_str(), text.as_str()), ("Ada", "!hype"));
    assert!(author.roles.moderator);
    assert_eq!(author.badges.len(), 1);
    assert!(!chat.own);
    // The next thing is the cheer: the repeated chat message was dropped.
    let next = reader.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(next.event, Event::Money { micros: 250_000_000, .. }),
        "{next:?}"
    );

    // Every kind was asked for, on the session the welcome named, as this account.
    let asked: Vec<_> = api
        .seen()
        .into_iter()
        .filter(|s| s.path() == "/helix/eventsub/subscriptions")
        .collect();
    assert_eq!(asked.len(), 7);
    assert!(asked.iter().all(|s| s.method == "POST"
        && s.json()["transport"]["session_id"] == "sess-1"
        && s.header("authorization") == Some("Bearer acc")
        && s.header("client-id") == Some("tw-client")));
    let chat_ask = asked
        .iter()
        .find(|s| s.json()["type"] == "channel.chat.message")
        .unwrap();
    assert_eq!(
        chat_ask.json()["condition"],
        json!({"broadcaster_user_id": "100", "user_id": "100"})
    );

    // Sending: it goes out as the streamer, and comes back marked as the app's own.
    hub.send_chat(Service::Twitch, "  Hype is\non! ").unwrap();
    let sent = api
        .seen()
        .into_iter()
        .find(|s| s.path() == "/helix/chat/messages")
        .unwrap();
    assert_eq!(
        sent.json(),
        json!({"broadcaster_id": "100", "sender_id": "100", "message": "Hype is on!"})
    );
    let own = expect(&reader, |e| e.own);
    assert!(
        matches!(&own.event, Event::Chat { id, text, .. } if id == "sent-1" && text == "Hype is on!")
    );
    // The same words again straight away are held back here, before Twitch drops them.
    let held = hub.send_chat(Service::Twitch, "Hype is on!").unwrap_err();
    assert!(held.to_string().contains("a moment ago"), "{held}");

    assert_eq!(
        hub.ingest(Service::Twitch).unwrap(),
        (
            "rtmp://live.twitch.tv/app".to_string(),
            "live_100_secret".to_string()
        )
    );
    assert_eq!(hub.subscribers(Service::Twitch).unwrap(), Some(13));
    assert_eq!(hub.viewers(Service::Twitch).unwrap(), Some(240));

    hub.sign_out(Service::Twitch);
    assert!(!hub.reading());
    assert!(secrets.read("twitch").is_none());
    assert_eq!(hub.status(Service::Twitch).state, State::Off);
    assert_eq!(api.count("/oauth2/revoke"), 1);
    let states = changes.lock().unwrap().clone();
    assert!(states.contains(&State::Connecting) && states.contains(&State::Connected));
}
