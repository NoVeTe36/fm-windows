use std::time::{Duration, Instant};

/// Letters further apart than this start a new word.
const PAUSE: Duration = Duration::from_secs(1);

/// The letters typed into a list to jump to a name.
#[derive(Debug, Default)]
pub struct TypeAhead {
    letters: String,
    last: Option<Instant>,
    /// Backspace took back a letter that is about to be typed with an accent.
    is_correcting: bool,
}

/// What to look for in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub text: String,
    /// Look behind the selected row, though that may fit as well.
    pub is_next: bool,
}

/// What Backspace means in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackspaceMeans {
    /// It took back a letter.
    Edit,
    /// It goes back to the last folder, unless a letter follows at once. Then an input
    /// method such as UniKey sent it, to put an accent on a letter from long ago.
    BackUnlessTyping,
    Back,
}

impl TypeAhead {
    /// Adds letters and returns what to look for; the same letter again and again stays one.
    pub fn push(&mut self, text: &str, now: Instant) -> Option<Wanted> {
        if self.is_old(now) {
            self.letters.clear();
            self.is_correcting = false;
        }
        if self.letters.is_empty() && text.trim().is_empty() {
            return None;
        }
        self.letters.push_str(text);
        self.last = Some(now);
        let is_correcting = std::mem::take(&mut self.is_correcting);
        Some(self.wanted(!is_correcting))
    }

    /// Replaces all letters, as input methods do with a word they are composing.
    pub fn set(&mut self, text: &str, now: Instant) -> Option<Wanted> {
        let is_new = self.letters.is_empty() || self.is_old(now);
        text.clone_into(&mut self.letters);
        self.last = Some(now);
        self.is_correcting = false;
        (!text.is_empty()).then(|| self.wanted(is_new))
    }

    /// Takes back the last letter, if there is one.
    pub fn pop(&mut self, now: Instant) -> BackspaceMeans {
        if self.last.is_none() {
            return BackspaceMeans::Back;
        }
        let is_old = self.is_old(now);
        let is_edit = self.letters.pop().is_some() && !is_old;
        self.last = Some(now);
        self.is_correcting = true;
        if is_edit {
            BackspaceMeans::Edit
        } else {
            BackspaceMeans::BackUnlessTyping
        }
    }

    /// Whether a letter now would go on with a word.
    pub fn is_typing(&self, now: Instant) -> bool {
        !self.letters.is_empty() && !self.is_old(now)
    }

    fn is_old(&self, now: Instant) -> bool {
        self.last
            .is_some_and(|last| now.duration_since(last) > PAUSE)
    }

    /// One letter asks for the next name with it. More letters stay where they still fit.
    fn wanted(&self, may_go_on: bool) -> Wanted {
        let mut letters = self.letters.chars();
        let text = match letters.next() {
            Some(first) if letters.all(|letter| letter == first) => first.to_string(),
            _ => self.letters.clone(),
        };
        let is_next = may_go_on && text.chars().count() == 1;
        Wanted { text, is_next }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(wanted: Option<Wanted>) -> String {
        wanted.map_or_else(String::new, |wanted| wanted.text)
    }

    #[test]
    fn letters_typed_in_a_row_make_one_word() {
        let mut typed = TypeAhead::default();
        let start = Instant::now();
        assert_eq!(text(typed.push("v", start)), "v");
        assert_eq!(text(typed.push("i", start + PAUSE / 2)), "vi");
        assert_eq!(text(typed.push("e", start + PAUSE)), "vie");
        assert_eq!(text(typed.push("a", start + PAUSE * 3)), "a");
    }

    #[test]
    fn a_word_is_over_after_a_pause() {
        let mut typed = TypeAhead::default();
        let start = Instant::now();
        assert!(!typed.is_typing(start));
        typed.push("b", start);
        assert!(typed.is_typing(start + PAUSE));
        assert!(!typed.is_typing(start + PAUSE * 2));
        typed.pop(start);
        assert!(!typed.is_typing(start));
    }

    #[test]
    fn the_same_letter_again_asks_for_the_next_name() {
        let mut typed = TypeAhead::default();
        let now = Instant::now();
        let next = |text: &str, is_next| {
            Some(Wanted {
                text: text.to_owned(),
                is_next,
            })
        };
        assert_eq!(typed.push("a", now), next("a", true));
        assert_eq!(typed.push("a", now), next("a", true));
        assert_eq!(typed.push("n", now), next("aan", false));
    }

    /// UniKey takes letters back with Backspace to put accents on them.
    #[test]
    fn backspace_takes_back_a_letter_while_typing() {
        let mut typed = TypeAhead::default();
        let now = Instant::now();
        assert_eq!(typed.pop(now), BackspaceMeans::Back);
        typed.push("vie", now);
        assert_eq!(typed.pop(now), BackspaceMeans::Edit);
        assert_eq!(text(typed.push("ê", now)), "viê");
    }

    #[test]
    fn after_a_pause_backspace_waits_for_a_letter() {
        let mut typed = TypeAhead::default();
        let start = Instant::now();
        typed.push("d", start);
        let later = start + PAUSE * 5;
        assert_eq!(typed.pop(later), BackspaceMeans::BackUnlessTyping);
        let wanted = typed.push("đ", later).unwrap();
        assert_eq!((wanted.text.as_str(), wanted.is_next), ("đ", false));

        // Pressed for its own sake, it does not hold up what is typed much later.
        typed.pop(later);
        assert!(typed.push("a", later + PAUSE * 2).unwrap().is_next);
    }

    #[test]
    fn a_word_from_an_input_method_replaces_the_letters() {
        let mut typed = TypeAhead::default();
        let now = Instant::now();
        assert!(typed.set("d", now).unwrap().is_next);
        assert!(!typed.set("đ", now).unwrap().is_next);
        assert_eq!(text(typed.set("đồng", now)), "đồng");
        assert_eq!(typed.set("", now), None);
    }

    #[test]
    fn a_space_counts_only_inside_a_name() {
        let mut typed = TypeAhead::default();
        let now = Instant::now();
        assert_eq!(typed.push(" ", now), None);
        typed.push("a", now);
        assert_eq!(text(typed.push(" ", now)), "a ");
    }
}
