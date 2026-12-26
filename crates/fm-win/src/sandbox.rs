//! Runs a program that can reach neither files nor the network, for work on data that
//! nobody vouches for.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use fm_engine::{PreviewError, Stop};
use windows::Win32::Foundation::{
    DUPLICATE_HANDLE_OPTIONS, DuplicateHandle, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS,
    SetHandleInformation,
};
use windows::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows::Win32::Security::{FreeSid, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES};
use windows::Win32::Storage::FileSystem::FILE_GENERIC_READ;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
use windows::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
    UpdateProcThreadAttribute,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use crate::file::File;

/// Windows keeps a folder and a registry key of this name for the person.
const NAME: PCWSTR = w!("fm.preview");

/// Held while a process is started. A pipe for one child can be inherited by any other that
/// starts at the same moment, and would then stay open for as long as that one lives.
pub(crate) static STARTING: Mutex<()> = Mutex::new(());

const MOST_MEMORY: usize = 512 * 1024 * 1024;

/// `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED`, which the crate does not have.
const NO_CHILDREN: u32 = 1;

/// Gives `input` to `program` and returns what it writes, but no more than `most` bytes.
/// Whatever the program does, it is gone when this returns.
///
/// It has no rights of its own, cannot start another program, gets nothing but the two ends
/// of its pipes, and is ended after `time` or by `stop`.
pub(crate) fn run(
    program: &Path,
    arguments: &str,
    input: &[u8],
    most: usize,
    time: Duration,
    stop: &Stop,
) -> Result<Vec<u8>, PreviewError> {
    let starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    let (their_input, to_them) = pipe(End::Read).map_err(error)?;
    let (from_them, their_output) = pipe(End::Write).map_err(error)?;
    let job = Job::new().map_err(error)?;
    start(program, arguments, &their_input, &their_output, None, &job).map_err(error)?;
    // Now only the program holds these ends, so its own end is the end of the pipes.
    drop((their_input, their_output));
    drop(starting);

    // `stop` comes from the thread of the window, which leaves everything else to `watch`.
    let (tell, told) = mpsc::channel();
    let stopped = tell.clone();
    stop.on_stop(Box::new(move || {
        let _ = stopped.send(());
    }));
    let mut output = Vec::new();
    let job = &job;
    let is_late = thread::scope(|scope| {
        let thread = || thread::Builder::new().name("picture".to_owned());
        let watch = thread().spawn_scoped(scope, move || {
            let answer = told.recv_timeout(time);
            job.end();
            answer == Err(RecvTimeoutError::Timeout)
        });
        let write = thread().spawn_scoped(scope, move || {
            // It may well end without having read all of it.
            let _ = std::fs::File::from(to_them).write_all(input);
        });
        let watch = watch
            .and_then(|watch| write.map(|_| watch))
            .map_err(|error| {
                // Without it, one of the threads that did start could wait for ever.
                job.end();
                let _ = tell.send(());
                PreviewError::Other {
                    code: error.raw_os_error().unwrap_or_default().cast_unsigned(),
                }
            })?;
        let mut from_them = std::fs::File::from(from_them).take(most as u64);
        // An error leaves less than expected, which the caller notices.
        let _ = from_them.read_to_end(&mut output);
        // That was all, or more than it may write.
        let _ = tell.send(());
        Ok(watch.join().unwrap_or(true))
    })?;
    if stop.is_stopped() {
        Err(PreviewError::Stopped)
    } else if is_late {
        Err(PreviewError::TooSlow)
    } else {
        Ok(output)
    }
}

/// A locked-in program that works for as long as this lives, on one open file.
pub(crate) struct Running {
    /// What it reads.
    pub(crate) input: std::fs::File,
    /// What it writes.
    pub(crate) output: std::fs::File,
    /// Ends it when dropped.
    pub(crate) job: Job,
}

/// Starts `program` with the same limits as [`run`], but without an end. Besides its pipes it
/// gets `file`, only for reading, and the number of that handle as its last argument.
pub(crate) fn start_with(
    program: &Path,
    arguments: &str,
    file: &File,
) -> windows::core::Result<Running> {
    let starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    let (their_input, input) = pipe(End::Read)?;
    let (output, their_output) = pipe(End::Write)?;
    let file = for_child(file)?;
    let job = Job::new()?;
    let arguments = format!("{arguments} {}", file.as_raw_handle() as usize);
    start(
        program,
        &arguments,
        &their_input,
        &their_output,
        Some(&file),
        &job,
    )?;
    drop((their_input, their_output, file));
    drop(starting);
    Ok(Running {
        input: input.into(),
        output: output.into(),
        job,
    })
}

