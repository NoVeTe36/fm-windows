use std::time::{Duration, Instant};

/// Letters further apart than this start a new word.
const PAUSE: Duration = Duration::from_secs(1);

/// The letters typed into a list to jump to a name.
#[derive(Debug, Default)]
pub struct TypeAhead {
    letters: String,
    last: Option<Instant>,
}

impl TypeAhead {
    /// Adds letters and returns what to look for; the same letter again and again stays one.
    pub fn push(&mut self, text: &str, now: Instant) -> &str {
        self.forget_old(now);
        if self.letters.is_empty() && text.trim().is_empty() {
            return "";
        }
        self.letters.push_str(text);
        self.last = Some(now);
        self.wanted()
    }

    /// Replaces all letters, as input methods do with a word they are composing.
    pub fn set(&mut self, text: &str, now: Instant) -> &str {
        text.clone_into(&mut self.letters);
        self.last = Some(now);
        self.wanted()
    }

    /// Takes back the last letter. Returns whether typing was still going on.
    pub fn pop(&mut self, now: Instant) -> bool {
        self.forget_old(now);
        if self.letters.pop().is_none() {
            return false;
        }
        self.last = Some(now);
        true
    }

    fn forget_old(&mut self, now: Instant) {
        if self
            .last
            .is_some_and(|last| now.duration_since(last) > PAUSE)
        {
            self.letters.clear();
        }
    }

    fn wanted(&self) -> &str {
        let mut letters = self.letters.chars();
        match letters.next() {
            Some(first) if letters.all(|letter| letter == first) => {
                &self.letters[..first.len_utf8()]
            }
            _ => &self.letters,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_typed_in_a_row_make_one_word() {
        let mut typed = TypeAhead::default();
        let start = Instant::now();
        assert_eq!(typed.push("v", start), "v");
        assert_eq!(typed.push("i", start + PAUSE / 2), "vi");
        assert_eq!(typed.push("e", start + PAUSE), "vie");
        assert_eq!(typed.push("a", start + PAUSE * 3), "a");
    }

    #[test]
    fn the_same_letter_again_stays_one_letter() {
        let mut typed = TypeAhead::default();
        let now = Instant::now();
        typed.push("a", now);
        assert_eq!(typed.push("a", now), "a");
        assert_eq!(typed.push("n", now), "aan");
    }

    /// UniKey takes letters back with Backspace to put accents on them.
    #[test]
    fn backspace_takes_back_a_letter_only_while_typing() {
        let mut typed = TypeAhead::default();
        let now = Instant::now();
        assert!(!typed.pop(now));
        typed.push("vie", now);
        assert!(typed.pop(now));
        assert_eq!(typed.push("ê", now), "viê");
        assert!(!typed.pop(now + PAUSE * 2));
    }

    #[test]
    fn a_word_from_an_input_method_replaces_the_letters() {
        let mut typed = TypeAhead::default();
        let now = Instant::now();
        assert_eq!(typed.set("viet", now), "viet");
        assert_eq!(typed.set("việt", now), "việt");
    }

    #[test]
    fn a_space_counts_only_inside_a_name() {
        let mut typed = TypeAhead::default();
        let now = Instant::now();
        assert_eq!(typed.push(" ", now), "");
        typed.push("a", now);
        assert_eq!(typed.push(" ", now), "a ");
    }
}
