//! The stream's running totals, for goals: how many subscribers the channel has, how
//! many came since the counts were last reset, and how much money came in.
//!
//! Money is kept by what it is counted in (`BITS`, `KICKS`, a currency) and never added
//! across them or turned into another: 500 bits and 5 euros are two amounts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Service;
use crate::event::{Event, StreamEvent};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Totals {
    /// How many subscribers (members, on YouTube) each service's channel has now. Twitch
    /// and Kick say when the app connects, and new ones are added as they come; YouTube
    /// never says, so there it is the ones seen since the last reset.
    pub subscribers: BTreeMap<String, u64>,
    /// New subscriptions and memberships since the last reset, gifts among them.
    pub new_subscribers: u64,
    /// Follows since the last reset.
    pub follows: u64,
    /// Money since the last reset, in millionths, by its unit.
    pub money: BTreeMap<String, i64>,
}

impl Totals {
    /// Counts an event. True if a total changed.
    pub fn take(&mut self, event: &StreamEvent) -> bool {
        if event.own {
            return false;
        }
        let service = event.service.id();
        match &event.event {
            // A renewal announced in chat is a subscriber the channel already had.
            Event::Sub { months, .. } if *months <= 1 => self.joined(service, 1),
            Event::Sub { .. } => return false,
            Event::GiftSubs { count, .. } if *count > 0 => self.joined(service, *count as u64),
            Event::Money { unit, micros, .. } if *micros > 0 && !unit.is_empty() => {
                let total = self.money.entry(unit.clone()).or_default();
                *total = total.saturating_add(*micros);
            }
            Event::Follow { .. } => self.follows += 1,
            _ => return false,
        }
        true
    }

    fn joined(&mut self, service: &str, count: u64) {
        *self.subscribers.entry(service.to_string()).or_default() += count;
        self.new_subscribers += count;
    }

    /// What the service says its channel has now. True if that is news.
    pub fn set_subscribers(&mut self, service: Service, count: u64) -> bool {
        self.subscribers.insert(service.id().to_string(), count) != Some(count)
    }

    /// Every subscriber, on every service.
    pub fn all_subscribers(&self) -> u64 {
        self.subscribers.values().sum()
    }

    /// Starts the counts since the last reset over. What the services say their
    /// channels have stays, but YouTube's, which is itself such a count.
    pub fn reset(&mut self) {
        self.new_subscribers = 0;
        self.follows = 0;
        self.money.clear();
        self.subscribers.remove(Service::Youtube.id());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Author;

    fn event(service: Service, event: Event) -> StreamEvent {
        StreamEvent::now(service, event)
    }
    fn sub(months: u32) -> Event {
        Event::Sub { author: Author::named("a"), tier: String::new(), months, gifted_by: None, text: String::new() }
    }
    fn money(unit: &str, micros: i64) -> Event {
        Event::Money { author: Author::named("a"), unit: unit.into(), micros, text: String::new() }
    }

    #[test]
    fn subscribers_are_counted_once_each() {
        let mut t = Totals::default();
        assert!(t.set_subscribers(Service::Twitch, 40));
        assert!(!t.set_subscribers(Service::Twitch, 40));
        assert!(t.take(&event(Service::Twitch, sub(1))));
        // A fourteenth month is no new subscriber.
        assert!(!t.take(&event(Service::Twitch, sub(14))));
        assert!(t.take(&event(Service::Kick, Event::GiftSubs { author: Author::named("g"), count: 5, tier: String::new() })));
        assert!(t.take(&event(Service::Youtube, sub(1))));
        assert_eq!(t.subscribers["twitch"], 41);
        assert_eq!(t.subscribers["kick"], 5);
        assert_eq!(t.subscribers["youtube"], 1);
        assert_eq!((t.all_subscribers(), t.new_subscribers), (47, 7));
        t.reset();
        assert_eq!((t.all_subscribers(), t.new_subscribers), (46, 0));
    }

    #[test]
    fn money_is_never_added_across_units() {
        let mut t = Totals::default();
        assert!(t.take(&event(Service::Twitch, money("BITS", 100_000_000))));
        assert!(t.take(&event(Service::Twitch, money("BITS", 250_000_000))));
        assert!(t.take(&event(Service::Youtube, money("EUR", 5_000_000))));
        assert!(t.take(&event(Service::Youtube, money("USD", 2_000_000))));
        assert!(t.take(&event(Service::Kick, money("KICKS", 500_000_000))));
        assert_eq!(
            t.money,
            BTreeMap::from([("BITS".to_string(), 350_000_000), ("EUR".to_string(), 5_000_000), ("KICKS".to_string(), 500_000_000), ("USD".to_string(), 2_000_000)])
        );
        // What cannot be counted is not.
        assert!(!t.take(&event(Service::Youtube, money("", 5))));
        assert!(!t.take(&event(Service::Youtube, money("USD", 0))));
        assert!(!t.take(&event(Service::Youtube, money("USD", -5))));
        assert!(t.take(&event(Service::Youtube, money("USD", i64::MAX))));
        assert_eq!(t.money["USD"], i64::MAX);
    }

    #[test]
    fn chat_and_the_apps_own_events_change_nothing() {
        let mut t = Totals::default();
        let chat = Event::Chat { id: "1".into(), author: Author::named("a"), fragments: vec![], text: "hi".into() };
        assert!(!t.take(&event(Service::Twitch, chat)));
        assert!(!t.take(&event(Service::Twitch, Event::Raid { from: "x".into(), viewers: 9 })));
        let mut own = event(Service::Twitch, Event::Follow { author: Author::named("a") });
        own.own = true;
        assert!(!t.take(&own));
        assert!(t.take(&event(Service::Twitch, Event::Follow { author: Author::named("a") })));
        assert_eq!(t.follows, 1);
        // It reads back as it was written, and from nothing.
        let text = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<Totals>(&text).unwrap(), t);
        assert_eq!(serde_json::from_str::<Totals>("{}").unwrap(), Totals::default());
    }
}
