# fm

A native file manager for Windows 11, written in Rust. `fm` is a working name.

- It opens no network connection of its own and has no telemetry or automatic update.
- It runs with the rights of the signed-in user and never asks for elevation.
- Third-party crates are locked in `Cargo.lock` and checked by `cargo deny check` (`deny.toml`).

## What it does today

It browses folders, finds files by name, previews them, copies, moves, renames and deletes. `fm.exe` opens the folder given on the command line, or your own folder without one.

| Key | |
| --- | --- |
| Arrows, Page Up, Page Down, Home, End | Move the selection |
| The same with Shift, or with Ctrl | Choose everything up to there, or only move the keyboard |
| Ctrl+Space, Ctrl+A | Choose or leave out one, choose all that is shown |
| Letters | Jump to a name that starts with them |
| Enter | Open the folder, or the file with its application |
| Space | Preview the file; arrows go on to the next one, Space or Esc closes it |
| Alt+P | Show or close the preview beside the lists, which stays and follows what is chosen |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut and paste files, also from and to Explorer |
| Ctrl+Shift+C, Ctrl+Shift+X | Copy or move to the other pane |
| Delete | To the Recycle Bin |
| Shift+Delete | Erase for good, after a question |
| F2, Ctrl+Shift+N | Rename, make a folder |
| Tab, Esc | To the running jobs, back to the list |
| Backspace, Alt+Left / Alt+Right | Back / forward |
| Alt+Up | Parent folder |
| Alt+Enter | Properties of what is chosen, or of the folder |
| Ctrl+L | Type an address |
| Ctrl+F, Esc | Filter by name, clear the filter |
| Ctrl+Shift+F, Esc | Find by name in all folders below, back to the folder |
| Ctrl+Shift+Enter | Open the folder of what was found |
| Ctrl+H | Show or leave out hidden files |
| F5 | Read the folder again |
| Ctrl+T, Ctrl+W, Ctrl+Shift+T | New tab, close it, open the last closed one again |
| Ctrl+Tab, Ctrl+Shift+Tab, Ctrl+1 to Ctrl+9 | Other tabs |
| Ctrl+Enter, middle click | Open the folder in a new tab |
| Ctrl+\\ | Show or close the second pane |
| F6 | The other pane |

A list follows its folder by itself. On drives that can be unplugged it looks again now and then
instead, since an open folder would keep Windows from letting go of the drive.

Nothing is replaced or erased without a question, and a file gets its name only once it is
complete. Small files copied to an SSD in this computer have their name from the start, since that
is more than twice as fast. Windows erases one that is cut off when the program ends, but after a power
cut a part of it can be left.

A program that is killed while it copies can leave a file `~fm-….tmp` where it copied to. After a
power cut during a move, look into it before you delete it: it may be the only whole copy.

A preview shows the beginning of a text, a picture, the first page of a PDF, a movie, or else what
the list knows about a file. Pictures and movies can come from anywhere, so each is decoded by a
helper process, `fm.exe` started once more, that Windows lets reach neither the network nor any file
but that one. A movie plays only when asked, as far as Windows can decode it. Files that are kept
online are never downloaded for a preview or a search.

## Crates

| Crate | |
| --- | --- |
| `fm-core` | Entries, paths, sorting and filtering, without touching the disk |
| `fm-engine` | What the window needs from the system, and the threads that wait for it |
| `fm-win` | The only crate of the application that calls Windows |
| `fm-ui` | The window, on GPUI |
| `fm-app` | Puts them together as `fm.exe` |
| `fm-bench` | Measures speed, memory, CPU and sockets |
| `fm-testkit` | Made-up folders for tests |

## Setup program

`installer/` makes `fm-<version>-setup.exe` with Inno Setup 6. It installs for one person and asks for no administrator. An open
program is never closed by it, and an older version never replaces a newer one. It goes online for nothing.

To release, set the version in `Cargo.toml`, then push the tag `v<version>`. GitHub builds, installs,
updates and removes it, and puts the setup program and its SHA-256 in a draft release to publish by hand.

The setup program is not signed yet, so Windows warns about an unknown publisher. With a certificate for
signing code in the certificate store of the person:

```
cargo build --locked --release -p fm-app
cargo about generate --locked --fail -m crates/fm-app/Cargo.toml -c installer/about.toml -o THIRD-PARTY-NOTICES.html installer/about.hbs
installer/build.ps1 -Exe target/release/fm.exe -Notices THIRD-PARTY-NOTICES.html -Out out -Thumbprint <thumbprint>
```

## Checks

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo deny check
```

Decisions and the measurements behind them are in `docs/decisions/`.

## License

Copyright 2026 Nguyen Viet Tung. Licensed under the [Apache License 2.0](LICENSE).

- `crates/fm-ui/src/text_input.rs` is adapted from GPUI, copyright Zed Industries, Inc., Apache-2.0.
- `installer/Vietnamese.isl` is a translation for Inno Setup by Memecoder, under the
  [Inno Setup License](https://github.com/jrsoftware/issrc/blob/main/license.txt).
- The skills in `.claude/skills/` come from [BeautifulRust](https://github.com/morganlinton/BeautifulRust),
  copyright Morgan Linton, MIT. Each folder has its license.

Weaknesses are reported as [SECURITY.md](SECURITY.md) says.
