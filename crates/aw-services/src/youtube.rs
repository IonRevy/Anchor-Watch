//! YouTube: live chat read by asking for new messages (the Data API has no socket a
//! plain web client can hold), sending, and the stream's address and key.
//!
//! Every request here is paid for from one allowance, 10,000 units a day by default,
//! that all users of the app share: reading chat costs 5 a request and sending 20. So
//! chat is only asked for while a broadcast is on, never more often than every
//! [`FLOOR`], and slower still when chat is quiet. When Google says the allowance is
//! used up, the app stops asking until it is renewed (midnight, Pacific time).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::account::Who;
use crate::event::{Author, Event, Fragment};
use crate::http::{Http, Reply, encode};
use crate::hub::{Hub, Link, State, Stay, pause, send as request, text};
use crate::Service;

/// The shortest time between two asks for chat, whatever YouTube suggests.
pub const FLOOR: Duration = Duration::from_secs(10);
/// The longest, reached when asks keep coming back empty.
pub const CEILING: Duration = Duration::from_secs(30);
/// How often to look whether a broadcast has started (1 unit a look).
const LOOK: Duration = Duration::from_secs(30);

fn api(hub: &Hub, path: &str) -> String {
    format!("{}/youtube/v3/{path}", hub.hosts.youtube_api)
}

/// Whose token this is: the account's channel.
pub(crate) fn who(http: &Http, hub: &Arc<Hub>, access: &str) -> Result<Who> {
    let url = api(hub, "channels?part=snippet&mine=true");
    let reply = request(http, Service::Youtube, &hub.clients, access, "GET", &url, None)?;
    if !reply.ok() {
        bail!("YouTube did not say whose account this is: {}", reply.reason());
    }
    let v = reply.json()?;
    let id = text(&v, "/items/0/id");
    if id.is_empty() {
        bail!("This Google account has no YouTube channel.");
    }
    Ok(Who {
        id,
        name: text(&v, "/items/0/snippet/title"),
        handle: text(&v, "/items/0/snippet/customUrl"),
    })
}

/// Google's word for "the day's allowance is gone".
fn out_of_quota(reply: &Reply) -> bool {
    reply.status == 403
        && reply.json().is_ok_and(|v| {
            v.pointer("/error/errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|e| {
                    matches!(
                        text(e, "/reason").as_str(),
                        "quotaExceeded" | "dailyLimitExceeded" | "rateLimitExceeded"
                    )
                })
        })
}

fn quota_stay() -> anyhow::Error {
    Stay {
        state: State::Failed,
        note: "YouTube's daily allowance for Anchor Watch is used up. Chat comes back when \
               it is renewed, at midnight Pacific time."
            .into(),
        again: Duration::from_secs(900),
    }
    .into()
}

/// A GET that knows the quota: 403 with that reason becomes a [`Stay`].
fn get(link: &Link, url: &str, doing: &str) -> Result<Value> {
    let reply = link.api("GET", url, None)?;
    if out_of_quota(&reply) {
        return Err(quota_stay());
    }
    if !reply.ok() {
        bail!("YouTube could not {doing}: {}", reply.reason());
    }
    reply.json()
}

/// The broadcast that is on now: its chat's ID and the ID of the stream bound to it.
fn live_now(link: &Link) -> Result<Option<(String, String)>> {
    let url = api(
        link.hub,
        "liveBroadcasts?part=snippet,contentDetails&broadcastStatus=active&broadcastType=all&maxResults=5",
    );
    let v = get(link, &url, "look for the broadcast")?;
    Ok(v.get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|b| {
            let chat = text(b, "/snippet/liveChatId");
            (!chat.is_empty()).then(|| (chat, text(b, "/contentDetails/boundStreamId")))
        }))
}

/// How many are watching the broadcast that is on now; None while there is none, or
/// while YouTube keeps the number to itself (the channel hides it). Two requests, of one
/// unit of the day's allowance each: the broadcast, then its video's count.
pub(crate) fn viewers(link: &Link) -> Result<Option<u64>> {
    let url = api(
        link.hub,
        "liveBroadcasts?part=id&broadcastStatus=active&broadcastType=all&maxResults=1",
    );
    let video = text(&get(link, &url, "look for the broadcast")?, "/items/0/id");
    if video.is_empty() {
        return Ok(None);
    }
    let url = api(
        link.hub,
        &format!("videos?part=liveStreamingDetails&id={}", encode(&video)),
    );
    let v = get(link, &url, "count the viewers")?;
    // A number sent as text.
    Ok(v.pointer("/items/0/liveStreamingDetails/concurrentViewers")
        .and_then(|n| n.as_str().and_then(|s| s.parse().ok()).or_else(|| n.as_u64())))
}

