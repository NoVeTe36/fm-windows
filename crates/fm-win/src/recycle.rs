use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;

use fm_engine::ops::{Disk, OpError, RecycleBin, Recycled};
use fm_engine::{Stop, ui_thread};
use windows::Win32::Foundation::{E_ABORT, HWND, LPARAM, LRESULT, MAX_PATH, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{
    COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_ACCESSDENIED_READONLY,
    COPYENGINE_E_NET_DISCONNECT_SRC, COPYENGINE_E_PATH_NOT_FOUND_SRC,
    COPYENGINE_E_RECYCLE_BIN_NOT_FOUND, COPYENGINE_E_RECYCLE_FORCE_NUKE,
    COPYENGINE_E_RECYCLE_PATH_TOO_LONG, COPYENGINE_E_RECYCLE_SIZE_TOO_BIG,
    COPYENGINE_E_RECYCLE_UNKNOWN_ERROR, COPYENGINE_E_REQUIRES_ELEVATION,
    COPYENGINE_E_SHARING_VIOLATION_SRC, COPYENGINE_E_USER_CANCELLED, FOF_NO_CONNECTED_ELEMENTS,
    FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FOFX_NOCOPYHOOKS,
    FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetClassNameW, HCBT_ACTIVATE, HHOOK, PostMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_CBT, WM_CLOSE,
};
use windows_core::{HRESULT, HSTRING, PCWSTR, Ref, Result as WinResult, implement};

use crate::com::Apartment;
use crate::disk::{WindowsDisk, is_remote};
use crate::file::op_error;
use crate::list::no_dialogs;
use crate::path::survives_clean_up;

/// How many items go to Windows at once.
const MOST: usize = 1000;

/// The Recycle Bin of Windows.
///
/// Windows erases what does not fit there, and sometimes also what would when the bin is
/// full. So it is told to ask before that, and every such question gets a no: the person is
/// asked by the application instead.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShellRecycleBin;

impl RecycleBin for ShellRecycleBin {
    fn recycle(
        &self,
        items: &[PathBuf],
        stop: &Stop,
        on: &mut dyn FnMut(usize, Recycled),
    ) -> Result<(), OpError> {
        ui_thread::assert_not_here();
        let is_stopped = Arc::new(AtomicBool::new(false));
        let wake = Arc::clone(&is_stopped);
        stop.on_stop(Box::new(move || wake.store(true, Ordering::Relaxed)));
        let (results, heard) = mpsc::channel();
        // The shell needs a single-threaded apartment. One of our own keeps what it leaves
        // behind away from other threads.
        thread::scope(|scope| {
            let worker = thread::Builder::new()
                .name("recycle".to_owned())
                .spawn_scoped(scope, move || recycle(items, &is_stopped, &results))
                .map_err(|error| OpError::Other {
                    code: error.raw_os_error().unwrap_or_default() as u32,
                })?;
            // Ends when the thread does, since that drops the other side.
            for (ix, became) in heard {
                on(ix, became);
            }
            worker.join().unwrap_or(Err(OpError::Other { code: 0 }))
        })
    }
}

fn recycle(
    items: &[PathBuf],
    is_stopped: &Arc<AtomicBool>,
    results: &Sender<(usize, Recycled)>,
) -> Result<(), OpError> {
    no_dialogs();
    let _apartment = Apartment::enter().map_err(op_error)?;
    let _no = SayNo::new().map_err(op_error)?;
    let tell = |ix, became| {
        // Fails only when nobody listens any more, and then nobody has to know.
        let _ = results.send((ix, became));
    };
    let mut remote = HashMap::new();
    let mut waiting = Vec::new();
    for (ix, item) in items.iter().enumerate() {
        if is_stopped.load(Ordering::Relaxed) {
            return Err(OpError::Stopped);
        }
        match can_ask_shell(item, &mut remote) {
            Ok(true) => waiting.push(ix),
            Ok(false) => tell(ix, Recycled::WouldErase),
            Err(error) => tell(ix, Recycled::Failed(error)),
        }
    }
    // One item that Windows would erase ends the whole operation, and the rest needs another.
    // So where there is no Recycle Bin at all, items go one by one.
    let mut batch = MOST;
    let mut asked_about = HashSet::new();
    let mut rest = &mut waiting[..];
    while !rest.is_empty() {
        if is_stopped.load(Ordering::Relaxed) {
            return Err(OpError::Stopped);
        }
        let len = batch.min(rest.len());
        let went = Rc::new(Went::new(Arc::clone(is_stopped), results.clone()));
        let performed = perform(items, &rest[..len], &went);
        let mut is_worth_another_try = false;
        if let Some(ix) = went.refused.get() {
            // A full bin makes room only after it failed once.
            is_worth_another_try = went.was_asked.get() && asked_about.insert(ix);
            if !is_worth_another_try {
                went.settle(ix, Recycled::WouldErase);
            }
        }
        let left = rest[..len]
            .iter()
            .filter(|ix| !went.settled.borrow().contains_key(ix))
            .count();
        if left == len && !is_worth_another_try && !is_stopped.load(Ordering::Relaxed) {
            // Without this it would go on for ever.
            let error = performed.err().map_or(OpError::Other { code: 0 }, op_error);
            went.settle(rest[0], Recycled::Failed(error));
        }
        batch = if left == 0 { MOST.min(batch * 2) } else { 1 };
        // What is settled goes to the front and out of sight.
        let settled = went.settled.borrow();
        rest[..len].sort_by_key(|ix| (!settled.contains_key(ix), *ix));
        let done = rest[..len].partition_point(|ix| settled.contains_key(ix));
        rest = &mut rest[done..];
    }
    Ok(())
}

/// Whether the shell would keep the item and would understand which one is meant.
fn can_ask_shell(item: &Path, remote: &mut HashMap<PathBuf, bool>) -> Result<bool, OpError> {
    // Fails for what is not there, before anything else is said about it.
    WindowsDisk.facts(item)?;
    let is_server = matches!(
        item.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
    );
    let is_too_long = item.as_os_str().encode_wide().count() >= MAX_PATH as usize;
    let Some(parent) = item.parent() else {
        return Ok(false);
    };
    // Written without the prefix, the shell would perhaps mean another file.
    let units: Vec<u16> = item.as_os_str().encode_wide().collect();
    let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
    let plain = units.strip_prefix(prefix.as_slice()).unwrap_or(&units);
    let plain = PathBuf::from(OsString::from_wide(plain));
    if is_server || is_too_long || !survives_clean_up(&plain) {
        return Ok(false);
    }
    if let Some(is_remote) = remote.get(parent) {
        return Ok(!is_remote);
    }
    let is_remote = is_remote(parent)?;
    remote.insert(parent.to_owned(), is_remote);
    Ok(!is_remote)
}

/// Lets Windows recycle the items at `which`, and hears in `went` what became of them.
fn perform(items: &[PathBuf], which: &[usize], went: &Rc<Went>) -> WinResult<()> {
    // SAFETY: This thread is in an apartment, here and below.
    let operation: IFileOperation =
        unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER) }?;
    let flags = FOFX_RECYCLEONDELETE
        | FOF_NOCONFIRMATION
        // Asks before it erases, in spite of the line above.
        | FOF_WANTNUKEWARNING
        | FOF_NOERRORUI
        | FOF_SILENT
        // Only what was named: Windows would take the folder of a saved web page along.
        | FOF_NO_CONNECTED_ELEMENTS
        // Keeps parts of other programs out of this one.
        | FOFX_NOCOPYHOOKS;
    // SAFETY: As above.
    unsafe { operation.SetOperationFlags(flags) }?;
    let mut is_empty = true;
    for ix in which {
        let item = match shell_item(&items[*ix]) {
            Ok(item) => item,
            Err(became) => {
                went.settle(*ix, became);
                continue;
            }
        };
        went.names.borrow_mut().insert(item.1, *ix);
        // SAFETY: As above.
        unsafe { operation.DeleteItem(&item.0, None) }?;
        is_empty = false;
    }
    if is_empty {
        return Ok(());
    }
    let sink: IFileOperationProgressSink = Sink(Rc::clone(went)).into();
    // SAFETY: As above. The operation keeps the sink alive for as long as it needs it.
    unsafe {
        operation.Advise(&sink)?;
        operation.PerformOperations()
    }
}

