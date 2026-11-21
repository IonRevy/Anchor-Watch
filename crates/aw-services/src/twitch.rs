//! Twitch: chat and events over its EventSub WebSocket, sending and the stream key over
//! its web API (Helix).
//!
//! The event socket is read-only: Twitch closes it if the app sends anything but the
//! answer to a ping. Subscriptions to event kinds are made over the web API within ten
//! seconds of the socket's welcome.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use aw_transport::ws::{Message, Read1, WebSocket};
use serde_json::{Value, json};

use crate::account::Who;
use crate::event::{Author, Event, Fragment, Image, plain};
use crate::http::{Http, encode};
use crate::hub::{Hub, Link, State, send as request, text};
use crate::Service;

/// How long Twitch may be quiet before it sends a keepalive. Asked for in the socket's
/// address; a socket quiet for longer than this and a margin is taken for dead.
const KEEPALIVE: u64 = 30;
const CONNECT: Duration = Duration::from_secs(10);
/// Where every Twitch channel streams to. Twitch picks the nearest server itself.
const INGEST: &str = "rtmp://live.twitch.tv/app";

/// Whose token this is.
pub(crate) fn who(http: &Http, hub: &Arc<Hub>, access: &str) -> Result<Who> {
    let url = format!("{}/helix/users", hub.hosts.twitch_api);
    let reply = request(http, Service::Twitch, &hub.clients, access, "GET", &url, None)?;
    if !reply.ok() {
        bail!("Twitch did not say whose account this is: {}", reply.reason());
    }
    let v = reply.json()?;
    let id = text(&v, "/data/0/id");
    if id.is_empty() {
        bail!("Twitch did not say whose account this is");
    }
    let login = text(&v, "/data/0/login");
    let name = Some(text(&v, "/data/0/display_name"))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| login.clone());
    Ok(Who {
        id,
        name,
        handle: login,
    })
}

/// Sends a chat message; gives back its ID.
pub(crate) fn send(link: &Link, who: &Who, message: &str) -> Result<String> {
    let url = format!("{}/helix/chat/messages", link.hub.hosts.twitch_api);
    let body = json!({"broadcaster_id": who.id, "sender_id": who.id, "message": message});
    let v = link.ask("POST", &url, Some(&body), "send the message")?;
    if v.pointer("/data/0/is_sent").and_then(Value::as_bool) != Some(true) {
        let why = text(&v, "/data/0/drop_reason/message");
        bail!(
            "Twitch did not take the message{}",
            if why.is_empty() { String::new() } else { format!(": {why}") }
        );
    }
    Ok(text(&v, "/data/0/message_id"))
}

pub(crate) fn ingest(link: &Link, who: &Who) -> Result<(String, String)> {
    let url = format!(
        "{}/helix/streams/key?broadcaster_id={}",
        link.hub.hosts.twitch_api,
        encode(&who.id)
    );
    let v = link.ask("GET", &url, None, "give the stream key")?;
    let key = text(&v, "/data/0/stream_key");
    if key.is_empty() {
        bail!("Twitch gave no stream key");
    }
    Ok((INGEST.to_string(), key))
}

pub(crate) fn subscribers(link: &Link, who: &Who) -> Result<u64> {
    let url = format!(
        "{}/helix/subscriptions?broadcaster_id={}&first=1",
        link.hub.hosts.twitch_api,
        encode(&who.id)
    );
    let v = link.ask("GET", &url, None, "count the subscribers")?;
    v.get("total")
        .and_then(Value::as_u64)
        .context("Twitch gave no subscriber count")
}

/// How many are watching the channel's stream now; None while it is not live.
pub(crate) fn viewers(link: &Link, who: &Who) -> Result<Option<u64>> {
    let url = format!(
        "{}/helix/streams?user_id={}",
        link.hub.hosts.twitch_api,
        encode(&who.id)
    );
    let v = link.ask("GET", &url, None, "count the viewers")?;
    Ok(v.pointer("/data/0/viewer_count").and_then(Value::as_u64))
}