/// Reads chat while a broadcast is on; waits for one while none is.
pub(crate) fn read(link: &Link, stop: &AtomicBool) -> Result<()> {
    while !stop.load(Ordering::Relaxed) {
        let Some((chat, _)) = live_now(link)? else {
            link.set(State::Waiting, "Chat starts when your broadcast does.");
            pause(LOOK, stop);
            continue;
        };
        link.set(State::Connected, "");
        let mut page = String::new();
        // The first answer is the chat so far: it would be read as new commands and new
        // money, so only its place in the chat is kept.
        let mut first = true;
        let mut every = FLOOR;
        while !stop.load(Ordering::Relaxed) {
            let url = api(
                link.hub,
                &format!(
                    "liveChat/messages?part=snippet,authorDetails&maxResults=200&liveChatId={}{}",
                    encode(&chat),
                    if page.is_empty() { String::new() } else { format!("&pageToken={}", encode(&page)) }
                ),
            );
            let reply = link.api("GET", &url, None)?;
            if out_of_quota(&reply) {
                return Err(quota_stay());
            }
            // The chat is gone: the broadcast ended. Back to waiting for the next one.
            if reply.status == 404 || (reply.status == 403 && reply.reason().contains("liveChatEnded")) {
                break;
            }
            if !reply.ok() {
                bail!("YouTube could not read the chat: {}", reply.reason());
            }
            let v = reply.json()?;
            if v.get("offlineAt").is_some_and(|o| !o.is_null()) {
                break;
            }
            page = text(&v, "/nextPageToken");
            let items = v.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
            let asked = Instant::now();
            if !first {
                for item in &items {
                    if let Some(event) = message(item) {
                        link.publish(event);
                    }
                }
            }
            every = next_wait(
                every,
                !first && !items.is_empty(),
                v.get("pollingIntervalMillis").and_then(Value::as_u64),
            );
            first = false;
            pause(every.saturating_sub(asked.elapsed()), stop);
        }
    }
    Ok(())
}

/// How long to wait before the next ask: never under the floor or what YouTube asks for,
/// back to the floor when messages came, a little longer each time none did.
fn next_wait(last: Duration, busy: bool, suggested_ms: Option<u64>) -> Duration {
    let least = FLOOR.max(Duration::from_millis(suggested_ms.unwrap_or(0).min(60_000)));
    if busy {
        least
    } else {
        (last + Duration::from_secs(5)).clamp(least, CEILING.max(least))
    }
}

fn author(item: &Value) -> Author {
    let a = item.get("authorDetails").cloned().unwrap_or(Value::Null);
    let flag = |key: &str| a.get(key).and_then(Value::as_bool).unwrap_or(false);
    let mut author = Author {
        id: text(&a, "/channelId"),
        name: text(&a, "/displayName"),
        ..Author::default()
    };
    author.roles.broadcaster = flag("isChatOwner");
    author.roles.moderator = flag("isChatModerator");
    author.roles.subscriber = flag("isChatSponsor");
    author
}

