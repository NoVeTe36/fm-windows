use std::path::{Path, PathBuf};

use fm_engine::ops::{Kind, OpError};
use fm_engine::{Movie, Picture, PreviewError, PreviewSource, Stop, ui_thread};
use windows::Win32::Globalization::{CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, OPEN_EXISTING, ReadFile,
};

use crate::disk::SHARE_ALL;
use crate::file::{File, op_error};
use crate::list::no_dialogs;
use crate::movie;
use crate::picture::decode_apart;

const BLOCK: usize = 64 * 1024;

/// Any of these says that reading would fetch the file from somewhere else.
const ONLINE: u32 = FILE_ATTRIBUTE_OFFLINE.0
    | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;

/// Reads real files. Others can write, rename and erase them meanwhile.
#[derive(Clone, Debug)]
pub struct WindowsPreview {
    helper: PathBuf,
}

impl WindowsPreview {
    /// `helper` is the program that is started for each picture or page, with [`crate::DECODE_PICTURE`] as
    /// its first argument. It has to call [`crate::decode_picture`] then.
    pub fn new(helper: PathBuf) -> Self {
        Self { helper }
    }
}

impl PreviewSource for WindowsPreview {
    fn read(&self, path: &Path, limit: u64, stop: &Stop) -> Result<Vec<u8>, PreviewError> {
        ui_thread::assert_not_here();
        no_dialogs();
        read_start(&open(path)?, limit, stop)
    }

    fn system_text(&self, bytes: &[u8]) -> Option<String> {
        ui_thread::assert_not_here();
        if bytes.is_empty() {
            return Some(String::new());
        }
        let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
        // Never more units than bytes.
        let mut units = vec![0; bytes.len()];
        // SAFETY: Both slices are valid during the call.
        let len = unsafe { MultiByteToWideChar(CP_ACP, flags, bytes, Some(&mut units)) };
        let units = units.get(..usize::try_from(len).ok()?)?;
        (!units.is_empty()).then(|| String::from_utf16_lossy(units))
    }

    fn picture(
        &self,
        bytes: Vec<u8>,
        within: (u32, u32),
        stop: &Stop,
    ) -> Result<Picture, PreviewError> {
        ui_thread::assert_not_here();
        decode_apart(&self.helper, &bytes, within, stop)
    }

    fn movie(&self, path: &Path, within: (u32, u32), stop: &Stop) -> Result<Movie, PreviewError> {
        ui_thread::assert_not_here();
        no_dialogs();
        let file = open(path)?;
        let start = read_start(&file, 64, stop)?;
        movie::open(&self.helper, &file, &start, within, stop)
    }
}

/// Opens a file whose content is on this drive.
fn open(path: &Path) -> Result<File, PreviewError> {
    let open = |more| {
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_NO_RECALL | more;
        File::open_with(path, FILE_GENERIC_READ.0, SHARE_ALL, OPEN_EXISTING, flags)
    };
    // First the thing itself, so that neither a link nor a cloud is followed.
    let file = open(FILE_FLAG_OPEN_REPARSE_POINT).map_err(preview_error)?;
    let facts = file.facts().map_err(preview_error)?;
    if facts.kind != Kind::File {
        return Err(PreviewError::NotSupported);
    }
    if facts.attributes & ONLINE != 0 {
        return Err(PreviewError::OnlineOnly);
    }
    if facts.attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
        return Ok(file);
    }
    // The content of a file that Windows has compressed, for one, comes only this way.
    let whole = open(Default::default()).map_err(preview_error)?;
    let now = whole.facts().map_err(preview_error)?;
    if now.attributes & ONLINE != 0 {
        return Err(PreviewError::OnlineOnly);
    }
    if facts.id.is_none() || now.id != facts.id {
        return Err(PreviewError::NotSupported);
    }
    Ok(whole)
}

fn read_start(file: &File, limit: u64, stop: &Stop) -> Result<Vec<u8>, PreviewError> {
    let limit = usize::try_from(limit).map_err(|_| PreviewError::TooLarge)?;
    let mut content = Vec::new();
    while content.len() < limit {
        if stop.is_stopped() {
            return Err(PreviewError::Stopped);
        }
        let start = content.len();
        content.resize(limit.min(start + BLOCK), 0);
        let mut read = 0;
        // SAFETY: The handle is open, and `read` is valid during the call.
        unsafe {
            ReadFile(
                file.handle(),
                Some(&mut content[start..]),
                Some(&raw mut read),
                None,
            )
        }
        .map_err(|error| preview_error(op_error(error)))?;
        content.truncate(start + read as usize);
        if read == 0 {
            break;
        }
    }
    Ok(content)
}

fn preview_error(error: OpError) -> PreviewError {
    match error {
        OpError::NotFound | OpError::Disconnected => PreviewError::NotFound,
        OpError::AccessDenied => PreviewError::AccessDenied,
        OpError::InUse => PreviewError::InUse,
        OpError::Other { code } => PreviewError::Other { code },
        _ => PreviewError::NotSupported,
    }
}
