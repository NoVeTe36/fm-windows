//! The first icons of a process. Alone in this file, because only the first ones can fail.

use std::sync::{Arc, Barrier};
use std::thread;

use fm_engine::{IconKey, IconSource};
use fm_win::ShellIcons;

#[test]
fn threads_that_ask_at_once_all_get_an_icon() {
    let kinds = ["txt", "jpg", "mp3", "html", "ini", "log", "zip", "bat"];
    let start = Arc::new(Barrier::new(kinds.len()));
    let threads: Vec<_> = kinds
        .map(|kind| {
            let start = Arc::clone(&start);
            thread::spawn(move || {
                let key = IconKey::Kind(kind.encode_utf16().collect());
                start.wait();
                ShellIcons.icon(&key, 20).is_some()
            })
        })
        .into();
    let found = threads.into_iter().map(|thread| thread.join().ok());
    assert_eq!(found.collect::<Vec<_>>(), [Some(true); 8]);
}
