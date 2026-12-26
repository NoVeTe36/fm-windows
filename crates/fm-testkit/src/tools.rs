use std::path::PathBuf;
use std::sync::Mutex;

use fm_engine::{Tool, ToolError, Tools};

/// Other programs that only remember what they were given.
#[derive(Debug)]
pub struct FakeTools {
    can_archive: bool,
    runs: Mutex<Vec<(Tool, Vec<PathBuf>)>>,
    failure: Mutex<Option<ToolError>>,
}

impl FakeTools {
    pub fn new(can_archive: bool) -> Self {
        Self {
            can_archive,
            runs: Mutex::default(),
            failure: Mutex::default(),
        }
    }

    /// From now on nothing starts.
    pub fn fail(&self, error: ToolError) {
        *self.failure.lock().unwrap() = Some(error);
    }

    /// Every use so far, in order.
    pub fn runs(&self) -> Vec<(Tool, Vec<PathBuf>)> {
        self.runs.lock().unwrap().clone()
    }
}

impl Tools for FakeTools {
    fn can_archive(&self) -> bool {
        self.can_archive
    }

    fn run(&self, tool: Tool, items: &[PathBuf]) -> Result<(), ToolError> {
        self.runs.lock().unwrap().push((tool, items.to_vec()));
        self.failure.lock().unwrap().map_or(Ok(()), Err)
    }
}
