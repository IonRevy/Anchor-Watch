//! Kick: sign-in, sending, the stream key and the subscriber count over its official
//! API; reading chat and events from the public chat socket its own site uses.
//!
//! Kick's official events are web hooks, which need a web server the internet can
//! reach, and this app has none. The public socket (Pusher) is not a documented
//! interface: its event names here are what the site sends today, and Kick may change
//! them without a word. When reading stops working, sending and streaming still do, and
//! the status says so.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use aw_transport::ws::{Message, Read1, WebSocket};
use serde_json::{Value, json};

use crate::account::Who;
use crate::event::{Author, Event, Fragment, Image, plain};
use crate::http::{Http, encode};
use crate::hub::{Hub, Link, State, Stay, send as request, text};
use crate::Service;

const CONNECT: Duration = Duration::from_secs(10);
/// A ping is sent after this long without a word from the socket; Pusher drops a
/// connection it has not heard from in two minutes.
const QUIET: Duration = Duration::from_secs(60);

/// Whose token this is: the account's channel.
pub(crate) fn who(http: &Http, hub: &Arc<Hub>, access: &str) -> Result<Who> {
    let url = format!("{}/public/v1/channels", hub.hosts.kick_api);
    let reply = request(http, Service::Kick, &hub.clients, access, "GET", &url, None)?;
    if !reply.ok() {
        bail!("Kick did not say whose account this is: {}", reply.reason());
    }
    let v = reply.json()?;
    let id = text(&v, "/data/0/broadcaster_user_id");
    let slug = text(&v, "/data/0/slug");
    if id.is_empty() || slug.is_empty() {
        bail!("Kick did not say whose account this is");
    }
    // The name as the person writes it; the slug is its lower-case form.
    let url = format!("{}/public/v1/users", hub.hosts.kick_api);
    let name = request(http, Service::Kick, &hub.clients, access, "GET", &url, None)
        .ok()
        .filter(|r| r.ok())
        .and_then(|r| r.json().ok())
        .map(|v| text(&v, "/data/0/name"))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| slug.clone());
    Ok(Who {
        id,
        name,
        handle: slug,
    })
}

fn channel(link: &Link) -> Result<Value> {
    let url = format!("{}/public/v1/channels", link.hub.hosts.kick_api);
    let v = link.ask("GET", &url, None, "read the channel")?;
    v.pointer("/data/0").cloned().context("Kick gave no channel")
}

/// Sends a chat message as the account; gives back its ID.
pub(crate) fn send(link: &Link, who: &Who, message: &str) -> Result<String> {
    let url = format!("{}/public/v1/chat", link.hub.hosts.kick_api);
    let id: Value = who.id.parse::<u64>().map(Value::from).unwrap_or(Value::Null);
    let body = json!({"content": message, "type": "user", "broadcaster_user_id": id});
    let v = link.ask("POST", &url, Some(&body), "send the message")?;
    if v.pointer("/data/is_sent").and_then(Value::as_bool) == Some(false) {
        bail!("Kick did not take the message");
    }
    Ok(text(&v, "/data/message_id"))
}

pub(crate) fn ingest(link: &Link) -> Result<(String, String)> {
    let c = channel(link)?;
    let (address, key) = (text(&c, "/stream/url"), text(&c, "/stream/key"));
    if address.is_empty() || key.is_empty() {
        bail!("Kick gave no stream key. Sign out of Kick and in again to let the app read it.");
    }
    Ok((address, key))
}

pub(crate) fn subscribers(link: &Link) -> Result<Option<u64>> {
    Ok(channel(link)?
        .get("active_subscribers_count")
        .and_then(Value::as_u64))
}

/// How many are watching the channel's stream now; None while it is not live.
pub(crate) fn viewers(link: &Link, who: &Who) -> Result<Option<u64>> {
    let url = format!(
        "{}/public/v1/livestreams?broadcaster_user_id={}",
        link.hub.hosts.kick_api,
        encode(&who.id)
    );
    let v = link.ask("GET", &url, None, "count the viewers")?;
    Ok(v.pointer("/data/0/viewer_count").and_then(Value::as_u64))
}

