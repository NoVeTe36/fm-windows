//! What the helper does for [`crate::WindowsTools`]: everything for which Windows loads the
//! parts of other programs.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    E_FAIL, ERROR_CANCELLED, ERROR_INVALID_DATA, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Ole::{OleFlushClipboard, OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_AssociationArray, BHID_DataObject, BHID_SFUIObject, CMF_NORMAL, CMIC_MASK_PTINVOKE,
    CMINVOKECOMMANDINFOEX, DEFCONTEXTMENU, GCS_VERBW, IContextMenu, IContextMenu2, IContextMenu3,
    IQueryAssociations, IShellItem, IShellItemArray, OAIF_ALLOW_REGISTRATION, OAIF_EXEC,
    OPENASINFO, SEE_MASK_NOASYNC, SEE_MASK_UNICODE, SHCreateDefaultContextMenu,
    SHCreateItemFromIDList, SHCreateShellItemArrayFromIDLists, SHCreateThreadRef,
    SHGetDesktopFolder, SHMultiFileProperties, SHOP_FILEPATH, SHObjectProperties, SHOpenWithDialog,
    SHSetInstanceExplorer, SHSetThreadRef,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DeleteMenu, DestroyMenu, DispatchMessageW,
    EnumWindows, GetCursorPos, GetForegroundWindow, GetMenuItemCount, GetMenuItemID,
    GetMenuItemInfoW, GetMessageW, GetWindowThreadProcessId, HMENU, IsWindowVisible, MENUITEMINFOW,
    MF_BYPOSITION, MFT_SEPARATOR, MIIM_FTYPE, MSG, PostMessageW, RegisterClassW, SW_SHOWNORMAL,
    SetForegroundWindow, SetTimer, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
    TranslateMessage, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR, WM_NULL,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{BOOL, Error, HSTRING, Interface, PCSTR, PCWSTR, PSTR, Result, w};

use crate::message::show_error;
use crate::shell::{ShellItem, win32};
use crate::tools::decode;

/// The numbers that other programs may give their entries.
const FIRST: u32 = 1;
const LAST: u32 = 0x7FFF;

/// The application has these itself, and takes more care with them.
const LEFT_OUT: [&str; 5] = ["cut", "copy", "paste", "delete", "rename"];

/// How long to stay for something that says neither by a window nor otherwise that it is
/// still busy.
const LINGER: Duration = Duration::from_secs(3);

/// How long a window that is sure to come may need.
const UNTIL_WINDOW: Duration = Duration::from_secs(30);

/// The work of the helper: reads paths from its input, and writes one number once the person
/// can see something, or when that failed. Then it stays until all is closed.
///
/// The argument behind [`crate::SHELL_TOOL`] says what to do.
pub fn run_shell_tool() -> ExitCode {
    let tool = std::env::args().nth(2);
    let mut bytes = Vec::new();
    let items = std::io::stdin()
        .read_to_end(&mut bytes)
        .ok()
        .and_then(|_| decode(&bytes));
    let (Some(tool), Some(items)) = (tool, items) else {
        return fail(&Error::from(ERROR_INVALID_DATA));
    };
    match run(&tool, &items) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(&error),
    }
}

fn fail(error: &Error) -> ExitCode {
    // Zero would say that all is well.
    answer(win32(error.clone()).0.max(1));
    ExitCode::FAILURE
}

/// Only the first answer is read.
fn answer(code: u32) {
    let mut output = std::io::stdout();
    let _ = output.write_all(&code.to_le_bytes());
    let _ = output.flush();
}

