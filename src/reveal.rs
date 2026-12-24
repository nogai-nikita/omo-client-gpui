//! Evens out replies: the engine sends text in bursts, with pauses between them.

use std::time::Duration;

/// Seconds until a burst is fully shown. Longer hides more of the pauses, but the
/// text then lags further behind the engine.
const CATCH_UP: f32 = 0.2;

/// A reply that is shown up to some point.
#[derive(Default)]
pub struct Reveal {
    shown: String,
    rate: f32,
    /// Bytes that are due but not shown, because they don't make a whole character.
    due: f32,
}

impl Reveal {
    /// A reply that is shown up to its current end.
    pub fn complete(text: &str) -> Self {
        Self {
            shown: text.into(),
            ..Self::default()
        }
    }

    pub fn shown(&self) -> &str {
        &self.shown
    }

    /// Sets the pace after `text` changed. Returns false if the shown part is no
    /// longer how the text begins.
    pub fn retarget(&mut self, text: &str) -> bool {
        let Some(rest) = text.strip_prefix(self.shown.as_str()) else {
            return false;
        };
        self.rate = rest.len() as f32 / CATCH_UP;
        true
    }

    /// The part of `text` that appears after another `elapsed`. The first words
    /// and the rest of a finished reply don't wait.
    pub fn advance<'a>(&mut self, text: &'a str, elapsed: Duration, finished: bool) -> &'a str {
        let rest = text.strip_prefix(self.shown.as_str()).unwrap_or_default();
        self.due += self.rate * elapsed.as_secs_f32();
        let next = if finished || self.shown.is_empty() {
            rest
        } else {
            &rest[..rest.floor_char_boundary(self.due as usize)]
        };
        // Time that passes with nothing waiting must not speed up the next burst.
        self.due = if next.len() == rest.len() {
            0.
        } else {
            self.due - next.len() as f32
        };
        self.shown.push_str(next);
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_millis(20);

    #[test]
    fn shows_the_first_words_at_once_and_a_burst_evenly() {
        let mut reveal = Reveal::default();
        reveal.retarget("Hé");
        assert_eq!(reveal.advance("Hé", STEP, false), "Hé");
        reveal.advance("Hé", Duration::from_secs(5), false);

        let text = format!("Hé{}", "llo wörld ".repeat(50));
        assert!(reveal.retarget(&text));
        let sizes: Vec<_> = (0..11)
            .map(|_| reveal.advance(&text, STEP, false).len())
            .collect();
        assert_eq!(reveal.shown(), text);
        let even = (text.len() - "Hé".len()) / 10;
        assert!(
            sizes[..10].iter().all(|size| size.abs_diff(even) <= 2),
            "{sizes:?}"
        );
    }

    #[test]
    fn shows_the_rest_when_the_reply_is_finished() {
        let mut reveal = Reveal::default();
        reveal.retarget("One");
        reveal.advance("One", STEP, false);
        reveal.retarget("One two three");
        assert_eq!(reveal.advance("One two three", STEP, true), " two three");
    }

    #[test]
    fn notices_when_the_text_was_rewritten() {
        let mut reveal = Reveal::default();
        reveal.retarget("Helo");
        reveal.advance("Helo", STEP, false);
        assert!(reveal.retarget("Helo there"));
        assert!(!reveal.retarget("Hello"));
    }
}