/// The item as the shell knows it, and its path there.
fn shell_item(path: &Path) -> Result<(IShellItem, OsString), Recycled> {
    let failed = |error| Recycled::Failed(op_error(error));
    // SAFETY: The path is null-terminated and outlives the call.
    let item: IShellItem =
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None) }
            .map_err(failed)?;
    let name = file_path(&item).map_err(failed)?;
    if !name.eq_ignore_ascii_case(path) {
        // Another way to write the same path is fine, another file is not.
        let ours = WindowsDisk.facts(path).map_err(Recycled::Failed)?;
        let theirs = WindowsDisk.facts(Path::new(&name)).map(|facts| facts.id);
        if ours.id.is_none() || theirs != Ok(ours.id) {
            return Err(Recycled::WouldErase);
        }
    }
    Ok((item, name))
}

fn file_path(item: &IShellItem) -> WinResult<OsString> {
    // SAFETY: The item is valid. The name is null-terminated, and is freed once, after it was
    // copied.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = OsString::from_wide(name.as_wide());
        CoTaskMemFree(Some(name.as_ptr().cast()));
        Ok(path)
    }
}

/// What became of the items of one operation.
struct Went {
    names: RefCell<HashMap<OsString, usize>>,
    settled: RefCell<HashMap<usize, Recycled>>,
    /// The item that is on its way.
    current: Cell<Option<usize>>,
    /// The item that Windows wanted to erase, which ended the operation.
    refused: Cell<Option<usize>>,
    /// Whether it asked about that item, and not just said so.
    was_asked: Cell<bool>,
    is_stopped: Arc<AtomicBool>,
    results: Sender<(usize, Recycled)>,
}