/// One chat item as an event; `None` for kinds the app has no use for (deleted
/// messages, polls, bans).
fn message(item: &Value) -> Option<Event> {
    let s = item.get("snippet")?;
    let author = author(item);
    let micros = |pointer: &str| {
        // The API writes 64-bit numbers as text.
        s.pointer(pointer)
            .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
            .unwrap_or(0)
            .max(0)
    };
    Some(match text(s, "/type").as_str() {
        "textMessageEvent" => {
            let words = Some(text(s, "/textMessageDetails/messageText"))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| text(s, "/displayMessage"));
            Event::Chat {
                id: text(item, "/id"),
                author,
                fragments: vec![Fragment::Text { text: words.clone() }],
                text: words,
            }
        }
        "superChatEvent" => Event::Money {
            author,
            unit: text(s, "/superChatDetails/currency"),
            micros: micros("/superChatDetails/amountMicros"),
            text: text(s, "/superChatDetails/userComment"),
        },
        "superStickerEvent" => Event::Money {
            author,
            unit: text(s, "/superStickerDetails/currency"),
            micros: micros("/superStickerDetails/amountMicros"),
            text: text(s, "/superStickerDetails/superStickerMetadata/altText"),
        },
        "newSponsorEvent" => Event::Sub {
            author,
            tier: text(s, "/newSponsorDetails/memberLevelName"),
            months: 1,
            gifted_by: None,
            text: String::new(),
        },
        "memberMilestoneChatEvent" => Event::Sub {
            author,
            tier: text(s, "/memberMilestoneChatDetails/memberLevelName"),
            months: s
                .pointer("/memberMilestoneChatDetails/memberMonth")
                .and_then(Value::as_u64)
                .unwrap_or(1) as u32,
            gifted_by: None,
            text: text(s, "/memberMilestoneChatDetails/userComment"),
        },
        "membershipGiftingEvent" => Event::GiftSubs {
            author,
            count: s
                .pointer("/membershipGiftingDetails/giftMembershipsCount")
                .and_then(Value::as_u64)
                .unwrap_or(1) as u32,
            tier: text(s, "/membershipGiftingDetails/giftMembershipsLevelName"),
        },
        _ => return None,
    })
    .filter(|event| !matches!(event, Event::Money { unit, micros, .. } if unit.is_empty() || *micros == 0))
}

/// Sends a chat message to the broadcast that is on; gives back its ID.
pub(crate) fn send(link: &Link, message: &str) -> Result<String> {
    let Some((chat, _)) = live_now(link)? else {
        bail!("There is no YouTube broadcast on to send to.");
    };
    let url = api(link.hub, "liveChat/messages?part=snippet");
    let body = json!({"snippet": {"liveChatId": chat, "type": "textMessageEvent",
        "textMessageDetails": {"messageText": message}}});
    let reply = link.api("POST", &url, Some(&body))?;
    if out_of_quota(&reply) {
        return Err(quota_stay());
    }
    if !reply.ok() {
        bail!("YouTube did not take the message: {}", reply.reason());
    }
    Ok(text(&reply.json()?, "/id"))
}

