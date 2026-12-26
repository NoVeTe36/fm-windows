//! Hands files to other programs, and keeps their code out of this one.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use fm_core::{check_new_name, numbered, unpacked_name};
use fm_engine::{ArchiveKind, Tool, ToolError, Tools, UnpackTo, ui_thread};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_FILENAME_EXCED_RANGE, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND,
    ERROR_SUCCESS, MAX_PATH, WIN32_ERROR,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::CREATE_NEW_CONSOLE;
use windows::core::{PCWSTR, w};

use crate::path::{survives_clean_up, verbatim};
use crate::sandbox::STARTING;

/// The first argument that turns this program into the helper for shell extensions.
pub const SHELL_TOOL: &str = "--shell-tool";

/// How long the parts of other programs may take before the person sees anything.
const LONGEST: Duration = Duration::from_secs(15);

/// More for each file, which may be on a slow server.
const LONGER: Duration = Duration::from_millis(20);

/// Windows takes 32,767 units, with the program and what the tool itself needs.
const LONGEST_COMMAND: usize = 30_000;

/// Other names than this many are not tried.
const MOST_TRIES: u32 = 10_000;

/// In UTF-16 units, on every drive of Windows.
const LONGEST_NAME: usize = 255;

/// For what has no better name.
const ARCHIVE: &str = "Archive";

/// The programs of Windows and of others that work on files.
#[derive(Clone, Debug)]
pub struct WindowsTools {
    helper: PathBuf,
    patience: Duration,
}

impl WindowsTools {
    /// `helper` is a program that calls [`crate::run_shell_tool`] when its first argument is
    /// [`SHELL_TOOL`]: this one.
    pub fn new(helper: PathBuf) -> Self {
        Self {
            helper,
            patience: LONGEST,
        }
    }

    /// Waits only this long for the parts of other programs.
    #[must_use]
    pub fn with_patience(self, patience: Duration) -> Self {
        Self { patience, ..self }
    }

    /// Lets the helper load what other programs have added to Windows. If that hangs or
    /// breaks down, only the helper does.
    fn ask_helper(&self, tool: &str, items: &[PathBuf]) -> Result<(), ToolError> {
        let mut command = Command::new(&self.helper);
        command
            .args([SHELL_TOOL, tool])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut helper = spawn(&mut command)?;
        let (Some(mut to_it), Some(mut from_it)) = (helper.stdin.take(), helper.stdout.take())
        else {
            return Err(ToolError::Broken);
        };
        let input = encode(items);
        let (tell, told) = mpsc::channel();
        // Both can take for ever when the helper hangs. Ending it ends them.
        let talk = thread::Builder::new()
            .name("shell tool".to_owned())
            .spawn(move || {
                let mut answer = [0; 4];
                let sent = to_it.write_all(&input);
                drop(to_it);
                let answer = sent.and_then(|()| from_it.read_exact(&mut answer).map(|()| answer));
                let _ = tell.send(answer.ok());
            });
        let answer = match talk {
            Ok(_) => told.recv_timeout(self.patience + LONGER * items.len() as u32),
            Err(error) => {
                end(&mut helper);
                return Err(io_error(&error));
            }
        };
        match answer {
            Ok(Some(code)) => match WIN32_ERROR(u32::from_le_bytes(code)) {
                // From here on it lives as long as its window or menu.
                ERROR_SUCCESS => Ok(()),
                error => Err(tool_error(error, items)),
            },
            Ok(None) => {
                end(&mut helper);
                Err(ToolError::Broken)
            }
            Err(_) => {
                end(&mut helper);
                Err(ToolError::NotAnswering)
            }
        }
    }
}

impl Tools for WindowsTools {
    fn can_archive(&self) -> bool {
        ui_thread::assert_not_here();
        winrar().is_some()
    }

    fn run(&self, tool: Tool, items: &[PathBuf]) -> Result<(), ToolError> {
        ui_thread::assert_not_here();
        let Some(first) = items.first() else {
            return Err(ToolError::NotFound);
        };
        for item in items {
            // Another program would work on `a.txt` when it is given `a.txt.`.
            if !item.is_absolute() || !survives_clean_up(item) {
                return Err(ToolError::OddName);
            }
        }
        match tool {
            Tool::OpenWith => self.ask_helper("open-with", items),
            Tool::Properties => self.ask_helper("properties", items),
            Tool::MoreOptions => self.ask_helper("menu", items),
            Tool::Terminal => open_terminal(first),
            Tool::Unpack(to) => unpack(first, to),
            Tool::Pack(kind) => pack(items, kind),
        }
    }
}

fn end(helper: &mut Child) {
    // It may be gone already.
    let _ = helper.kill();
    let _ = helper.wait();
}

