//! What happens on a stream, in one shape for every service: a chat message, a
//! subscription, money, a follow, a raid. The page, the totals and plugins all get these
//! and never a service's own format.

use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::Service;

/// What the person is on the channel. A higher role does not imply the lower ones here;
/// who may do what is for the reader to decide.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Roles {
    /// The streamer.
    pub broadcaster: bool,
    pub moderator: bool,
    pub vip: bool,
    /// A subscriber (Twitch, Kick) or member (YouTube).
    pub subscriber: bool,
}

/// A picture on a service's own picture server. The back end fetches it; the page and
/// plugins never do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub url: String,
    #[serde(default)]
    pub animated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Author {
    /// The service's ID for the person; empty when it gave none (an anonymous gift).
    pub id: String,
    pub name: String,
    /// The person's name color as `#rrggbb`, when they chose one.
    pub color: Option<String>,
    pub roles: Roles,
    pub badges: Vec<Image>,
}

impl Author {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }
}

/// A piece of a chat message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Fragment {
    Text { text: String },
    Emote { name: String, image: Image },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Event {
    Chat {
        /// The service's ID for the message.
        id: String,
        author: Author,
        fragments: Vec<Fragment>,
        /// The whole message as plain text, emotes as their names.
        text: String,
    },
    /// A new or renewed subscription or membership.
    Sub {
        author: Author,
        /// The level as the service names it (`1000`, `Tier 1`, a member level).
        #[serde(default)]
        tier: String,
        /// Months in all, 1 for a first one.
        #[serde(default)]
        months: u32,
        /// Who paid for it, when it was a gift.
        #[serde(default)]
        gifted_by: Option<String>,
        #[serde(default)]
        text: String,
    },
    /// Someone gave `count` subscriptions away.
    GiftSubs {
        author: Author,
        count: u32,
        #[serde(default)]
        tier: String,
    },
    /// Money through the service: bits, a Super Chat or Sticker, Kicks.
    Money {
        author: Author,
        /// What it is counted in: `BITS`, `KICKS`, or a currency such as `USD`. Amounts
        /// in different units are never added together.
        unit: String,
        /// The amount in millionths of the unit: one bit is 1,000,000, and so is $1.
        micros: i64,
        #[serde(default)]
        text: String,
    },
    Follow {
        author: Author,
    },
    Raid {
        from: String,
        viewers: u32,
    },
}

impl Event {
    /// The person the event is about, where it has one.
    pub fn author(&self) -> Option<&Author> {
        match self {
            Event::Chat { author, .. }
            | Event::Sub { author, .. }
            | Event::GiftSubs { author, .. }
            | Event::Money { author, .. }
            | Event::Follow { author } => Some(author),
            Event::Raid { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamEvent {
    pub service: Service,
    /// The app sent this itself (a reply, a message typed in the app). Readers that act
    /// on chat skip these, so nothing answers itself.
    #[serde(default)]
    pub own: bool,
    /// When the app got it, in milliseconds since 1970.
    #[serde(default)]
    pub time: u64,
    pub event: Event,
}

impl StreamEvent {
    pub fn now(service: Service, event: Event) -> Self {
        Self {
            service,
            own: false,
            time: now_ms(),
            event,
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Joins fragments back into plain text.
pub fn plain(fragments: &[Fragment]) -> String {
    fragments
        .iter()
        .map(|f| match f {
            Fragment::Text { text } => text.as_str(),
            Fragment::Emote { name, .. } => name.as_str(),
        })
        .collect()
}

/// Events out to everyone who asked for them: the page, the totals, plugins.
#[derive(Default)]
pub struct Bus {
    readers: Mutex<Vec<Sender<StreamEvent>>>,
}

impl Bus {
    /// A reader that gets every event from now on. Dropping it ends it.
    pub fn subscribe(&self) -> Receiver<StreamEvent> {
        let (tx, rx) = mpsc::channel();
        self.readers.lock().unwrap_or_else(|e| e.into_inner()).push(tx);
        rx
    }

    pub fn publish(&self, event: StreamEvent) {
        self.readers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|reader| reader.send(event.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_have_one_shape_on_the_wire() {
        let event = StreamEvent {
            service: Service::Twitch,
            own: false,
            time: 5,
            event: Event::Chat {
                id: "m1".into(),
                author: Author {
                    id: "7".into(),
                    name: "Ada".into(),
                    color: Some("#ff0000".into()),
                    roles: Roles {
                        moderator: true,
                        ..Roles::default()
                    },
                    badges: vec![],
                },
                fragments: vec![
                    Fragment::Text { text: "hi ".into() },
                    Fragment::Emote {
                        name: "Kappa".into(),
                        image: Image {
                            url: "https://static-cdn.jtvnw.net/emoticons/v2/25/static/dark/2.0"
                                .into(),
                            animated: false,
                        },
                    },
                ],
                text: "hi Kappa".into(),
            },
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["service"], "twitch");
        assert_eq!(value["event"]["kind"], "chat");
        assert_eq!(value["event"]["author"]["roles"]["moderator"], true);
        assert_eq!(value["event"]["fragments"][1]["kind"], "emote");
        assert_eq!(serde_json::from_value::<StreamEvent>(value).unwrap(), event);

        // What a test file may leave out.
        let short: StreamEvent = serde_json::from_value(json!({"service": "kick",
            "event": {"kind": "money", "author": {"name": "Bo"}, "unit": "KICKS",
                "micros": 100000000}}))
        .unwrap();
        assert!(matches!(short.event, Event::Money { micros: 100_000_000, .. }));
        let gift: StreamEvent = serde_json::from_value(json!({"service": "youtube",
            "event": {"kind": "gift-subs", "author": {"name": "Cy"}, "count": 5}}))
        .unwrap();
        assert!(matches!(gift.event, Event::GiftSubs { count: 5, .. }));
    }

    #[test]
    fn the_bus_reaches_every_reader_and_drops_the_gone() {
        let bus = Bus::default();
        let (a, b) = (bus.subscribe(), bus.subscribe());
        let event = StreamEvent::now(
            Service::Kick,
            Event::Follow {
                author: Author::named("Di"),
            },
        );
        bus.publish(event.clone());
        assert_eq!(a.try_recv().unwrap(), event);
        assert_eq!(b.try_recv().unwrap(), event);
        drop(a);
        bus.publish(event.clone());
        assert_eq!(bus.readers.lock().unwrap().len(), 1);
        assert_eq!(b.try_recv().unwrap(), event);
    }

    #[test]
    fn fragments_read_as_text() {
        let fragments = vec![
            Fragment::Text { text: "gg ".into() },
            Fragment::Emote {
                name: "PogChamp".into(),
                image: Image {
                    url: String::new(),
                    animated: true,
                },
            },
        ];
        assert_eq!(plain(&fragments), "gg PogChamp");
    }
}