/// The address and key of the stream to send to: the one bound to the broadcast that is
/// on or coming up, or else the account's first (its default stream key).
pub(crate) fn ingest(link: &Link) -> Result<(String, String)> {
    let mut bound = live_now(link)?.map(|(_, stream)| stream).unwrap_or_default();
    if bound.is_empty() {
        let url = api(
            link.hub,
            "liveBroadcasts?part=contentDetails&broadcastStatus=upcoming&broadcastType=all&maxResults=5",
        );
        bound = get(link, &url, "look for the broadcast")?
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|b| text(b, "/contentDetails/boundStreamId"))
            .find(|id| !id.is_empty())
            .unwrap_or_default();
    }
    let url = api(
        link.hub,
        &if bound.is_empty() {
            "liveStreams?part=cdn&mine=true&maxResults=5".to_string()
        } else {
            format!("liveStreams?part=cdn&id={}", encode(&bound))
        },
    );
    let v = get(link, &url, "give the stream key")?;
    let info = v
        .pointer("/items/0/cdn/ingestionInfo")
        .context("YouTube has no stream set up for this channel. Open YouTube Studio's Go live page once, then try again.")?;
    let (address, key) = (text(info, "/ingestionAddress"), text(info, "/streamName"));
    if address.is_empty() || key.is_empty() {
        bail!("YouTube gave no stream key");
    }
    Ok((address, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_items_are_read() {
        let chat = json!({"id": "LCC.abc", "snippet": {"type": "textMessageEvent",
                "displayMessage": "!hype now", "textMessageDetails": {"messageText": "!hype now"}},
            "authorDetails": {"channelId": "UC1", "displayName": "Ada", "isChatOwner": false,
                "isChatModerator": true, "isChatSponsor": true}});
        let Some(Event::Chat { id, author, text, .. }) = message(&chat) else {
            panic!();
        };
        assert_eq!((id.as_str(), text.as_str(), author.name.as_str()), ("LCC.abc", "!hype now", "Ada"));
        assert!(author.roles.moderator && author.roles.subscriber && !author.roles.broadcaster);

        // Money keeps its own currency, and the API writes the amount as text.
        let superchat = json!({"id": "x", "snippet": {"type": "superChatEvent",
                "superChatDetails": {"amountMicros": "5000000", "currency": "EUR",
                    "amountDisplayString": "€5.00", "userComment": "great stream", "tier": 2}},
            "authorDetails": {"displayName": "Bo"}});
        assert_eq!(
            message(&superchat),
            Some(Event::Money {
                author: Author::named("Bo"),
                unit: "EUR".into(),
                micros: 5_000_000,
                text: "great stream".into()
            })
        );
        let sticker = json!({"snippet": {"type": "superStickerEvent", "superStickerDetails":
            {"amountMicros": 2000000, "currency": "JPY", "superStickerMetadata": {"altText": "hi"}}}});
        assert!(matches!(message(&sticker), Some(Event::Money { micros: 2_000_000, .. })));
        // Money with no amount or no currency cannot be counted.
        let broken = json!({"snippet": {"type": "superChatEvent", "superChatDetails": {"currency": "USD"}}});
        assert_eq!(message(&broken), None);

        let member = json!({"snippet": {"type": "newSponsorEvent",
            "newSponsorDetails": {"memberLevelName": "Crew", "isUpgrade": false}},
            "authorDetails": {"displayName": "Cy"}});
        assert!(matches!(message(&member), Some(Event::Sub { months: 1, .. })));
        let milestone = json!({"snippet": {"type": "memberMilestoneChatEvent",
            "memberMilestoneChatDetails": {"memberLevelName": "Crew", "memberMonth": 14, "userComment": "yay"}}});
        assert!(matches!(message(&milestone), Some(Event::Sub { months: 14, .. })));
        let gifts = json!({"snippet": {"type": "membershipGiftingEvent",
            "membershipGiftingDetails": {"giftMembershipsCount": 10, "giftMembershipsLevelName": "Crew"}}});
        assert!(matches!(message(&gifts), Some(Event::GiftSubs { count: 10, .. })));

        assert_eq!(message(&json!({"snippet": {"type": "messageDeletedEvent"}})), None);
        assert_eq!(message(&json!({})), None);
        assert_eq!(message(&json!({"snippet": {"type": "superChatEvent", "superChatDetails": "x"}})), None);
    }

    #[test]
    fn asking_slows_down_when_chat_is_quiet() {
        // Busy: the floor, even when YouTube suggests asking sooner.
        assert_eq!(next_wait(CEILING, true, Some(3000)), FLOOR);
        // Quiet: a little longer each time, up to the ceiling.
        assert_eq!(next_wait(FLOOR, false, Some(3000)), Duration::from_secs(15));
        assert_eq!(next_wait(Duration::from_secs(28), false, None), CEILING);
        assert_eq!(next_wait(CEILING, false, None), CEILING);
        // YouTube asking for longer than the floor is obeyed.
        assert_eq!(next_wait(FLOOR, true, Some(20_000)), Duration::from_secs(20));
        assert_eq!(next_wait(FLOOR, false, Some(45_000)), Duration::from_secs(45));
        // A day of reading at the floor stays inside one project's default allowance
        // only for a few hours: this is the sum the module's notes rest on.
        let units_an_hour = 3600 / FLOOR.as_secs() * 5;
        assert_eq!(units_an_hour, 1800);
    }

    #[test]
    fn a_used_up_allowance_is_told_from_other_refusals() {
        let reply = |status: u16, body: Value| Reply {
            status,
            body: body.to_string().into_bytes(),
        };
        assert!(out_of_quota(&reply(403, json!({"error": {"code": 403, "message": "quota",
            "errors": [{"domain": "youtube.quota", "reason": "quotaExceeded"}]}}))));
        assert!(!out_of_quota(&reply(403, json!({"error": {"code": 403,
            "errors": [{"reason": "liveChatDisabled"}]}}))));
        assert!(!out_of_quota(&reply(200, json!({}))));
        assert!(!out_of_quota(&Reply { status: 403, body: b"<html>".to_vec() }));
    }
}