/// The chat room's number for a channel, from the site's own (undocumented) channel
/// page data. Kick's guard against scripts often answers 403 here.
fn room(link: &Link, who: &Who) -> Result<u64> {
    if let Some(room) = link.hub.kick_room() {
        return Ok(room);
    }
    let url = format!(
        "{}/api/v2/channels/{}",
        link.hub.hosts.kick_site,
        encode(&who.handle)
    );
    let found = link
        .http
        .get(&url, &[("Accept", "application/json")])
        .ok()
        .filter(|r| r.ok())
        .and_then(|r| r.json().ok())
        .and_then(|v| v.pointer("/chatroom/id").and_then(Value::as_u64));
    match found {
        Some(room) => {
            link.hub.set_kick_room(Some(room));
            Ok(room)
        }
        None => Err(Stay {
            state: State::Failed,
            note: "Kick did not give your chat room's number, so chat cannot be read. Type the \
                   chat room ID below; sending and streaming work without it."
                .into(),
            again: Duration::from_secs(30),
        }
        .into()),
    }
}

/// Reads the chat room's socket until it breaks or `stop` is set.
pub(crate) fn read(link: &Link, stop: &AtomicBool) -> Result<()> {
    let who = link
        .hub
        .account(Service::Kick)
        .who()
        .context("not signed in to Kick")?;
    let room = room(link, &who)?;
    let mut ws = WebSocket::connect(&link.hub.hosts.kick_events, CONNECT)?;
    let mut heard = Instant::now();
    let mut pinged = false;
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = ws.close();
            return Ok(());
        }
        // The room in use changed (typed in by hand): start over with it.
        if link.hub.kick_room() != Some(room) {
            let _ = ws.close();
            return Ok(());
        }
        let message = match ws.read(Duration::from_millis(500))? {
            Read1::Nothing => {
                if heard.elapsed() > QUIET && !pinged {
                    ws.send_text(r#"{"event":"pusher:ping","data":{}}"#)?;
                    pinged = true;
                }
                if heard.elapsed() > QUIET + Duration::from_secs(30) {
                    bail!("Kick's chat went quiet");
                }
                continue;
            }
            Read1::Closed { code, .. } => bail!(
                "Kick's chat closed the connection{}",
                code.map(|c| format!(" ({c})")).unwrap_or_default()
            ),
            Read1::Message(Message::Text(t)) => t,
            Read1::Message(Message::Binary(_)) => continue,
        };
        heard = Instant::now();
        pinged = false;
        let Ok(v) = serde_json::from_str::<Value>(&message) else {
            continue;
        };
        // Pusher wraps each event's own JSON in a string.
        let data = match v.get("data") {
            Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
            Some(other) => other.clone(),
            None => Value::Null,
        };
        match text(&v, "/event").as_str() {
            "pusher:connection_established" => {
                for name in [format!("chatrooms.{room}.v2"), format!("chatrooms.{room}")] {
                    ws.send_text(
                        &json!({"event": "pusher:subscribe", "data": {"auth": "", "channel": name}})
                            .to_string(),
                    )?;
                }
            }
            "pusher_internal:subscription_succeeded" | "pusher:subscription_succeeded" => {
                link.set(State::Connected, "");
            }
            "pusher:ping" => ws.send_text(r#"{"event":"pusher:pong","data":{}}"#)?,
            "pusher:error" => {
                let code = data.get("code").and_then(Value::as_u64).unwrap_or(0);
                // 4000 to 4099: do not come back the same way.
                if (4000..4100).contains(&code) {
                    return Err(Stay {
                        state: State::Failed,
                        note: "Kick's chat no longer takes this app's way of reading it. \
                               Sending and streaming still work."
                            .into(),
                        again: Duration::from_secs(600),
                    }
                    .into());
                }
                bail!("Kick's chat refused the connection ({code})");
            }
            name => {
                if let Some(event) = event(name, &data, &who) {
                    link.publish(event);
                }
            }
        }
    }
}