fn run(tool: &str, items: &[PathBuf]) -> Result<()> {
    let _ole = Ole::enter()?;
    follow_dark_mode();
    be_counted()?;
    // Finds out what is missing or out of reach before anything shows.
    let shell_items: Vec<_> = items
        .iter()
        .map(|item| ShellItem::new(item))
        .collect::<std::result::Result<_, _>>()
        .map_err(Error::from)?;
    let owner = make_owner()?;
    let stay = match (tool, items) {
        ("open-with", [file]) => open_with(owner, file),
        ("properties", [item]) => {
            come_to_front(owner);
            let path = HSTRING::from(item.as_os_str());
            // SAFETY: The path is null-terminated and outlives the call.
            let shows =
                unsafe { SHObjectProperties(Some(owner), SHOP_FILEPATH, &path, PCWSTR::null()) };
            shows.ok()?;
            answer(0);
            Stay::ForWindow
        }
        ("properties", _) => {
            come_to_front(owner);
            // SAFETY: The shell accepts any array of its own.
            let data: IDataObject =
                unsafe { array(&shell_items)?.BindToHandler(None, &BHID_DataObject) }?;
            // SAFETY: `data` is a data object of the shell.
            unsafe { SHMultiFileProperties(&data, 0) }?;
            answer(0);
            Stay::ForWindow
        }
        ("menu", _) => show_menu(owner, &shell_items, items)?,
        _ => return Err(ERROR_INVALID_DATA.into()),
    };
    match stay {
        Stay::No => {}
        Stay::ForCommand => wait(owner, LINGER, false),
        Stay::ForWindow => wait(owner, UNTIL_WINDOW, true),
    }
    // An entry may have promised data to the clipboard that would be gone with this process.
    // SAFETY: OLE is there on this thread.
    let _ = unsafe { OleFlushClipboard() };
    Ok(())
}

/// Whether something is left to do.
enum Stay {
    No,
    /// Something was started that need not show a window.
    ForCommand,
    /// A window opens soon.
    ForWindow,
}

/// COM with drag and drop and the clipboard, which many parts need, for this thread.
struct Ole(());

impl Ole {
    fn enter() -> Result<Self> {
        // SAFETY: `drop` balances this on the same thread.
        unsafe { OleInitialize(None) }?;
        Ok(Self(()))
    }
}

impl Drop for Ole {
    fn drop(&mut self) {
        // SAFETY: `enter` succeeded on this thread, the only one that has the value.
        unsafe { OleUninitialize() };
    }
}

/// Lets menus be dark when Windows is. There is no documented way, but these two have been
/// the same since 2019, and without them the menu is merely light.
fn follow_dark_mode() {
    const ALLOW_DARK: i32 = 1;
    // SAFETY: Loads a part of Windows from its own folder. The two functions have had these
    // numbers and types since Windows 10 1903, and this app needs Windows 11.
    unsafe {
        let Ok(library) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
        else {
            return;
        };
        if let Some(set_mode) = GetProcAddress(library, PCSTR(135 as *const u8)) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set_mode);
            set_mode(ALLOW_DARK);
        }
        if let Some(flush) = GetProcAddress(library, PCSTR(136 as *const u8)) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
            flush();
        }
    }
}

/// How many threads of the shell need this process, and this thread.
static NEEDED: AtomicI32 = AtomicI32::new(0);

/// Lets the shell count its threads that need this process.
fn be_counted() -> Result<()> {
    let mut reference = None;
    // SAFETY: `NEEDED` lives as long as the process.
    unsafe { SHCreateThreadRef(NEEDED.as_ptr(), &raw mut reference) }?;
    // The shell does not count its own two uses, so this one is never given back.
    let reference = ManuallyDrop::new(reference.ok_or(E_FAIL)?);
    // SAFETY: The reference is there until the process ends.
    unsafe {
        SHSetInstanceExplorer(&*reference);
        SHSetThreadRef(&*reference)
    }
}

/// Stays while the person can see a window or a thread needs this process, and `least` for
/// either to show up. `for_window` says that one window is all this is about.
fn wait(owner: HWND, least: Duration, for_window: bool) {
    let start = Instant::now();
    let mut had_window = false;
    // SAFETY: The window belongs to this thread.
    if unsafe { SetTimer(Some(owner), 1, 100, None) } == 0 {
        return;
    }
    let mut message = MSG::default();
    // SAFETY: `message` is valid during each call.
    while unsafe { GetMessageW(&raw mut message, None, 0, 0) }.0 > 0 {
        // SAFETY: Windows filled in `message`.
        unsafe {
            let _ = TranslateMessage(&raw const message);
            DispatchMessageW(&raw const message);
        }
        let has_window = has_window();
        had_window |= has_window;
        // One is held here.
        let is_needed = NEEDED.load(Ordering::SeqCst) > 1;
        let is_over = start.elapsed() > least || (for_window && had_window);
        if is_over && !is_needed && !has_window {
            return;
        }
    }
}

