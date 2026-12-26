use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::sync::Mutex;

use fm_engine::{Clip, ClipError, FileClipboard, Intent};

/// A clipboard of one's own.
#[derive(Default)]
pub struct FakeClipboard(Mutex<Held>);

#[derive(Default)]
struct Held {
    clip: Option<Clip>,
    text: Option<OsString>,
    ticket: u32,
    is_busy: bool,
    cannot_clear: bool,
}

impl FakeClipboard {
    pub fn clip(&self) -> Option<Clip> {
        self.0.lock().unwrap().clip.clone()
    }

    pub fn text(&self) -> Option<OsString> {
        self.0.lock().unwrap().text.clone()
    }

    /// Another program holds it from now on, or lets go.
    pub fn set_busy(&self, is_busy: bool) {
        self.0.lock().unwrap().is_busy = is_busy;
    }

    /// From now on, others hold it whenever it should be emptied.
    pub fn refuse_to_clear(&self) {
        self.0.lock().unwrap().cannot_clear = true;
    }
}

impl FileClipboard for FakeClipboard {
    fn put(&self, items: &[PathBuf], intent: Intent) -> Result<(), ClipError> {
        let mut held = self.0.lock().unwrap();
        if held.is_busy {
            return Err(ClipError::Busy);
        }
        held.ticket += 1;
        held.text = None;
        held.clip = Some(Clip {
            items: items.to_vec(),
            intent,
            ticket: held.ticket,
        });
        Ok(())
    }

    fn put_text(&self, text: &OsStr) -> Result<(), ClipError> {
        let mut held = self.0.lock().unwrap();
        if held.is_busy {
            return Err(ClipError::Busy);
        }
        held.ticket += 1;
        held.clip = None;
        held.text = Some(text.to_owned());
        Ok(())
    }

    fn get(&self) -> Result<Option<Clip>, ClipError> {
        let held = self.0.lock().unwrap();
        if held.is_busy {
            return Err(ClipError::Busy);
        }
        Ok(held.clip.clone())
    }

    fn clear_if(&self, ticket: u32) -> Result<(), ClipError> {
        let mut held = self.0.lock().unwrap();
        if held.is_busy || held.cannot_clear {
            return Err(ClipError::Busy);
        }
        if held.ticket == ticket {
            held.ticket += 1;
            held.clip = None;
        }
        Ok(())
    }
}