/// `[emote:37226:KEKW]` in a message's text becomes the picture.
fn fragments(content: &str) -> Vec<Fragment> {
    let mut out = Vec::new();
    let mut rest = content;
    let push_text = |out: &mut Vec<Fragment>, t: &str| {
        if t.is_empty() {
            return;
        }
        if let Some(Fragment::Text { text }) = out.last_mut() {
            text.push_str(t);
        } else {
            out.push(Fragment::Text { text: t.to_string() });
        }
    };
    while let Some(start) = rest.find("[emote:") {
        let after = &rest[start + 7..];
        let parsed = after.find(']').and_then(|end| {
            let (id, name) = after[..end].split_once(':')?;
            (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && !name.is_empty())
                .then_some((id, name, end))
        });
        match parsed {
            Some((id, name, end)) => {
                push_text(&mut out, &rest[..start]);
                out.push(Fragment::Emote {
                    name: name.to_string(),
                    image: Image {
                        url: format!("https://files.kick.com/emotes/{id}/fullsize"),
                        animated: false,
                    },
                });
                rest = &after[end + 1..];
            }
            None => {
                push_text(&mut out, &rest[..start + 7]);
                rest = after;
            }
        }
    }
    push_text(&mut out, rest);
    out
}

fn sender(data: &Value, who: &Who) -> Author {
    let s = data.get("sender").cloned().unwrap_or(Value::Null);
    let mut author = Author {
        id: text(&s, "/id"),
        name: text(&s, "/username"),
        color: Some(text(&s, "/identity/color")).filter(|c| c.len() == 7 && c.starts_with('#')),
        ..Author::default()
    };
    for badge in s
        .pointer("/identity/badges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match text(badge, "/type").as_str() {
            "broadcaster" => author.roles.broadcaster = true,
            "moderator" => author.roles.moderator = true,
            "vip" | "og" => author.roles.vip = true,
            "subscriber" | "founder" | "sub_gifter" => {
                author.roles.subscriber |= text(badge, "/type") != "sub_gifter"
            }
            _ => {}
        }
    }
    if !author.id.is_empty() && author.id == who.id {
        author.roles.broadcaster = true;
    }
    author
}