impl Went {
    fn new(is_stopped: Arc<AtomicBool>, results: Sender<(usize, Recycled)>) -> Self {
        Self {
            names: RefCell::default(),
            settled: RefCell::default(),
            current: Cell::default(),
            refused: Cell::default(),
            was_asked: Cell::default(),
            is_stopped,
            results,
        }
    }

    fn settle(&self, ix: usize, became: Recycled) {
        if self.settled.borrow_mut().insert(ix, became).is_none() {
            let _ = self.results.send((ix, became));
        }
    }

    fn go_on(&self) -> WinResult<()> {
        if self.is_stopped.load(Ordering::Relaxed) {
            Err(E_ABORT.into())
        } else {
            Ok(())
        }
    }

    fn position(&self, item: Ref<IShellItem>) -> Option<(usize, OsString)> {
        let path = file_path(item.ok().ok()?).ok()?;
        let ix = *self.names.borrow().get(&path)?;
        Some((ix, path))
    }
}

/// Windows calls this before and after each item. An error before one ends everything.
#[implement(IFileOperationProgressSink)]
struct Sink(Rc<Went>);

impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PreDeleteItem(&self, flags: u32, item: Ref<IShellItem>) -> WinResult<()> {
        self.0.go_on()?;
        SAID_NO.set(false);
        if let Some((ix, _)) = self.0.position(item) {
            self.0.current.set(Some(ix));
        }
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            // It would be gone for good.
            self.0.refused.set(self.0.current.get());
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        result: HRESULT,
        new: Ref<IShellItem>,
    ) -> WinResult<()> {
        if result.is_err() && SAID_NO.take() {
            self.0.refused.set(self.0.current.get());
            self.0.was_asked.set(true);
            return Ok(());
        }
        // Anything else is inside of a folder that was named.
        let Some((ix, path)) = self.0.position(item) else {
            return Ok(());
        };
        let is_there = || WindowsDisk.facts(Path::new(&path)).is_ok();
        let became = if result.is_err() {
            match result {
                E_ABORT | COPYENGINE_E_USER_CANCELLED => return Ok(()),
                COPYENGINE_E_RECYCLE_BIN_NOT_FOUND
                | COPYENGINE_E_RECYCLE_FORCE_NUKE
                | COPYENGINE_E_RECYCLE_PATH_TOO_LONG
                | COPYENGINE_E_RECYCLE_SIZE_TOO_BIG
                | COPYENGINE_E_RECYCLE_UNKNOWN_ERROR => Recycled::WouldErase,
                error => Recycled::Failed(copy_engine_error(error)),
            }
        } else if new.is_some() {
            Recycled::Done
        } else if is_there() {
            // Passed over without a word. Whoever counts what is left finds it.
            return Ok(());
        } else {
            Recycled::Erased
        };
        self.0.settle(ix, became);
        Ok(())
    }

    fn UpdateProgress(&self, _: u32, _: u32) -> WinResult<()> {
        self.0.go_on()
    }

    fn StartOperations(&self) -> WinResult<()> {
        Ok(())
    }

    fn FinishOperations(&self, _: HRESULT) -> WinResult<()> {
        Ok(())
    }

    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }

    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }

    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn ResetTimer(&self) -> WinResult<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> WinResult<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> WinResult<()> {
        Ok(())
    }
}