/// The same file, for a child that may only read it.
fn for_child(file: &File) -> windows::core::Result<OwnedHandle> {
    let mut copy = HANDLE::default();
    // SAFETY: Both processes are this one, the file is open, and `copy` is valid during the
    // call.
    unsafe {
        let this = GetCurrentProcess();
        DuplicateHandle(
            this,
            file.handle(),
            this,
            &raw mut copy,
            FILE_GENERIC_READ.0,
            true,
            DUPLICATE_HANDLE_OPTIONS(0),
        )?;
        // The handle is new, and nothing else closes it.
        Ok(OwnedHandle::from_raw_handle(copy.0))
    }
}

pub(crate) fn error(error: windows::core::Error) -> PreviewError {
    PreviewError::Other {
        code: error.code().0 as u32,
    }
}

/// Which end of a pipe a child gets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Read,
    Write,
}

/// The reading and the writing end. Only the one for the child can be inherited.
fn pipe(theirs: End) -> windows::core::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    // SAFETY: The pointers are valid during the call.
    unsafe {
        CreatePipe(
            &raw mut read,
            &raw mut write,
            Some(&raw const attributes),
            1 << 16,
        )
    }?;
    // SAFETY: Both handles are new, and nothing else closes them.
    let ends = unsafe {
        (
            OwnedHandle::from_raw_handle(read.0),
            OwnedHandle::from_raw_handle(write.0),
        )
    };
    let end = if theirs == End::Read { read } else { write };
    // SAFETY: The handle is open.
    unsafe {
        SetHandleInformation(
            end,
            HANDLE_FLAG_INHERIT.0,
            HANDLE_FLAGS(HANDLE_FLAG_INHERIT.0),
        )
    }?;
    Ok(ends)
}

/// Holds one process and ends it when it is closed, also when this program is killed.
pub(crate) struct Job(OwnedHandle);

impl Job {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: Makes a job without a name. The new handle has no other owner.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(CreateJobObjectW(None, None)?.0) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = MOST_MEMORY;
        // SAFETY: The handle is open, and the pointer and size describe `limits`, which has
        // the type that belongs to the class.
        unsafe {
            SetInformationJobObject(
                job.handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        }?;
        Ok(job)
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub(crate) fn end(&self) {
        // SAFETY: The handle is open. An empty job is no error that matters.
        let _ = unsafe { TerminateJobObject(self.handle(), 1) };
    }
}

/// Who the program is for Windows: nobody with any rights.
struct Identity(PSID);

impl Identity {
    fn new() -> windows::core::Result<Self> {
        /// Whether the profile is known to be there. Making it once more would disturb a
        /// program that is being started with it right then.
        static IS_MADE: Mutex<bool> = Mutex::new(false);
        let mut is_made = IS_MADE.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: The string is a constant.
        let derive = || unsafe { DeriveAppContainerSidFromAppContainerName(NAME) };
        if *is_made {
            return derive().map(Self);
        }
        // SAFETY: The strings are constants.
        let made = unsafe { CreateAppContainerProfile(NAME, NAME, NAME, None) };
        // Nearly always it is there already.
        let sid = made.or_else(|_| derive())?;
        *is_made = true;
        Ok(Self(sid))
    }
}

impl Drop for Identity {
    fn drop(&mut self) {
        // SAFETY: Windows allocated it for `new`, and nothing else frees it.
        unsafe { FreeSid(self.0) };
    }
}

/// What a new process gets besides the usual. It points to values that have to stay where
/// they are for as long as it lives.
struct Attributes(Vec<u64>);

impl Attributes {
    fn new(count: u32) -> windows::core::Result<Self> {
        let mut len = 0;
        // SAFETY: Only asks for the size, which it does by failing.
        let _ = unsafe { InitializeProcThreadAttributeList(None, count, None, &raw mut len) };
        let mut list = vec![0_u64; len.div_ceil(size_of::<u64>())];
        let list_pointer = LPPROC_THREAD_ATTRIBUTE_LIST(list.as_mut_ptr().cast());
        // SAFETY: `list` has the size that Windows asked for.
        unsafe {
            InitializeProcThreadAttributeList(Some(list_pointer), count, None, &raw mut len)
        }?;
        Ok(Self(list))
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.0.as_mut_ptr().cast())
    }

    /// # Safety
    ///
    /// `value` must have the type that belongs to `attribute`, and stay valid until `self`
    /// is dropped.
    unsafe fn set<T: ?Sized>(&mut self, attribute: u32, value: &T) -> windows::core::Result<()> {
        // SAFETY: The list is initialized, and the pointer and size describe `value`.
        unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                attribute as usize,
                Some(std::ptr::from_ref(value).cast()),
                size_of_val(value),
                None,
                None,
            )
        }
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: `new` initialized the list.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

