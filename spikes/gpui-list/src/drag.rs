//! Drags files out of the window. GPUI 0.3.0 has no such call on Windows, so this one goes
//! through OLE. All FFI of this program is here.

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, IDropSource,
};
use windows::Win32::UI::Shell::{DROPFILES, SHCreateDataObject, SHDoDragDrop};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEffect {
    /// Cancelled, refused, or moved by the target itself, which Explorer reports the same way.
    None,
    Copy,
    Move,
}

#[derive(Debug)]
pub enum DragError {
    Empty,
    Windows(windows::core::Error),
}

impl std::fmt::Display for DragError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("no file to drag"),
            Self::Windows(error) => write!(f, "Windows refused the drag: {error}"),
        }
    }
}

impl From<windows::core::Error> for DragError {
    fn from(error: windows::core::Error) -> Self {
        Self::Windows(error)
    }
}

/// Lets the user drop `paths` anywhere, and returns when they have dropped or cancelled.
///
/// Call it on the window's thread, from a task that holds no borrow of `App`: Windows runs its own
/// message loop inside, and the window keeps drawing through it.
pub fn drag_files(paths: &[PathBuf]) -> Result<DropEffect, DragError> {
    let bytes = pack_hdrop(paths)?;
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: every argument is optional and left out.
    let data: IDataObject = unsafe { SHCreateDataObject(None, None, None) }?;
    let memory = global_copy(&bytes)?;
    let medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: memory },
        pUnkForRelease: std::mem::ManuallyDrop::new(None),
    };
    // SAFETY: `format` and `medium` are live and agree on TYMED_HGLOBAL. With `true`, a successful
    // call takes ownership of `memory`.
    if let Err(error) = unsafe { data.SetData(&format, &medium, true) } {
        // SAFETY: SetData failed, so `memory` is still ours, and nothing else refers to it.
        let _ = unsafe { GlobalFree(Some(memory)) };
        return Err(error.into());
    }

    let allowed = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0);
    // SAFETY: `data` outlives the call. With no drop source, the shell supplies a standard one.
    let effect = unsafe { SHDoDragDrop(None, &data, None::<&IDropSource>, allowed) }?;
    Ok(match effect {
        DROPEFFECT_COPY => DropEffect::Copy,
        DROPEFFECT_MOVE => DropEffect::Move,
        _ => DropEffect::None,
    })
}

/// A `DROPFILES` header, then each path ended by NUL, then one more NUL.
fn pack_hdrop(paths: &[PathBuf]) -> Result<Vec<u8>, DragError> {
    if paths.is_empty() {
        return Err(DragError::Empty);
    }
    let header = size_of::<DROPFILES>() as u32;
    let wide = 1_u32;
    let mut bytes = Vec::new();
    // pFiles, pt.x, pt.y, fNC, fWide
    for field in [header, 0, 0, 0, wide] {
        bytes.extend(field.to_le_bytes());
    }
    for path in paths {
        bytes.extend(path.as_os_str().encode_wide().flat_map(u16::to_le_bytes));
        bytes.extend([0; 2]);
    }
    bytes.extend([0; 2]);
    Ok(bytes)
}

fn global_copy(bytes: &[u8]) -> Result<HGLOBAL, windows::core::Error> {
    // SAFETY: takes no pointers; the block returned is owned here until the caller gives it away.
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }?;
    // SAFETY: `memory` was just allocated and is not locked elsewhere.
    let target = unsafe { GlobalLock(memory) };
    if target.is_null() {
        let error = windows::core::Error::from_thread();
        // SAFETY: `memory` is unlocked and nothing else refers to it.
        let _ = unsafe { GlobalFree(Some(memory)) };
        return Err(error);
    }
    // SAFETY: `target` is writable for the `bytes.len()` bytes allocated and cannot overlap `bytes`.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast(), bytes.len()) };
    // SAFETY: pairs with the GlobalLock above. It reports "not locked any more" as an error.
    let _ = unsafe { GlobalUnlock(memory) };
    Ok(memory)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn two_paths_make_a_double_nul_terminated_wide_list() {
        let bytes = pack_hdrop(&[PathBuf::from(r"C:\a.txt"), PathBuf::from(r"C:\ệ.txt")]).unwrap();
        assert_eq!(word(&bytes, 0), 20, "the list starts right after DROPFILES");
        assert_eq!(word(&bytes, 16), 1, "fWide");
        let wide: Vec<u16> = bytes[20..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        assert_eq!(
            String::from_utf16(&wide).unwrap(),
            "C:\\a.txt\0C:\\ệ.txt\0\0"
        );
    }

    #[test]
    fn nothing_to_drag_is_an_error() {
        assert!(matches!(pack_hdrop(&[]), Err(DragError::Empty)));
    }
}
