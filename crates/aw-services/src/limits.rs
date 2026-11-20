//! How fast the app may send chat. Each service has its own ceiling, and going over it
//! gets messages dropped or the account slowed down; the app stays well under, for every
//! sender in it at once (the chat box, plugins).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::Service;

/// Twitch drops a message that repeats the last one within 30 seconds; no viewer wants
/// to read one twice on any service either.
const REPEAT: Duration = Duration::from_secs(30);

/// Why a message was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// Too many in a short time.
    TooFast,
    /// The same text was sent a moment ago.
    Repeat,
    /// The day's allowance is used up (YouTube).
    DayUsed,
}

impl Held {
    pub fn words(self) -> &'static str {
        match self {
            Held::TooFast => "too many messages in a short time",
            Held::Repeat => "the same message was sent a moment ago",
            Held::DayUsed => "today's allowance of messages is used up",
        }
    }
}

/// One service's sending allowance.
pub struct Limit {
    /// At most this many...
    most: usize,
    /// ...in this long.
    within: Duration,
    /// At most this many a day; 0 for no such limit.
    a_day: usize,
    sent: VecDeque<Instant>,
    today: VecDeque<Instant>,
    last: Option<(String, Instant)>,
}

impl Limit {
    pub fn new(most: usize, within: Duration, a_day: usize) -> Self {
        Self {
            most,
            within,
            a_day,
            sent: VecDeque::new(),
            today: VecDeque::new(),
            last: None,
        }
    }

    /// The allowance the app keeps to on `service`.
    ///
    /// * Twitch lets an account send 20 messages in 30 seconds (100 where it is the
    ///   streamer or a moderator); the lower figure is kept to.
    /// * Kick publishes no figure; one a second is slower than a person types.
    /// * YouTube charges the app's shared daily quota 20 units a message, so the app
    ///   allows itself `a_day` and no more.
    pub fn of(service: Service, youtube_a_day: usize) -> Self {
        match service {
            Service::Twitch => Self::new(18, Duration::from_secs(30), 0),
            Service::Kick => Self::new(5, Duration::from_secs(5), 0),
            Service::Youtube => Self::new(3, Duration::from_secs(10), youtube_a_day),
        }
    }

    /// Asks to send `text` now. `Ok` counts it as sent.
    pub fn take(&mut self, text: &str, now: Instant) -> Result<(), Held> {
        while self.sent.front().is_some_and(|t| now.duration_since(*t) >= self.within) {
            self.sent.pop_front();
        }
        let day = Duration::from_secs(24 * 3600);
        while self.today.front().is_some_and(|t| now.duration_since(*t) >= day) {
            self.today.pop_front();
        }
        if let Some((last, at)) = &self.last
            && last == text
            && now.duration_since(*at) < REPEAT
        {
            return Err(Held::Repeat);
        }
        if self.a_day > 0 && self.today.len() >= self.a_day {
            return Err(Held::DayUsed);
        }
        if self.sent.len() >= self.most {
            return Err(Held::TooFast);
        }
        self.sent.push_back(now);
        if self.a_day > 0 {
            self.today.push_back(now);
        }
        self.last = Some((text.to_string(), now));
        Ok(())
    }

    /// How many of the day's allowance are left; `None` where there is no daily limit.
    pub fn left_today(&self) -> Option<usize> {
        (self.a_day > 0).then(|| self.a_day.saturating_sub(self.today.len()))
    }
}

/// Makes text fit to send: one line, no control characters, at most `most` characters.
/// Empty text comes back as `None`.
pub fn tidy(text: &str, most: usize) -> Option<String> {
    let one_line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = one_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(most).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_is_held_and_let_go_again() {
        let mut limit = Limit::new(3, Duration::from_secs(10), 0);
        let start = Instant::now();
        for i in 0..3 {
            assert_eq!(limit.take(&format!("m{i}"), start), Ok(()));
        }
        assert_eq!(limit.take("m3", start), Err(Held::TooFast));
        // A refused message is not counted, and does not become "the last one".
        assert_eq!(limit.take("m3", start + Duration::from_secs(9)), Err(Held::TooFast));
        assert_eq!(limit.take("m3", start + Duration::from_secs(10)), Ok(()));
    }

    #[test]
    fn a_repeat_waits_half_a_minute() {
        let mut limit = Limit::new(100, Duration::from_secs(10), 0);
        let start = Instant::now();
        assert_eq!(limit.take("hello", start), Ok(()));
        assert_eq!(limit.take("hello", start + Duration::from_secs(29)), Err(Held::Repeat));
        assert_eq!(limit.take("other", start + Duration::from_secs(29)), Ok(()));
        // "hello" is no longer the last message, so it may go again.
        assert_eq!(limit.take("hello", start + Duration::from_secs(29)), Ok(()));
        assert_eq!(limit.take("hello", start + Duration::from_secs(40)), Err(Held::Repeat));
        assert_eq!(limit.take("hello", start + Duration::from_secs(59)), Ok(()));
    }

    #[test]
    fn a_days_allowance_runs_out_and_comes_back() {
        let mut limit = Limit::of(Service::Youtube, 2);
        let start = Instant::now();
        assert_eq!(limit.left_today(), Some(2));
        assert_eq!(limit.take("a", start), Ok(()));
        assert_eq!(limit.take("b", start + Duration::from_secs(60)), Ok(()));
        assert_eq!(limit.left_today(), Some(0));
        assert_eq!(limit.take("c", start + Duration::from_secs(3600)), Err(Held::DayUsed));
        assert_eq!(limit.take("c", start + Duration::from_secs(24 * 3600)), Ok(()));
        assert_eq!(Limit::of(Service::Twitch, 2).left_today(), None);
    }

    #[test]
    fn text_is_made_fit_to_send() {
        assert_eq!(tidy("  hi\r\n/ban  you\t ", 500).as_deref(), Some("hi /ban you"));
        assert_eq!(tidy("\n \t", 500), None);
        assert_eq!(tidy("héllo wörld", 7).as_deref(), Some("héllo w"));
    }
}