fn spawn(command: &mut Command) -> Result<Child, ToolError> {
    // Else it could inherit the pipes of a preview that is being started right now, and keep
    // them open.
    let _starting = STARTING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    command.spawn().map_err(|error| io_error(&error))
}

fn io_error(error: &std::io::Error) -> ToolError {
    match error.kind() {
        std::io::ErrorKind::NotFound => ToolError::NotFound,
        _ => ToolError::Other {
            code: error.raw_os_error().unwrap_or_default().cast_unsigned(),
        },
    }
}

fn tool_error(error: WIN32_ERROR, items: &[PathBuf]) -> ToolError {
    let is_long = |item: &PathBuf| item.as_os_str().encode_wide().count() >= MAX_PATH as usize;
    match error {
        ERROR_FILENAME_EXCED_RANGE => ToolError::PathTooLong,
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND if items.iter().any(is_long) => {
            ToolError::PathTooLong
        }
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => ToolError::NotFound,
        WIN32_ERROR(code) => ToolError::Other { code },
    }
}

/// Each path with a null behind it, which no path can hold.
fn encode(items: &[PathBuf]) -> Vec<u8> {
    let units = items
        .iter()
        .flat_map(|item| item.as_os_str().encode_wide().chain([0]));
    units.flat_map(u16::to_le_bytes).collect()
}

/// The opposite of [`encode`], or nothing if it is not the work of that.
pub(crate) fn decode(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let (pairs, rest) = bytes.as_chunks();
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    let items = units.strip_suffix(&[0]).filter(|_| rest.is_empty())?;
    let path = |units: &[u16]| PathBuf::from(OsString::from_wide(units));
    let items: Vec<_> = items.split(|&unit| unit == 0).map(path).collect();
    items.iter().all(|item| item.is_absolute()).then_some(items)
}

// Terminal.

/// Opens a command line. The folder is the one the program starts in and not an argument,
/// which Terminal would cut at a `;`.
fn open_terminal(folder: &Path) -> Result<(), ToolError> {
    if !folder.is_dir() {
        return Err(ToolError::NotFound);
    }
    // No program can start in a longer one, with a `\` at its end.
    if folder.as_os_str().encode_wide().count() + 2 > MAX_PATH as usize {
        return Err(ToolError::PathTooLong);
    }
    let apps = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    if let Some(apps) = apps.filter(|apps| apps.is_absolute()) {
        let terminal = apps.join(r"Microsoft\WindowsApps\wt.exe");
        let started = spawn(Command::new(terminal).args(["-d", "."]).current_dir(folder));
        if started.is_ok() {
            return Ok(());
        }
    }
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let shell = Path::new(&windows).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    spawn(
        Command::new(shell)
            .current_dir(folder)
            .creation_flags(CREATE_NEW_CONSOLE.0),
    )
    .map(|_| ())
}

// WinRAR.

/// Where WinRAR is, as its setup told Windows for the whole computer.
fn winrar() -> Option<PathBuf> {
    let mut path = vec![0_u16; 1024];
    let mut size = (path.len() * 2) as u32;
    // SAFETY: The strings are constants, and `size` is that of `path` in bytes. This kind of
    // value always comes with a null at its end.
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\WinRAR.exe"),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(path.as_mut_ptr().cast()),
            Some(&raw mut size),
        )
    };
    debug_assert_ne!(read, ERROR_MORE_DATA);
    if read != ERROR_SUCCESS {
        return None;
    }
    let end = path.iter().position(|&unit| unit == 0)?;
    let path = OsString::from_wide(&path[..end]);
    let path = path.to_string_lossy();
    let path = PathBuf::from(path.trim_matches('"'));
    (path.is_absolute() && path.is_file()).then_some(path)
}

fn unpack(archive: &Path, to: UnpackTo) -> Result<(), ToolError> {
    let program = winrar().ok_or(ToolError::NotInstalled)?;
    let arguments = unpack_arguments(archive, to, is_there)?;
    start_winrar(&program, &arguments).map(|_| ())
}

fn pack(items: &[PathBuf], kind: ArchiveKind) -> Result<(), ToolError> {
    let program = winrar().ok_or(ToolError::NotInstalled)?;
    let mut arguments = pack_arguments(items, kind, is_there)?;
    let len = |item: &PathBuf| item.as_os_str().encode_wide().count() + 3;
    if items.iter().map(len).sum::<usize>() <= LONGEST_COMMAND {
        arguments.insert(ARCHIVE_AT, "--".into());
        arguments.extend(items.iter().map(|item| item.clone().into_os_string()));
        return start_winrar(&program, &arguments).map(|_| ());
    }
    // A command line has no room for that many.
    let list = List::new(items)?;
    let mut name = OsString::from("@");
    name.push(&list.0);
    arguments.insert(ARCHIVE_AT, "-scul".into());
    arguments.push(name);
    let mut winrar = start_winrar(&program, &arguments)?;
    let waiting = thread::Builder::new().name("winrar".to_owned());
    // Without the thread the list goes right away, and WinRAR says that it is missing.
    let _ = waiting.spawn(move || {
        let _ = winrar.wait();
        drop(list);
    });
    Ok(())
}