/// The event kinds asked for: type, version, and which condition fields name the
/// channel. A kind Twitch refuses (a scope the sign-in does not have) is left out and
/// the rest still work.
const KINDS: [(&str, &str, &[&str]); 7] = [
    ("channel.chat.message", "1", &["broadcaster_user_id", "user_id"]),
    ("channel.subscribe", "1", &["broadcaster_user_id"]),
    ("channel.subscription.gift", "1", &["broadcaster_user_id"]),
    ("channel.subscription.message", "1", &["broadcaster_user_id"]),
    ("channel.cheer", "1", &["broadcaster_user_id"]),
    ("channel.follow", "2", &["broadcaster_user_id", "moderator_user_id"]),
    ("channel.raid", "1", &["to_broadcaster_user_id"]),
];

/// Reads the channel's events until the socket breaks or `stop` is set.
pub(crate) fn read(link: &Link, stop: &AtomicBool) -> Result<()> {
    let who = link
        .hub
        .account(Service::Twitch)
        .who()
        .context("not signed in to Twitch")?;
    let badges = badges(link, &who);
    let base = &link.hub.hosts.twitch_events;
    let mut url = format!(
        "{base}{}keepalive_timeout_seconds={KEEPALIVE}",
        if base.contains('?') { '&' } else { '?' }
    );
    let mut subscribe = true;
    let mut seen: VecDeque<String> = VecDeque::new();
    loop {
        let mut ws = WebSocket::connect(&url, CONNECT)?;
        let mut heard = Instant::now();
        let mut welcomed = false;
        // Read until Twitch asks the app to move to another address.
        let next = loop {
            if stop.load(Ordering::Relaxed) {
                let _ = ws.close();
                return Ok(());
            }
            let message = match ws.read(Duration::from_millis(500))? {
                Read1::Nothing => {
                    if heard.elapsed() > Duration::from_secs(KEEPALIVE + 15) {
                        bail!("Twitch went quiet");
                    }
                    continue;
                }
                Read1::Closed { code, reason } => bail!(
                    "Twitch closed the connection{}{}",
                    code.map(|c| format!(" ({c})")).unwrap_or_default(),
                    if reason.is_empty() { String::new() } else { format!(": {reason}") }
                ),
                Read1::Message(Message::Text(t)) => t,
                Read1::Message(Message::Binary(_)) => continue,
            };
            heard = Instant::now();
            let Ok(v) = serde_json::from_str::<Value>(&message) else {
                continue;
            };
            // Twitch may send a message twice; its ID tells.
            let id = text(&v, "/metadata/message_id");
            if !id.is_empty() {
                if seen.contains(&id) {
                    continue;
                }
                seen.push_back(id);
                if seen.len() > 200 {
                    seen.pop_front();
                }
            }
            match text(&v, "/metadata/message_type").as_str() {
                "session_welcome" => {
                    welcomed = true;
                    if subscribe {
                        let session = text(&v, "/payload/session/id");
                        let made = subscribe_all(link, &who, &session)?;
                        if !made.iter().any(|k| *k == "channel.chat.message") {
                            bail!("Twitch did not let the app read chat; sign in again");
                        }
                        let missing = KINDS.len() - made.len();
                        link.set(
                            State::Connected,
                            if missing == 0 {
                                String::new()
                            } else {
                                "Some events are not available with this sign-in.".to_string()
                            },
                        );
                    } else {
                        link.set(State::Connected, "");
                    }
                }
                "session_keepalive" => {}
                "notification" => {
                    let kind = text(&v, "/metadata/subscription_type");
                    if let Some(event) = v.pointer("/payload/event")
                        && let Some(event) = notification(&kind, event, &who, &badges)
                    {
                        link.publish(event);
                    }
                }
                "session_reconnect" => {
                    // Twitch is moving the session: the new socket keeps every
                    // subscription. The old one is let go of here and now; what Twitch
                    // sends on it in the moment between is the price of one socket at
                    // a time.
                    let to = text(&v, "/payload/session/reconnect_url");
                    // Only ever to a socket as safe as the one it came over.
                    if to.starts_with("wss://")
                        || (base.starts_with("ws://") && to.starts_with("ws://"))
                    {
                        break to;
                    }
                }
                "revocation" => {
                    let kind = text(&v, "/payload/subscription/type");
                    if kind == "channel.chat.message" {
                        bail!("Twitch took back the app's leave to read chat; sign in again");
                    }
                }
                _ => {}
            }
            if !welcomed && heard.elapsed() > CONNECT {
                bail!("Twitch did not say welcome");
            }
        };
        url = next;
        subscribe = false;
    }
}

