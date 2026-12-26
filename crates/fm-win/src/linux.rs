//! Links in the Windows Subsystem for Linux. Windows shows them, but cannot follow them.

use std::ffi::OsString;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Command, Stdio};
use std::sync::PoisonError;
use std::thread;
use std::time::{Duration, Instant};

use fm_engine::{Behind, OpenError};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::sandbox::STARTING;

/// The program that talks to the Linux systems.
const WSL: &str = r"%SystemRoot%\System32\wsl.exe";
/// A system that says nothing for this long is not going to.
const LONGEST: Duration = Duration::from_secs(10);

/// Where a link leads.
pub(crate) fn follow(link: &Path) -> Result<Behind, OpenError> {
    let target = match Inside::of(link) {
        Some(inside) => inside.target()?,
        None => link.to_owned(),
    };
    let about = std::fs::metadata(&target).map_err(|_| OpenError::DeadLink)?;
    Ok(if about.is_dir() {
        Behind::Folder(target)
    } else {
        Behind::File(target)
    })
}

/// A path inside a Linux system.
#[derive(Debug, PartialEq, Eq)]
struct Inside {
    /// `\\wsl.localhost\Ubuntu\`
    root: PathBuf,
    system: OsString,
    /// `/usr/bin`
    path: String,
}

impl Inside {
    fn of(path: &Path) -> Option<Self> {
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return None;
        };
        let Prefix::UNC(server, system) = prefix.kind() else {
            return None;
        };
        let is_linux = ["wsl.localhost", "wsl$"]
            .iter()
            .any(|name| server.eq_ignore_ascii_case(name));
        if !is_linux {
            return None;
        }
        let mut inside = String::new();
        for component in components {
            if let Component::Normal(name) = component {
                inside.push('/');
                inside.extend(name.to_str()?.chars().map(in_linux));
            }
        }
        let mut root = prefix.as_os_str().to_owned();
        root.push(r"\");
        Some(Self {
            root: root.into(),
            system: system.to_owned(),
            path: inside,
        })
    }

    /// Asks the Linux system itself. It runs already, or its files would not be shown.
    fn target(&self) -> Result<PathBuf, OpenError> {
        // Windows and Linux do not agree on how to write these for a program.
        if self.path.contains(['"', '\\', '$', '`']) {
            return Err(OpenError::DeadLink);
        }
        let program = crate::places::expand(WSL).ok_or(OpenError::DeadLink)?;
        let mut command = Command::new(program);
        command
            .arg("--distribution")
            .arg(&self.system)
            // Without a shell, no name can be taken for a command.
            .args(["--cd", "/", "--exec", "readlink", "-f", "--", &self.path])
            .creation_flags(CREATE_NO_WINDOW.0);
        let answer = answer(command, LONGEST).ok_or(OpenError::DeadLink)?;
        self.at(&answer).ok_or(OpenError::DeadLink)
    }

    /// The path for Windows of what `readlink` wrote.
    fn at(&self, answer: &[u8]) -> Option<PathBuf> {
        let path = std::str::from_utf8(answer).ok()?;
        let path = path.strip_suffix('\n')?.strip_prefix('/')?;
        let path: String = path
            .split('/')
            .map(|name| name.chars().map(in_windows).collect::<String>())
            .collect::<Vec<_>>()
            .join(r"\");
        Some(self.root.join(path))
    }
}

/// Windows shows what it allows in no name as signs of its own.
const SHIFTED: u32 = 0xF000;

fn in_linux(sign: char) -> char {
    match u32::from(sign).checked_sub(SHIFTED) {
        Some(code @ 1..0x80) => char::from(code as u8),
        _ => sign,
    }
}

fn in_windows(sign: char) -> char {
    if matches!(
        sign,
        '\u{1}'..='\u{1F}' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
    ) {
        char::from_u32(SHIFTED + u32::from(sign)).unwrap_or(sign)
    } else {
        sign
    }
}

/// What the program writes, if it ends well and in time.
fn answer(mut command: Command, longest: Duration) -> Option<Vec<u8>> {
    let start = Instant::now();
    let starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    drop(starting);
    let mut child = child.ok()?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < longest => thread::sleep(Duration::from_millis(10)),
            _ => {
                // It may have ended just now; either way it is not waited for any longer.
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    // A path is far shorter than what the pipe holds, so nothing was held up by it.
    let mut answer = Vec::new();
    child
        .stdout
        .take()?
        .take(1 << 16)
        .read_to_end(&mut answer)
        .ok()?;
    status.success().then_some(answer)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    fn inside(path: &str) -> Inside {
        Inside::of(Path::new(path)).unwrap()
    }

    #[test]
    fn a_path_is_written_for_linux_and_back() {
        for root in [r"\\wsl.localhost\Ubuntu-24.04\", r"\\WSL$\Ubuntu-24.04\"] {
            let bin = inside(&format!(r"{root}usr\bin"));
            assert_eq!(
                (bin.path.as_str(), bin.system.as_os_str()),
                ("/usr/bin", OsStr::new("Ubuntu-24.04"))
            );
            let at = |answer: &str| bin.at(answer.as_bytes());
            assert_eq!(at("/usr/bin\n"), Some(format!(r"{root}usr\bin").into()));
            assert_eq!(at("/\n"), Some(root.into()));
            // Not what `readlink -f` writes.
            for odd in ["", "\n", "usr/bin\n", "/usr/bin"] {
                assert_eq!(at(odd), None, "{odd:?}");
            }
        }
        assert_eq!(inside(r"\\wsl$\Ubuntu\").path, "");
    }

    #[test]
    fn names_that_windows_does_not_allow_are_kept() {
        let odd = inside("\\\\wsl$\\Ubuntu\\a\u{F03A}b\\ảnh cũ");
        assert_eq!(odd.path, "/a:b/ảnh cũ");
        let back = odd.at("/a:b/ảnh cũ\n".as_bytes()).unwrap();
        assert_eq!(back, Path::new("\\\\wsl$\\Ubuntu\\a\u{F03A}b\\ảnh cũ"));
    }

    #[test]
    fn only_linux_is_asked() {
        for path in [
            r"C:\wsl$\Ubuntu\bin",
            r"\\nas\Ubuntu\bin",
            r"\\wsl.localhost.evil\Ubuntu\bin",
        ] {
            assert_eq!(Inside::of(Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn a_link_elsewhere_is_what_windows_says() {
        let folder = std::env::temp_dir();
        assert_eq!(follow(&folder), Ok(Behind::Folder(folder.clone())));
        let missing = folder.join("fm-win-there-is-no-such-file");
        assert_eq!(follow(&missing), Err(OpenError::DeadLink));
    }

    #[test]
    fn a_program_that_hangs_is_given_up() {
        let mut command = Command::new("cmd");
        command.args(["/c", "ping -n 30 127.0.0.1"]);
        let start = Instant::now();
        assert_eq!(answer(command, Duration::from_millis(200)), None);
        assert!(start.elapsed() < Duration::from_secs(10));
        let mut command = Command::new("cmd");
        command.args(["/c", "echo here"]);
        assert_eq!(answer(command, LONGEST).unwrap(), b"here\r\n");
    }
}