/// A file with paths for WinRAR, which is deleted when dropped.
struct List(PathBuf);

impl List {
    fn new(items: &[PathBuf]) -> Result<Self, ToolError> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "fm-pack-{}-{}.txt",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        // One that is there already is not touched.
        let mut file = std::fs::File::create_new(&path).map_err(|error| io_error(&error))?;
        let list = Self(path);
        // The mark says that the text is UTF-16.
        let mut units = vec![0xFEFF];
        for item in items {
            units.extend(item.as_os_str().encode_wide());
            units.extend("\r\n".encode_utf16());
        }
        let bytes: Vec<u8> = units.into_iter().flat_map(u16::to_le_bytes).collect();
        file.write_all(&bytes).map_err(|error| io_error(&error))?;
        Ok(list)
    }
}

impl Drop for List {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn is_there(path: &Path) -> Result<bool, ToolError> {
    match std::fs::symlink_metadata(verbatim(path)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        // Then something may well be there.
        Err(error) => Err(io_error(&error)),
    }
}

fn start_winrar(program: &Path, arguments: &[OsString]) -> Result<Child, ToolError> {
    let mut command = Command::new(program);
    // Not the folder with the archive, from which it might load something.
    if let Some(folder) = program.parent() {
        command.current_dir(folder);
    }
    spawn(command.args(arguments))
}

/// WinRAR itself asks before it replaces a file.
fn unpack_arguments(
    archive: &Path,
    to: UnpackTo,
    is_there: impl Fn(&Path) -> Result<bool, ToolError>,
) -> Result<Vec<OsString>, ToolError> {
    let (Some(folder), Some(name)) = (archive.parent(), archive.file_name()) else {
        return Err(ToolError::NotFound);
    };
    let mut folder = match to {
        UnpackTo::Here => folder.to_owned(),
        UnpackTo::OwnFolder => {
            let name: Vec<u16> = name.encode_wide().collect();
            let mut name = unpacked_name(&name);
            // `con.zip` can be there, but no folder `con`.
            if check_new_name(&name).is_err() {
                name = ARCHIVE.encode_utf16().collect();
            }
            free_name(folder, &name, true, is_there)?
        }
    }
    .into_os_string();
    // This tells it that a folder is meant.
    if folder.encode_wide().last() != Some(u16::from(b'\\')) {
        folder.push(r"\");
    }
    Ok(vec!["x".into(), "--".into(), archive.into(), folder])
}

/// Where the path of the archive is in what [`pack_arguments`] returns.
const ARCHIVE_AT: usize = 4;

/// What comes before the files. The archive gets a name that is free, so nothing is added to
/// one that is there.
fn pack_arguments(
    items: &[PathBuf],
    kind: ArchiveKind,
    is_there: impl Fn(&Path) -> Result<bool, ToolError>,
) -> Result<Vec<OsString>, ToolError> {
    let folder = items.first().and_then(|item| item.parent());
    let folder = folder.ok_or(ToolError::NotFound)?;
    let name = match items {
        [one] => one.file_name(),
        _ => folder.file_name(),
    };
    let name = name.unwrap_or(OsStr::new(ARCHIVE)).encode_wide();
    let (kind, ending) = match kind {
        ArchiveKind::Rar => ("-afrar", ".rar"),
        ArchiveKind::Zip => ("-afzip", ".zip"),
    };
    let mut name: Vec<u16> = name.take(LONGEST_NAME - ending.len()).collect();
    // Not half of a character.
    name.pop_if(|last| (0xD800..0xDC00).contains(last));
    name.extend(ending.encode_utf16());
    let archive = free_name(folder, &name, false, is_there)?;
    Ok(vec![
        "a".into(),
        // Not what the person has set for other archives, such as to delete the files.
        "-cfg-".into(),
        kind.into(),
        // The names in the archive begin where the person is.
        "-ep1".into(),
        archive.into_os_string(),
    ])
}

fn free_name(
    folder: &Path,
    name: &[u16],
    is_folder: bool,
    is_there: impl Fn(&Path) -> Result<bool, ToolError>,
) -> Result<PathBuf, ToolError> {
    let path = |name: &[u16]| folder.join(OsString::from_wide(name));
    let first = std::iter::once(path(name));
    let others = (2..MOST_TRIES).map(|n| path(&numbered(name, n, is_folder)));
    for path in first.chain(others) {
        if !is_there(&path)? {
            return Ok(path);
        }
    }
    Err(ToolError::TooMany)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(paths: &[&str]) -> Vec<PathBuf> {
        paths.iter().map(PathBuf::from).collect()
    }

    type Look<'a> = &'a dyn Fn(&Path) -> Result<bool, ToolError>;

    #[expect(clippy::unnecessary_wraps, reason = "looks like the real one")]
    fn nothing(_: &Path) -> Result<bool, ToolError> {
        Ok(false)
    }

    #[test]
    fn paths_arrive_as_they_were_sent() {
        let lone = OsString::from_wide(&[0x43, 0x3A, 0x5C, 0xD800]);
        let mut items = paths(&[r"C:\Ảnh cưới\a b;c.txt", r"\\nas\x\"]);
        items.push(lone.into());
        assert_eq!(decode(&encode(&items)), Some(items));
        // Not whole, or not from the root of a drive.
        for bytes in [&b""[..], b"C\0", b"C\0\0", b"a\0\0\0"] {
            assert_eq!(decode(bytes), None, "{bytes:?}");
        }
    }

    #[test]
    fn unpacking_never_goes_into_a_folder_that_is_there() {
        let archive = Path::new(r"C:\my files\a.tar.gz");
        let there = |path: &Path| Ok(path == Path::new(r"C:\my files\a"));
        let arguments = |to, exists: Look| unpack_arguments(archive, to, exists).unwrap().pop();
        let folder = |path: &str| Some(OsString::from(path));
        assert_eq!(arguments(UnpackTo::Here, &there), folder(r"C:\my files\"));
        assert_eq!(
            arguments(UnpackTo::OwnFolder, &nothing),
            folder(r"C:\my files\a\")
        );
        assert_eq!(
            arguments(UnpackTo::OwnFolder, &there),
            folder(r"C:\my files\a (2)\")
        );
        let arguments = unpack_arguments(Path::new(r"D:\-x.rar"), UnpackTo::Here, nothing);
        assert_eq!(arguments.unwrap(), ["x", "--", r"D:\-x.rar", r"D:\"]);
        let arguments = unpack_arguments(Path::new(r"D:\con.zip"), UnpackTo::OwnFolder, nothing);
        assert_eq!(arguments.unwrap()[3], r"D:\Archive\");
    }

    #[test]
    fn packing_never_changes_an_archive_that_is_there() {
        let archive = |items: &[&str], exists: Look| {
            let arguments = pack_arguments(&paths(items), ArchiveKind::Zip, exists).unwrap();
            arguments[4].clone().into_string().unwrap()
        };
        assert_eq!(archive(&[r"C:\a\b.txt"], &nothing), r"C:\a\b.txt.zip");
        assert_eq!(archive(&[r"C:\a\b", r"C:\a\c"], &nothing), r"C:\a\a.zip");
        assert_eq!(archive(&[r"C:\b", r"C:\c"], &nothing), r"C:\Archive.zip");
        let there = |path: &Path| Ok(path == Path::new(r"C:\a\b.zip"));
        assert_eq!(archive(&[r"C:\a\b"], &there), r"C:\a\b (2).zip");
        let long = format!(r"C:\{}", "n".repeat(255));
        let expected = format!(r"C:\{}.zip", "n".repeat(251));
        assert_eq!(archive(&[&long], &nothing), expected);
        // When nobody can tell, nothing is packed.
        let denied = |_: &Path| Err(ToolError::Other { code: 5 });
        let result = pack_arguments(&paths(&[r"C:\a\b"]), ArchiveKind::Rar, denied);
        assert_eq!(result, Err(ToolError::Other { code: 5 }));
    }

    #[test]
    fn names_that_mean_another_file_go_to_no_program() {
        let tools = WindowsTools::new(r"C:\there is no such program.exe".into());
        for item in [r"C:\a.txt.", r"C:\a ", "a.txt"] {
            let result = tools.run(Tool::Properties, &paths(&[item]));
            assert_eq!(result, Err(ToolError::OddName), "{item}");
        }
    }

    #[test]
    fn a_terminal_needs_a_folder() {
        let missing = std::env::temp_dir().join("fm-win-no-such-folder");
        let tools = WindowsTools::new(PathBuf::new());
        let result = tools.run(Tool::Terminal, &[missing]);
        assert_eq!(result, Err(ToolError::NotFound));
    }
}