/// Whether the person can see a window of this process.
fn has_window() -> bool {
    unsafe extern "system" fn look(window: HWND, found: LPARAM) -> BOOL {
        let mut process = 0;
        // SAFETY: Both only ask, and `process` is valid during the call.
        let is_ours = unsafe {
            GetWindowThreadProcessId(window, Some(&raw mut process));
            process == GetCurrentProcessId() && IsWindowVisible(window).as_bool()
        };
        if is_ours {
            // SAFETY: `found` is the address of the variable below, which outlives the search.
            unsafe { *(found.0 as *mut bool) = true };
        }
        (!is_ours).into()
    }
    let mut found = false;
    // SAFETY: `look` treats the number as the address of a `bool`, which it is. Stopping
    // early counts as an error.
    let _ = unsafe { EnumWindows(Some(look), LPARAM((&raw mut found) as isize)) };
    found
}

thread_local! {
    /// Draws and fills the parts of the menu that is open.
    static MENU: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
}

/// A window that nobody sees, where the mouse is. It owns the menu or the dialog.
fn make_owner() -> Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(owner_procedure),
        lpszClassName: w!("fm.shell_tool"),
        ..Default::default()
    };
    let at = mouse();
    // SAFETY: The class and its name are valid during the calls, and the procedure for as
    // long as the process.
    unsafe {
        RegisterClassW(&raw const class);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.lpszClassName,
            w!("fm"),
            WS_POPUP,
            at.x,
            at.y,
            0,
            0,
            None,
            None,
            None,
            None,
        )
    }
}

fn mouse() -> POINT {
    let mut at = POINT::default();
    // SAFETY: `at` is valid during the call. Without an answer it stays at the corner.
    let _ = unsafe { GetCursorPos(&raw mut at) };
    at
}

unsafe extern "system" fn owner_procedure(
    window: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    let is_for_menu = matches!(
        message,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    );
    // Copied, because the menu may send another of these while it handles this one.
    let menu = MENU.with_borrow(Clone::clone).filter(|_| is_for_menu);
    if let Some(menu) = menu {
        if let Ok(menu) = menu.cast::<IContextMenu3>() {
            let mut result = LRESULT(0);
            // SAFETY: Passes on what Windows sent, on the thread that has the menu.
            let done = unsafe { menu.HandleMenuMsg2(message, wide, long, Some(&raw mut result)) };
            if done.is_ok() {
                return result;
            }
        } else if let Ok(menu) = menu.cast::<IContextMenu2>() {
            // SAFETY: As above.
            if unsafe { menu.HandleMenuMsg(message, wide, long) }.is_ok() {
                return LRESULT(if message == WM_INITMENUPOPUP { 0 } else { 1 });
            }
        }
    }
    // SAFETY: Passes on what Windows sent.
    unsafe { DefWindowProcW(window, message, wide, long) }
}

fn array(items: &[ShellItem]) -> Result<IShellItemArray> {
    let items: Vec<*const ITEMIDLIST> = items.iter().map(ShellItem::as_ptr).collect();
    // SAFETY: The items live until the end of the call, which copies them.
    unsafe { SHCreateShellItemArrayFromIDLists(&items) }
}

