//! One download every ten seconds per person: a copy of a sound button, a file from a chat.
//!
//! Both ends keep one of these. The one who is asked refuses a second download inside
//! the ten seconds, so nobody can be made to send file after file; the one who asks does
//! not send what would be refused. What plays or shows by itself (a voice memo, a
//! picture in the chat, a sound button when it is pressed) is not counted here.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long after a download starts before the same person may start another.
pub const EVERY: Duration = Duration::from_secs(10);

/// How every refusal for this reason starts, so the one who asked can tell it from
/// a file that is merely not there.
pub const REFUSAL: &str = "One download every 10 seconds from each person.";

/// What someone is told when they have to wait.
pub fn wait_text(wait: Duration) -> String {
    format!(
        "{REFUSAL} Try again in {} s.",
        wait.as_secs_f64().ceil().max(1.0) as u64
    )
}

/// The wait a refusal written by [`wait_text`] names, wherever in `text` it stands
/// (an error may have words before it). None for any other text.
pub fn wait_from(text: &str) -> Option<Duration> {
    let (_, after) = text.split_once(REFUSAL)?;
    let seconds = after.trim().strip_prefix("Try again in ")?;
    let digits: String = seconds.chars().take_while(char::is_ascii_digit).collect();
    Some(Duration::from_secs(digits.parse().ok()?).min(EVERY))
}

/// Who started which download last, and when.
#[derive(Default)]
pub struct Downloads {
    last: Mutex<HashMap<String, (String, Instant)>>,
}

impl Downloads {
    pub fn new() -> Self {
        Self::default()
    }

    /// `who` starts on `what`, or goes on with it (a file comes in pieces, and a
    /// download that broke off is taken up again). Refused with how long is left when
    /// they started on something else less than [`EVERY`] ago.
    pub fn begin(&self, who: &str, what: &str) -> Result<(), Duration> {
        self.begin_at(who, what, Instant::now(), true)
    }

    /// `who` downloads one thing whole, now. Unlike [`Downloads::begin`], asking for
    /// the same thing again inside [`EVERY`] is refused too.
    pub fn once(&self, who: &str) -> Result<(), Duration> {
        self.begin_at(who, "", Instant::now(), false)
    }

    /// The download `who` started never happened (they could not be reached): it does
    /// not count.
    pub fn release(&self, who: &str) {
        self.last.lock().unwrap().remove(who);
    }

    /// How long `who` has to wait before another download, if at all.
    pub fn wait(&self, who: &str) -> Option<Duration> {
        let last = self.last.lock().unwrap();
        let (_, at) = last.get(who)?;
        EVERY.checked_sub(at.elapsed()).filter(|d| !d.is_zero())
    }

    fn begin_at(&self, who: &str, what: &str, now: Instant, resume: bool) -> Result<(), Duration> {
        let mut last = self.last.lock().unwrap();
        // Nothing is kept of anyone whose wait is over.
        last.retain(|_, (_, at)| now.saturating_duration_since(*at) < EVERY);
        if let Some((started, at)) = last.get(who)
            && !(resume && started == what)
        {
            return Err(EVERY.saturating_sub(now.saturating_duration_since(*at)));
        }
        last.entry(who.to_string())
            .or_insert_with(|| (what.to_string(), now));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_download_every_ten_seconds_each() {
        assert_eq!(EVERY, Duration::from_secs(10));
        let d = Downloads::new();
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        assert!(d.begin_at("ana", "file-1", at(0), true).is_ok());
        // The pieces of the same file keep coming; another file has to wait.
        assert!(d.begin_at("ana", "file-1", at(2), true).is_ok());
        assert_eq!(
            d.begin_at("ana", "file-2", at(4), true),
            Err(Duration::from_secs(6))
        );
        // Someone else is not held up by her.
        assert!(d.begin_at("kai", "file-2", at(4), true).is_ok());
        // Asking again and again does not push her wait further out.
        assert!(d.begin_at("ana", "file-2", at(9), true).is_err());
        assert!(d.begin_at("ana", "file-2", at(10), true).is_ok());
        // Going back and forth between two files is still one every ten seconds.
        assert!(d.begin_at("ana", "file-1", at(11), true).is_err());
    }

    #[test]
    fn a_whole_download_does_not_repeat_within_the_wait() {
        let d = Downloads::new();
        let start = Instant::now();
        assert!(d.begin_at("ana", "", start, false).is_ok());
        assert!(
            d.begin_at("ana", "", start + Duration::from_secs(1), false)
                .is_err()
        );
        d.release("ana");
        assert!(
            d.begin_at("ana", "", start + Duration::from_secs(2), false)
                .is_ok()
        );
        assert!(
            d.begin_at("ana", "", start + EVERY + Duration::from_secs(2), false)
                .is_ok()
        );
    }

    #[test]
    fn the_wait_is_said_in_whole_seconds() {
        assert_eq!(
            wait_text(Duration::from_millis(6_200)),
            "One download every 10 seconds from each person. Try again in 7 s."
        );
        assert!(wait_text(Duration::ZERO).ends_with("in 1 s."));
        // Read back from a refusal, with whatever came before it; never more than the whole wait.
        let said = format!("Ana answered: {}", wait_text(Duration::from_secs(7)));
        assert_eq!(wait_from(&said), Some(Duration::from_secs(7)));
        assert_eq!(
            wait_from(&format!("{REFUSAL} Try again in 99999 s.")),
            Some(EVERY)
        );
        assert_eq!(wait_from("No one online could send that file."), None);
    }
}
