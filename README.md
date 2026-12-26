# fm

A native file manager for Windows 11, written in Rust. `fm` is a working name.

*Trình quản lý file cho Windows 11, viết bằng Rust, giao diện tiếng Việt. Không quảng cáo, không gửi dữ liệu
đi đâu, không cần quyền Administrator.*

- Lists of 100,000 files, tabs, two panes, search in all folders below, and copying on several threads.
- Previews of texts, pictures, PDF files and movies.
- Files on this computer, on servers and in WSL.
- The words in the window are Vietnamese only, for now.

This is an early version, 0.1.0, made by one person. [Download the setup program](https://github.com/NoVeTe36/fm-windows/releases)
or [build it](#build). Keep a copy of
files that matter, as with any young program that moves and deletes files.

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

## Security and privacy

- It opens no network connection of its own, and has no telemetry and no automatic update. No HTTP library may
  enter the build; `deny.toml` forbids the common ones. Folders on servers are opened by Windows.
- It runs with the rights of the signed-in user and never asks for more.
- Pictures, PDF pages and movies are decoded in a separate process, in an AppContainer without any rights: no
  network, no other files, no child processes, 512 MB at most. What comes back is checked before it is shown.
- Code that other programs add to Windows, such as entries in the right-click menu, never runs inside the window.
  It runs in a helper process, only when you ask for it, and with your rights, since it has to work on your files.
- `unsafe` is only in `fm-win`, apart from the measuring tool and tests, and each use says why it is sound.
- Every dependency is locked in `Cargo.lock`, comes from crates.io, and is checked for known weaknesses and for its
  license with `cargo deny check`. There are still several hundred of them, mostly through GPUI.

Not covered: programs that run with your rights can do to this one what they can do to any other. The setup program is
not signed yet. How to report a weakness: [SECURITY.md](SECURITY.md).

## Build

Windows 11, [Rust](https://rustup.rs) and the C++ build tools of Visual Studio with a Windows SDK:

```
cargo build --locked --release -p fm-app
target/release/fm.exe
```

## Speed

On a laptop with a Core i5 of the 11th generation, an NVMe SSD and a 144 Hz screen, a folder of 100,000 made-up
files shows its first row in about 14 ms and all of them in about 0.2 seconds. The window takes about 30 MB of
memory. Two goals are missed: the processor time while idle, and copying many small files as fast as `robocopy`.
All numbers, and how to measure them yourself: [docs/performance.md](docs/performance.md).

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

To release, set the version in `Cargo.toml`, then run the workflow "Installer" on `main` with `release` ticked.
GitHub builds, installs, updates and removes it, and puts the setup program and its SHA-256 in a draft release.
Publishing that by hand makes the tag `v<version>`.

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