fn open_with(owner: HWND, file: &std::path::Path) -> Stay {
    let path = HSTRING::from(file.as_os_str());
    let info = OPENASINFO {
        pcszFile: PCWSTR(path.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
    };
    let front = come_to_front(owner);
    answer(0);
    // SAFETY: `info` and the path in it outlive the call, which waits for the person.
    match unsafe { SHOpenWithDialog(Some(owner), &raw const info) } {
        Ok(()) => return Stay::ForCommand,
        Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => {}
        // Nobody listens any more, so it is said here.
        Err(error) => show_error("fm", &error.message()),
    }
    give_back(owner, front);
    Stay::No
}

/// Returns the window that was in front. The application that started this one has the
/// keyboard, so Windows allows it.
fn come_to_front(owner: HWND) -> HWND {
    // SAFETY: The window belongs to this thread. Without the front, the menu stays open when
    // the person clicks elsewhere, which is no harm.
    unsafe {
        let front = GetForegroundWindow();
        let _ = SetForegroundWindow(owner);
        front
    }
}

/// Gives the keyboard back, unless the person has gone elsewhere.
fn give_back(owner: HWND, front: HWND) {
    // SAFETY: Windows checks both windows itself. One that is gone is only an error.
    unsafe {
        if GetForegroundWindow() == owner {
            let _ = SetForegroundWindow(front);
        }
    }
}

/// A menu of Windows, closed when dropped.
struct Popup(HMENU);

impl Drop for Popup {
    fn drop(&mut self) {
        // SAFETY: `CreatePopupMenu` made it, and nothing else destroys it.
        let _ = unsafe { DestroyMenu(self.0) };
    }
}

/// The menu that Explorer would show for these.
fn menu_of(items: &[ShellItem]) -> Result<IContextMenu> {
    // SAFETY: The shell accepts any array of its own.
    let menu = unsafe { array(items)?.BindToHandler(None, &BHID_SFUIObject) };
    if menu.is_ok() {
        return menu;
    }
    // Items of several folders have no folder that could make a menu for them, but all are
    // somewhere below the desktop.
    let first = items.first().ok_or(E_FAIL)?;
    // Without knowing what they are, the menu would have nothing of other programs. Windows
    // itself leaves out what does not fit the others.
    // SAFETY: The item outlives the call, which makes an object of its own.
    let kind: IQueryAssociations = unsafe {
        let first: IShellItem = SHCreateItemFromIDList(first.as_ptr())?;
        first.BindToHandler(None, &BHID_AssociationArray)?
    };
    let items: Vec<*const ITEMIDLIST> = items.iter().map(ShellItem::as_ptr).collect();
    // SAFETY: Hands out a reference to the folder that contains all others.
    let desktop = unsafe { SHGetDesktopFolder() }?;
    let about = DEFCONTEXTMENU {
        psf: ManuallyDrop::new(Some(desktop)),
        cidl: items.len() as u32,
        apidl: items.as_ptr().cast_mut().cast(),
        punkAssociationInfo: ManuallyDrop::new(Some(kind.cast()?)),
        ..Default::default()
    };
    // SAFETY: What `about` points to outlives the call.
    let menu = unsafe { SHCreateDefaultContextMenu(&raw const about) };
    // The call takes its own references.
    drop(ManuallyDrop::into_inner(about.psf));
    drop(ManuallyDrop::into_inner(about.punkAssociationInfo));
    menu
}

fn show_menu(owner: HWND, shell_items: &[ShellItem], items: &[PathBuf]) -> Result<Stay> {
    let menu = menu_of(shell_items)?;
    // SAFETY: Makes an empty menu, which `Popup` destroys.
    let popup = Popup(unsafe { CreatePopupMenu() }?);
    // SAFETY: `popup` is a menu, and the numbers fit into 16 bits.
    let added = unsafe { menu.QueryContextMenu(popup.0, 0, FIRST, LAST, CMF_NORMAL) };
    added.ok()?;
    leave_out(&menu, popup.0);

    MENU.set(Some(menu.clone()));
    let front = come_to_front(owner);
    answer(0);
    let at = mouse();
    let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON).0;
    // SAFETY: The menu and its owner belong to this thread.
    let chosen = unsafe { TrackPopupMenuEx(popup.0, flags, at.x, at.y, owner, None) };
    // SAFETY: Documented to be needed after such a menu. The window belongs to this thread.
    let _ = unsafe { PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0)) };
    let chosen = chosen.0.cast_unsigned();
    let is_chosen = (FIRST..=LAST).contains(&chosen);
    if is_chosen {
        // Still in front, so that a program it starts may come there too.
        invoke(&menu, chosen - FIRST, owner, at, items);
    }
    give_back(owner, front);
    MENU.set(None);
    Ok(if is_chosen {
        Stay::ForCommand
    } else {
        Stay::No
    })
}