/// One socket event as an event; `None` for what the app has no use for. The event
/// names carry PHP's backslashes, and have been seen with and without the `App\Events\`
/// front: only the last part is looked at.
fn event(name: &str, data: &Value, who: &Who) -> Option<Event> {
    let short = name.rsplit('\\').next().unwrap_or(name);
    Some(match short {
        "ChatMessageEvent" => {
            let content = text(data, "/content");
            // Kick's own bot lines and deleted placeholders have types of their own.
            let kind = text(data, "/type");
            if !(kind.is_empty() || kind == "message" || kind == "reply") {
                return None;
            }
            let fragments = fragments(&content);
            if fragments.is_empty() {
                return None;
            }
            Event::Chat {
                id: text(data, "/id"),
                author: sender(data, who),
                text: plain(&fragments),
                fragments,
            }
        }
        "SubscriptionEvent" => {
            let mut author = Author::named(text(data, "/username"));
            if author.name.is_empty() {
                return None;
            }
            author.roles.subscriber = true;
            Event::Sub {
                author,
                tier: String::new(),
                months: data.get("months").and_then(Value::as_u64).unwrap_or(1).max(1) as u32,
                gifted_by: None,
                text: String::new(),
            }
        }
        "GiftedSubscriptionsEvent" => {
            let count = data
                .get("gifted_usernames")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0) as u32;
            if count == 0 {
                return None;
            }
            let name = text(data, "/gifter_username");
            Event::GiftSubs {
                author: Author::named(if name.is_empty() { "Anonymous".to_string() } else { name }),
                count,
                tier: String::new(),
            }
        }
        "KicksGifted" => {
            let amount = data
                .pointer("/gift/amount")
                .or_else(|| data.get("amount"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if amount <= 0 {
                return None;
            }
            let name = Some(text(data, "/sender/username"))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Anonymous".into());
            Event::Money {
                author: Author::named(name),
                unit: "KICKS".into(),
                micros: amount.saturating_mul(1_000_000),
                text: text(data, "/message"),
            }
        }
        "StreamHostEvent" | "StreamHostedEvent" => {
            let from = Some(text(data, "/host_username"))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| text(data, "/user/username"));
            if from.is_empty() {
                return None;
            }
            Event::Raid {
                from,
                viewers: data.get("number_viewers").and_then(Value::as_u64).unwrap_or(0) as u32,
            }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn streamer() -> Who {
        Who {
            id: "100".into(),
            name: "Chris".into(),
            handle: "chris".into(),
        }
    }

    #[test]
    fn emotes_in_text_become_pictures() {
        assert_eq!(
            fragments("gg [emote:37226:KEKW] wp[emote:1:a][emote:x:bad] [emote:"),
            vec![
                Fragment::Text { text: "gg ".into() },
                Fragment::Emote {
                    name: "KEKW".into(),
                    image: Image {
                        url: "https://files.kick.com/emotes/37226/fullsize".into(),
                        animated: false
                    }
                },
                Fragment::Text { text: " wp".into() },
                Fragment::Emote {
                    name: "a".into(),
                    image: Image {
                        url: "https://files.kick.com/emotes/1/fullsize".into(),
                        animated: false
                    }
                },
                Fragment::Text { text: "[emote:x:bad] [emote:".into() },
            ]
        );
        assert_eq!(fragments(""), vec![]);
        assert_eq!(plain(&fragments("a [emote:5:Pog] b")), "a Pog b");
    }

    #[test]
    fn chat_and_events_are_read() {
        let chat = json!({"id": "f1", "chatroom_id": 9, "content": "!hype [emote:37226:KEKW]",
            "type": "message", "created_at": "2026-01-01T00:00:00+00:00",
            "sender": {"id": 55, "username": "Ada", "slug": "ada",
                "identity": {"color": "#75FD46", "badges": [
                    {"type": "moderator", "text": "Moderator"},
                    {"type": "subscriber", "text": "Subscriber", "count": 3}]}}});
        let Some(Event::Chat { id, author, text, fragments }) =
            event("App\\Events\\ChatMessageEvent", &chat, &streamer())
        else {
            panic!();
        };
        assert_eq!((id.as_str(), text.as_str()), ("f1", "!hype KEKW"));
        assert_eq!(fragments.len(), 2);
        assert_eq!((author.id.as_str(), author.name.as_str()), ("55", "Ada"));
        assert_eq!(author.color.as_deref(), Some("#75FD46"));
        assert!(author.roles.moderator && author.roles.subscriber && !author.roles.broadcaster);

        // The streamer by ID, badge or no badge; and the name without its front part.
        let own = json!({"id": "f2", "content": "hi", "type": "message",
            "sender": {"id": 100, "username": "Chris", "identity": {"color": "", "badges": []}}});
        let Some(Event::Chat { author, .. }) = event("ChatMessageEvent", &own, &streamer()) else {
            panic!();
        };
        assert!(author.roles.broadcaster);
        assert_eq!(author.color, None);

        assert!(matches!(
            event("App\\Events\\SubscriptionEvent", &json!({"chatroom_id": 9, "username": "Bo", "months": 4}), &streamer()),
            Some(Event::Sub { months: 4, .. })
        ));
        assert!(matches!(
            event("App\\Events\\GiftedSubscriptionsEvent",
                &json!({"chatroom_id": 9, "gifted_usernames": ["a", "b", "c"], "gifter_username": "Cy"}), &streamer()),
            Some(Event::GiftSubs { count: 3, .. })
        ));
        assert_eq!(
            event("KicksGifted", &json!({"sender": {"username": "Di"}, "gift": {"amount": 500, "name": "Rocket"}, "message": "lets go"}), &streamer()),
            Some(Event::Money { author: Author::named("Di"), unit: "KICKS".into(), micros: 500_000_000, text: "lets go".into() })
        );
        assert_eq!(
            event("App\\Events\\StreamHostEvent", &json!({"host_username": "Eve", "number_viewers": 42}), &streamer()),
            Some(Event::Raid { from: "Eve".into(), viewers: 42 })
        );
        // What is not understood is left alone, and nothing panics on nonsense.
        for name in ["ChatMessageEvent", "SubscriptionEvent", "GiftedSubscriptionsEvent", "KicksGifted", "StreamHostEvent", "App\\Events\\PinnedMessageCreatedEvent"] {
            assert_eq!(event(name, &Value::Null, &streamer()), None, "{name}");
            let _ = event(name, &json!({"content": 5, "sender": "x", "months": "y", "gift": [], "gifted_usernames": {}}), &streamer());
        }
        assert_eq!(event("ChatMessageEvent", &json!({"content": "x", "type": "bot"}), &streamer()), None);
    }
}