/// Subscribes the session to every kind; gives back the ones Twitch took.
fn subscribe_all(link: &Link, who: &Who, session: &str) -> Result<Vec<&'static str>> {
    if session.is_empty() {
        bail!("Twitch's welcome had no session");
    }
    let url = format!("{}/helix/eventsub/subscriptions", link.hub.hosts.twitch_api);
    let mut made = Vec::new();
    for (kind, version, fields) in KINDS {
        let condition: serde_json::Map<String, Value> = fields
            .iter()
            .map(|f| (f.to_string(), Value::String(who.id.clone())))
            .collect();
        let body = json!({"type": kind, "version": version, "condition": condition,
            "transport": {"method": "websocket", "session_id": session}});
        let reply = link.api("POST", &url, Some(&body))?;
        if reply.ok() {
            made.push(kind);
        }
    }
    Ok(made)
}

/// Badge pictures by `set/version`: the global ones and the channel's own. Chat works
/// without them, so a failure here is not one.
fn badges(link: &Link, who: &Who) -> BTreeMap<String, String> {
    let api = &link.hub.hosts.twitch_api;
    let mut map = BTreeMap::new();
    for url in [
        format!("{api}/helix/chat/badges/global"),
        format!("{api}/helix/chat/badges?broadcaster_id={}", encode(&who.id)),
    ] {
        let Ok(v) = link.ask("GET", &url, None, "list its badges") else {
            continue;
        };
        for set in v.get("data").and_then(Value::as_array).into_iter().flatten() {
            let name = text(set, "/set_id");
            for version in set.get("versions").and_then(Value::as_array).into_iter().flatten() {
                let picture = text(version, "/image_url_2x");
                if picture.starts_with("https://") {
                    map.insert(format!("{name}/{}", text(version, "/id")), picture);
                }
            }
        }
    }
    map
}

fn emote(id: &str, animated: bool) -> Image {
    Image {
        url: format!(
            "https://static-cdn.jtvnw.net/emoticons/v2/{}/{}/dark/2.0",
            encode(id),
            if animated { "animated" } else { "static" }
        ),
        animated,
    }
}

fn person(event: &Value, prefix: &str) -> Author {
    let name = Some(text(event, &format!("/{prefix}user_name")))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| text(event, &format!("/{prefix}user_login")));
    Author {
        id: text(event, &format!("/{prefix}user_id")),
        // An anonymous cheer or gift has no name at all.
        name: if name.is_empty() { "Anonymous".into() } else { name },
        ..Author::default()
    }
}