/// What goes wrong here, the program behind the entry tells the person itself.
fn invoke(menu: &IContextMenu, number: u32, owner: HWND, at: POINT, items: &[PathBuf]) {
    let folder = items.first().and_then(|item| item.parent());
    let folder = folder.map(|folder| HSTRING::from(folder.as_os_str()));
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: SEE_MASK_UNICODE | SEE_MASK_NOASYNC | CMIC_MASK_PTINVOKE,
        hwnd: owner,
        // A small number in place of a name means the entry with that number.
        lpVerb: PCSTR(number as usize as *const u8),
        lpVerbW: PCWSTR(number as usize as *const u16),
        lpDirectoryW: folder
            .as_ref()
            .map_or(PCWSTR::null(), |folder| PCWSTR(folder.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ptInvoke: at,
        ..Default::default()
    };
    // SAFETY: `info` says by its size that it is the longer form, and what it points to
    // outlives the call. The number is one that the menu gave to an entry.
    let _ = unsafe { menu.InvokeCommand((&raw const info).cast()) };
}

/// Takes out what the application does itself, and lines with nothing between them.
fn leave_out(menu: &IContextMenu, popup: HMENU) {
    // SAFETY: `popup` is a menu of this thread, here and below.
    let count = unsafe { GetMenuItemCount(Some(popup)) };
    let kinds: Vec<_> = (0..count).map(|at| kind(menu, popup, at)).collect();
    for at in superfluous(&kinds).into_iter().rev() {
        // SAFETY: As above. From the last one on, so the others keep their places.
        let _ = unsafe { DeleteMenu(popup, at as u32, MF_BYPOSITION) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Kept,
    LeftOut,
    Line,
}

fn kind(menu: &IContextMenu, popup: HMENU, at: i32) -> Kind {
    let mut info = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE,
        ..Default::default()
    };
    // SAFETY: `info` has its size set and is valid during the call.
    let known = unsafe { GetMenuItemInfoW(popup, at as u32, true, &raw mut info) };
    if known.is_ok() && info.fType.contains(MFT_SEPARATOR) {
        return Kind::Line;
    }
    // SAFETY: `popup` is a menu of this thread.
    let number = unsafe { GetMenuItemID(popup, at) };
    // One that opens another menu has no number.
    if !(FIRST..=LAST).contains(&number) {
        return Kind::Kept;
    }
    let mut name = [0_u16; 128];
    // SAFETY: With this flag the text is wide, and its room is counted in such units. The
    // last one stays a null.
    let named = unsafe {
        menu.GetCommandString(
            (number - FIRST) as usize,
            GCS_VERBW,
            None,
            PSTR(name.as_mut_ptr().cast()),
            name.len() as u32 - 1,
        )
    };
    let end = name.iter().position(|&unit| unit == 0).unwrap_or_default();
    let name = String::from_utf16_lossy(&name[..end]).to_ascii_lowercase();
    if named.is_ok() && LEFT_OUT.contains(&&*name) {
        Kind::LeftOut
    } else {
        Kind::Kept
    }
}

/// The places of what is left out, and of lines that would then be at an end or beside
/// another line.
fn superfluous(kinds: &[Kind]) -> Vec<usize> {
    let mut places = Vec::new();
    let mut line = None;
    let mut has_any = false;
    for (at, kind) in kinds.iter().enumerate() {
        match kind {
            Kind::Kept => {
                has_any = true;
                line = None;
            }
            Kind::LeftOut => places.push(at),
            Kind::Line if has_any && line.is_none() => line = Some(at),
            Kind::Line => places.push(at),
        }
    }
    places.extend(line);
    places.sort_unstable();
    places
}

#[cfg(test)]
mod tests {
    use super::Kind::{Kept, LeftOut, Line};
    use super::*;

    #[test]
    fn no_line_is_left_without_something_on_both_sides() {
        let kinds = [
            Line, Kept, Line, LeftOut, LeftOut, Line, Kept, Line, LeftOut, Line,
        ];
        assert_eq!(superfluous(&kinds), [0, 3, 4, 5, 7, 8, 9]);
        assert_eq!(superfluous(&[Kept, Line, Kept]), Vec::<usize>::new());
        assert_eq!(superfluous(&[LeftOut, Line]), [0, 1]);
        assert_eq!(superfluous(&[]), Vec::<usize>::new());
    }
}