thread_local! {
    /// Whether a question of Windows was turned down since this was last looked at.
    static SAID_NO: Cell<bool> = const { Cell::new(false) };
}

/// Closes every dialog that comes up on this thread, which means "no" to what it asks.
struct SayNo(HHOOK);

impl SayNo {
    fn new() -> WinResult<Self> {
        // SAFETY: The hook is for this thread alone, where `close_dialog` lives as long as the
        // program. It goes away with the value, which cannot leave the thread.
        unsafe { SetWindowsHookExW(WH_CBT, Some(close_dialog), None, GetCurrentThreadId()) }
            .map(Self)
    }
}

impl Drop for SayNo {
    fn drop(&mut self) {
        // SAFETY: The hook was set by `new` and is removed once.
        if let Err(error) = unsafe { UnhookWindowsHookEx(self.0) } {
            eprintln!("cannot remove a hook: {error}");
        }
    }
}

/// Windows calls this when a window of the thread is about to be activated, among others.
unsafe extern "system" fn close_dialog(code: i32, window: WPARAM, more: LPARAM) -> LRESULT {
    /// The class of all dialogs, as documented.
    const DIALOG: [u16; 6] = [
        b'#' as u16,
        b'3' as u16,
        b'2' as u16,
        b'7' as u16,
        b'7' as u16,
        b'0' as u16,
    ];
    if code == HCBT_ACTIVATE as i32 {
        let dialog = HWND(window.0 as *mut _);
        let mut class = [0; 8];
        // SAFETY: For this code the first argument is a window. The class is written within
        // the slice.
        let len = unsafe { GetClassNameW(dialog, &mut class) };
        if class.get(..len as usize) == Some(&DIALOG) {
            // SAFETY: The message carries no pointers. If it cannot be sent, the dialog stays,
            // and the person can answer it.
            if unsafe { PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok() {
                SAID_NO.set(true);
            }
        }
    }
    // SAFETY: Hands on what came in.
    unsafe { CallNextHookEx(None, code, window, more) }
}

/// The shell has numbers of its own for what went wrong.
fn copy_engine_error(error: HRESULT) -> OpError {
    match error {
        COPYENGINE_E_ACCESS_DENIED_SRC
        | COPYENGINE_E_ACCESSDENIED_READONLY
        | COPYENGINE_E_REQUIRES_ELEVATION => OpError::AccessDenied,
        COPYENGINE_E_SHARING_VIOLATION_SRC => OpError::InUse,
        COPYENGINE_E_PATH_NOT_FOUND_SRC => OpError::NotFound,
        COPYENGINE_E_NET_DISCONNECT_SRC => OpError::Disconnected,
        error => op_error(error.into()),
    }
}