/// One notification as an event; `None` for what the app has no use for.
fn notification(
    kind: &str,
    event: &Value,
    who: &Who,
    badges: &BTreeMap<String, String>,
) -> Option<Event> {
    Some(match kind {
        "channel.chat.message" => {
            let mut author = person(event, "chatter_");
            author.color = Some(text(event, "/color")).filter(|c| c.len() == 7 && c.starts_with('#'));
            for badge in event.get("badges").and_then(Value::as_array).into_iter().flatten() {
                let set = text(badge, "/set_id");
                match set.as_str() {
                    "broadcaster" => author.roles.broadcaster = true,
                    "moderator" | "lead_moderator" => author.roles.moderator = true,
                    "vip" => author.roles.vip = true,
                    "subscriber" | "founder" => author.roles.subscriber = true,
                    _ => {}
                }
                if let Some(url) = badges.get(&format!("{set}/{}", text(badge, "/id"))) {
                    author.badges.push(Image {
                        url: url.clone(),
                        animated: false,
                    });
                }
            }
            if author.id == who.id {
                author.roles.broadcaster = true;
            }
            let mut fragments = Vec::new();
            for f in event
                .pointer("/message/fragments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let words = text(f, "/text");
                let id = text(f, "/emote/id");
                if text(f, "/type") == "emote" && !id.is_empty() {
                    let animated = f
                        .pointer("/emote/format")
                        .and_then(Value::as_array)
                        .is_some_and(|formats| formats.iter().any(|x| x == "animated"));
                    fragments.push(Fragment::Emote {
                        name: words,
                        image: emote(&id, animated),
                    });
                } else if let Some(Fragment::Text { text: last }) = fragments.last_mut() {
                    last.push_str(&words);
                } else {
                    fragments.push(Fragment::Text { text: words });
                }
            }
            let all = Some(text(event, "/message/text"))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| plain(&fragments));
            if fragments.is_empty() {
                fragments.push(Fragment::Text { text: all.clone() });
            }
            Event::Chat {
                id: text(event, "/message_id"),
                author,
                fragments,
                text: all,
            }
        }
        // A gifted subscription also comes as `channel.subscription.gift`, once for the
        // whole gift; the one-per-receiver copies are left out so nothing counts twice.
        "channel.subscribe" => {
            if event.get("is_gift").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            let mut author = person(event, "");
            author.roles.subscriber = true;
            Event::Sub {
                author,
                tier: text(event, "/tier"),
                months: 1,
                gifted_by: None,
                text: String::new(),
            }
        }
        // A renewal the person chose to announce. The first month comes as
        // `channel.subscribe` too, so only later months are taken from here.
        "channel.subscription.message" => {
            let months = event.get("cumulative_months").and_then(Value::as_u64).unwrap_or(1) as u32;
            if months <= 1 {
                return None;
            }
            let mut author = person(event, "");
            author.roles.subscriber = true;
            Event::Sub {
                author,
                tier: text(event, "/tier"),
                months,
                gifted_by: None,
                text: text(event, "/message/text"),
            }
        }
        "channel.subscription.gift" => Event::GiftSubs {
            author: person(event, ""),
            count: event.get("total").and_then(Value::as_u64).unwrap_or(1) as u32,
            tier: text(event, "/tier"),
        },
        "channel.cheer" => Event::Money {
            author: person(event, ""),
            unit: "BITS".into(),
            micros: event.get("bits").and_then(Value::as_i64).unwrap_or(0).max(0) * 1_000_000,
            text: text(event, "/message"),
        },
        "channel.follow" => Event::Follow {
            author: person(event, ""),
        },
        "channel.raid" => Event::Raid {
            from: Some(text(event, "/from_broadcaster_user_name"))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| text(event, "/from_broadcaster_user_login")),
            viewers: event.get("viewers").and_then(Value::as_u64).unwrap_or(0) as u32,
        },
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
    fn a_chat_message_is_read_with_its_emotes_and_badges() {
        // Twitch's own example of `channel.chat.message`, shortened.
        let event = json!({
            "broadcaster_user_id": "100", "chatter_user_id": "4145994",
            "chatter_user_login": "viptest", "chatter_user_name": "VIPTest",
            "message_id": "cc106a89", "color": "#00FF7F",
            "message": {"text": "Hi chat Kappa 100 bits",
                "fragments": [
                    {"type": "text", "text": "Hi ", "cheermote": null, "emote": null},
                    {"type": "mention", "text": "chat", "emote": null},
                    {"type": "text", "text": " ", "emote": null},
                    {"type": "emote", "text": "Kappa", "emote": {"id": "25", "emote_set_id": "0",
                        "owner_id": "0", "format": ["static", "animated"]}},
                    {"type": "cheermote", "text": " 100 bits", "emote": null}]},
            "badges": [{"set_id": "moderator", "id": "1", "info": ""},
                {"set_id": "subscriber", "id": "12", "info": "16"},
                {"set_id": "mystery", "id": "1", "info": ""}],
            "message_type": "text", "cheer": null, "reply": null});
        let mut pictures = BTreeMap::new();
        pictures.insert("moderator/1".to_string(), "https://static-cdn.jtvnw.net/badges/v1/mod/2".to_string());
        let Some(Event::Chat { id, author, fragments, text }) =
            notification("channel.chat.message", &event, &streamer(), &pictures)
        else {
            panic!("not a chat message");
        };
        assert_eq!(id, "cc106a89");
        assert_eq!(text, "Hi chat Kappa 100 bits");
        assert_eq!(author.name, "VIPTest");
        assert_eq!(author.color.as_deref(), Some("#00FF7F"));
        assert!(author.roles.moderator && author.roles.subscriber);
        assert!(!author.roles.broadcaster && !author.roles.vip);
        assert_eq!(author.badges.len(), 1);
        assert_eq!(
            fragments,
            vec![
                Fragment::Text { text: "Hi chat ".into() },
                Fragment::Emote {
                    name: "Kappa".into(),
                    image: Image {
                        url: "https://static-cdn.jtvnw.net/emoticons/v2/25/animated/dark/2.0".into(),
                        animated: true
                    }
                },
                Fragment::Text { text: " 100 bits".into() },
            ]
        );
    }

    #[test]
    fn the_streamers_own_message_is_theirs_without_a_badge() {
        let event = json!({"chatter_user_id": "100", "chatter_user_login": "chris",
            "chatter_user_name": "", "message_id": "m", "color": "",
            "message": {"text": "hello", "fragments": []}, "badges": []});
        let Some(Event::Chat { author, fragments, .. }) =
            notification("channel.chat.message", &event, &streamer(), &BTreeMap::new())
        else {
            panic!();
        };
        assert!(author.roles.broadcaster);
        assert_eq!(author.name, "chris");
        assert_eq!(author.color, None);
        assert_eq!(fragments, vec![Fragment::Text { text: "hello".into() }]);
    }

    #[test]
    fn subscriptions_are_counted_once() {
        let none = BTreeMap::new();
        let read = |kind: &str, event: Value| notification(kind, &event, &streamer(), &none);
        // A person's own first month.
        assert!(matches!(
            read("channel.subscribe", json!({"user_id": "1", "user_name": "Ada", "tier": "1000", "is_gift": false})),
            Some(Event::Sub { months: 1, gifted_by: None, .. })
        ));
        // A receiver's copy of a gift: the gift itself is the one counted.
        assert_eq!(
            read("channel.subscribe", json!({"user_id": "2", "user_name": "Bo", "tier": "1000", "is_gift": true})),
            None
        );
        assert!(matches!(
            read("channel.subscription.gift", json!({"user_id": "3", "user_name": "Cy", "total": 5, "tier": "1000", "is_anonymous": false})),
            Some(Event::GiftSubs { count: 5, .. })
        ));
        // An anonymous gift has nulls where the name would be.
        let Some(Event::GiftSubs { author, .. }) = read(
            "channel.subscription.gift",
            json!({"user_id": null, "user_login": null, "user_name": null, "total": 1, "tier": "1000", "is_anonymous": true}),
        ) else {
            panic!();
        };
        assert_eq!(author.name, "Anonymous");
        // The announced first month is `channel.subscribe` already.
        assert_eq!(
            read("channel.subscription.message", json!({"user_name": "Ada", "tier": "1000", "cumulative_months": 1, "message": {"text": "hi"}})),
            None
        );
        let Some(Event::Sub { months, text, tier, .. }) = read(
            "channel.subscription.message",
            json!({"user_name": "Ada", "tier": "2000", "cumulative_months": 15, "message": {"text": "Love the stream!"}}),
        ) else {
            panic!();
        };
        assert_eq!((months, text.as_str(), tier.as_str()), (15, "Love the stream!", "2000"));
    }

    #[test]
    fn money_follows_and_raids_are_read() {
        let none = BTreeMap::new();
        let read = |kind: &str, event: Value| notification(kind, &event, &streamer(), &none);
        let Some(Event::Money { unit, micros, text, author }) = read(
            "channel.cheer",
            json!({"is_anonymous": false, "user_id": "1", "user_name": "Ada", "message": "pogchamp", "bits": 1000}),
        ) else {
            panic!();
        };
        assert_eq!((unit.as_str(), micros, text.as_str(), author.name.as_str()), ("BITS", 1_000_000_000, "pogchamp", "Ada"));
        assert!(matches!(
            read("channel.follow", json!({"user_id": "1", "user_login": "ada", "user_name": "Ada", "followed_at": "2020-07-15T18:16:11Z"})),
            Some(Event::Follow { .. })
        ));
        assert_eq!(
            read("channel.raid", json!({"from_broadcaster_user_name": "Cool_User", "to_broadcaster_user_id": "100", "viewers": 9001})),
            Some(Event::Raid { from: "Cool_User".into(), viewers: 9001 })
        );
        assert_eq!(read("channel.update", json!({})), None);
        // Nothing in a broken notification may panic.
        for kind in KINDS.map(|k| k.0) {
            let _ = read(kind, json!({"bits": -5, "total": "x", "message": 7, "badges": {}}));
            let _ = read(kind, json!(null));
        }
    }
}