fn start(
    program: &Path,
    arguments: &str,
    input: &OwnedHandle,
    output: &OwnedHandle,
    file: Option<&OwnedHandle>,
    job: &Job,
) -> windows::core::Result<()> {
    let identity = Identity::new()?;
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: identity.0,
        ..Default::default()
    };
    let (input, output) = (
        HANDLE(input.as_raw_handle()),
        HANDLE(output.as_raw_handle()),
    );
    let mut handles = vec![input, output];
    handles.extend(file.map(|file| HANDLE(file.as_raw_handle())));
    let mut attributes = Attributes::new(3)?;
    // SAFETY: The types are those that Windows documents for these attributes, and all three
    // values outlive `attributes`, which is dropped before them.
    unsafe {
        attributes.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &capabilities)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles[..])?;
        attributes.set(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &NO_CHILDREN)?;
    }
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: input,
            hStdOutput: output,
            hStdError: HANDLE(null_mut()),
            ..Default::default()
        },
        lpAttributeList: attributes.list(),
    };
    let mut command: Vec<u16> = std::iter::once(u16::from(b'"'))
        .chain(program.as_os_str().encode_wide())
        .chain("\" ".encode_utf16())
        .chain(arguments.encode_utf16())
        .chain([0])
        .collect();
    let program = HSTRING::from(program);
    let folder = HSTRING::from(&*system_folder(|path| {
        // SAFETY: The slice is valid during the call.
        unsafe { GetSystemDirectoryW(path) }
    }));
    let mut environment = environment();
    let mut process = PROCESS_INFORMATION::default();
    // A console would need another process.
    let flags = EXTENDED_STARTUPINFO_PRESENT
        | CREATE_SUSPENDED
        | CREATE_UNICODE_ENVIRONMENT
        | DETACHED_PROCESS;
    // SAFETY: All strings are null-terminated, `environment` ends with two nulls, and
    // `startup` says by its size that it has the attributes. Everything outlives the call.
    unsafe {
        CreateProcessW(
            &program,
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            true,
            flags,
            Some(environment.as_mut_ptr().cast_const().cast()),
            &folder,
            &raw const startup.StartupInfo,
            &raw mut process,
        )
    }?;
    // SAFETY: Both handles are new, and nothing else closes them.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(process.hProcess.0),
            OwnedHandle::from_raw_handle(process.hThread.0),
        )
    };
    let handle = HANDLE(process.as_raw_handle());
    // SAFETY: Both handles are open. The process has not run yet.
    let held = unsafe { AssignProcessToJobObject(job.handle(), handle) };
    if let Err(error) = held {
        // SAFETY: The handle is open.
        let _ = unsafe { TerminateProcess(handle, 1) };
        return Err(error);
    }
    // SAFETY: The handle is open. This lets the one thread go for the first time.
    unsafe { ResumeThread(HANDLE(thread.as_raw_handle())) };
    Ok(())
}

/// Nothing that says who the person is or what else runs here.
fn environment() -> Vec<u16> {
    let windows = system_folder(|path| {
        // SAFETY: The slice is valid during the call.
        unsafe { GetWindowsDirectoryW(path) }
    });
    let mut variables = Vec::new();
    // Windows does not start a locked-in program without the first one, and puts the folder
    // that belongs to the profile in its place.
    for name in ["LOCALAPPDATA=", "SystemRoot="] {
        variables.extend(name.encode_utf16());
        variables.extend(windows.as_os_str().encode_wide());
        variables.push(0);
    }
    variables.push(0);
    variables
}

fn system_folder(ask: impl Fn(Option<&mut [u16]>) -> u32) -> PathBuf {
    let mut path = [0; 260];
    let len = ask(Some(&mut path)) as usize;
    OsString::from_wide(path.get(..len).unwrap_or_default()).into()
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::GENERIC_WRITE;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, OPEN_EXISTING,
    };

    use super::*;

    #[test]
    fn a_child_cannot_write_to_its_file() {
        use std::io::{Read, Write};
        let path = std::env::temp_dir().join(format!("fm-child-{}", std::process::id()));
        std::fs::write(&path, "x").unwrap();
        let access = FILE_GENERIC_READ.0 | GENERIC_WRITE.0;
        let flags = FILE_FLAGS_AND_ATTRIBUTES(0);
        let file = File::open(&path, access, FILE_SHARE_READ, OPEN_EXISTING, flags).unwrap();
        let mut child = std::fs::File::from(for_child(&file).unwrap());
        let mut byte = [0];
        assert_eq!(child.read(&mut byte).unwrap(), 1);
        assert!(child.write(b"y").is_err());
        drop((file, child));
        assert_eq!(std::fs::read(&path).unwrap(), b"x");
        std::fs::remove_file(path).unwrap();
    }
}
