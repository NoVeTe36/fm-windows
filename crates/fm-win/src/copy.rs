use std::ffi::c_void;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use fm_engine::ops::{Copied, Disk, Facts, IfThere, Kind, OpError};
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Storage::FileSystem::{
    COPY_FILE_COPY_SYMLINK, COPY_FILE_FAIL_IF_EXISTS, COPYFILE2_CALLBACK_CHUNK_FINISHED,
    COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE, COPYFILE2_MESSAGE_ACTION,
    COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE, CREATE_NEW, CopyFile2, DELETE,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_ATTRIBUTES, FlushFileBuffers, MAXIMUM_REPARSE_DATA_BUFFER_SIZE, ReOpenFile,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};

use crate::disk::{KEPT_ATTRIBUTES, SHARE_ALL, WindowsDisk, put};
use crate::file::{File, op_error, path_error, wide};
use crate::small;

type OnBytes<'a> = dyn FnMut(u64) -> ControlFlow<()> + 'a;

/// Copies a file or a link to a name that nothing has.
pub(crate) fn copy(
    from: &Path,
    temp: &Path,
    on: &mut OnBytes<'_>,
) -> Result<Box<dyn Copied>, OpError> {
    // Holding this keeps everyone from writing, and does not work while somebody can.
    let source = File::open(
        from,
        FILE_GENERIC_READ.0,
        FILE_SHARE_READ | FILE_SHARE_DELETE,
    )?;
    let source_facts = source.facts()?;
    let copy = match source_facts.kind {
        Kind::File => match small::copy(&source, &source_facts, temp)? {
            Some(copy) => {
                if on(source_facts.size).is_break() {
                    return Err(OpError::Stopped);
                }
                copy
            }
            None => copy_by_name(from, temp, &source, &source_facts, on)?,
        },
        Kind::Link => {
            copy_link(&source, &source_facts, temp)?;
            open_copy(temp)?
        }
        Kind::Folder => return Err(OpError::Changed),
    };
    Ok(Box::new(WindowsCopied {
        from: from.to_owned(),
        temp: temp.to_owned(),
        source,
        source_facts,
        copy_facts: copy.facts()?,
        copy,
    }))
}

/// Lets Windows copy a file, with everything that is stored beside its content.
fn copy_by_name(
    from: &Path,
    temp: &Path,
    source: &File,
    source_facts: &Facts,
    on: &mut OnBytes<'_>,
) -> Result<File, OpError> {
    copy_file(from, temp, source_facts.size, on)?;
    // Windows copied what had the name. Someone may have put another file there.
    if !source_facts.is_still(&WindowsDisk.facts(from)?) {
        return Err(OpError::Changed);
    }
    let copy = open_copy(temp)?;
    keep_creation_time(source, &copy)?;
    Ok(copy)
}

/// Opens a finished copy until it has its real name.
fn open_copy(temp: &Path) -> Result<File, OpError> {
    let access = DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES;
    File::open(temp, access.0, SHARE_ALL)
}

/// Windows copies all times but the one when the file was made.
fn keep_creation_time(source: &File, copy: &File) -> Result<(), OpError> {
    let info: FILE_BASIC_INFO = source.read().map_err(op_error)?;
    // Zeros leave the rest as it is. A drive that cannot do this has a good copy all the same.
    let _ = copy.write(&FILE_BASIC_INFO {
        CreationTime: info.CreationTime,
        ..Default::default()
    });
    Ok(())
}

struct WindowsCopied {
    from: PathBuf,
    temp: PathBuf,
    source: File,
    source_facts: Facts,
    copy_facts: Facts,
    /// Whoever holds the name `temp` by now, this is the copy.
    copy: File,
}

impl Copied for WindowsCopied {
    fn source(&self) -> &Facts {
        &self.source_facts
    }

    fn written(&self) -> &Facts {
        &self.copy_facts
    }

    fn flush(&mut self) -> Result<(), OpError> {
        fm_engine::ui_thread::assert_not_here();
        if self.copy_facts.kind != Kind::File {
            // Links have no content, and what the folder knows is safe with the drive.
            return Ok(());
        }
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let is_read_only = self.copy_facts.attributes & FILE_ATTRIBUTE_READONLY.0 != 0;
        // A read-only file cannot be opened in the way that flushing needs.
        if is_read_only {
            self.copy
                .set_attributes(self.copy_facts.attributes & !FILE_ATTRIBUTE_READONLY.0)?;
        }
        let flushed = File::open(&self.temp, GENERIC_WRITE.0, share).and_then(|file| {
            // SAFETY: The handle is open.
            unsafe { FlushFileBuffers(file.handle()) }.map_err(op_error)
        });
        if is_read_only {
            self.copy.set_attributes(self.copy_facts.attributes)?;
        }
        flushed
    }

    fn rename(&self, to: &Path, there: IfThere) -> Result<(), OpError> {
        fm_engine::ui_thread::assert_not_here();
        put(&self.copy, to, there)
    }

    fn remove_source(self: Box<Self>) -> Result<(), OpError> {
        fm_engine::ui_thread::assert_not_here();
        let share = FILE_SHARE_READ | FILE_SHARE_DELETE;
        let mut access = DELETE | FILE_READ_ATTRIBUTES;
        if self.source_facts.attributes & FILE_ATTRIBUTE_READONLY.0 != 0 {
            access |= FILE_WRITE_ATTRIBUTES;
        }
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        // SAFETY: The handle is open.
        let reopened = unsafe { ReOpenFile(self.source.handle(), access.0, share, flags) };
        match reopened {
            // The lock stays until the file is gone.
            // SAFETY: Windows just opened it, and only this has it.
            Ok(file) => unsafe { File::from_handle(file) }.erase(),
            // Not every drive can do that. Then the file is looked at once more.
            Err(_) => {
                drop(self.source);
                WindowsDisk.remove(&self.from, &self.source_facts)
            }
        }
    }
}

/// What the callback of a copy needs.
struct Watch<'a> {
    on: &'a mut OnBytes<'a>,
    size: u64,
    counted: u64,
    is_stopped: bool,
}

impl Watch<'_> {
    /// Hears that `total` bytes are there. That includes what is stored beside the content.
    fn reached(&mut self, total: u64) -> ControlFlow<()> {
        let total = total.min(self.size).max(self.counted);
        let more = total - self.counted;
        self.counted = total;
        let flow = (self.on)(more);
        self.is_stopped |= flow.is_break();
        flow
    }
}

fn copy_file(from: &Path, temp: &Path, size: u64, on: &mut OnBytes<'_>) -> Result<(), OpError> {
    let (source, target) = (wide(from)?, wide(temp)?);
    // Shortens the life of the closure's own borrows to that of `watch`.
    let mut on = |bytes| on(bytes);
    let mut watch = Watch {
        on: &mut on,
        size,
        counted: 0,
        is_stopped: false,
    };
    let parameters = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: COPY_FILE_FAIL_IF_EXISTS | COPY_FILE_COPY_SYMLINK,
        pfCancel: std::ptr::null_mut(),
        pProgressRoutine: Some(progress),
        pvCallbackContext: (&raw mut watch).cast(),
    };
    // SAFETY: The paths are null-terminated. They, `parameters` and `watch` outlive the
    // call, and nothing else uses `watch` during it.
    let copied = unsafe { CopyFile2(&source, &target, Some(&raw const parameters)) };
    if watch.is_stopped {
        return Err(OpError::Stopped);
    }
    // The source was open just now, so it is the other drive that can be gone.
    copied.map_err(|error| path_error(error, temp))?;
    if watch.counted < size && watch.reached(size).is_break() {
        return Err(OpError::Stopped);
    }
    Ok(())
}

/// Windows calls this from time to time during a copy and waits for the answer.
unsafe extern "system" fn progress(
    message: *const COPYFILE2_MESSAGE,
    watch: *const c_void,
) -> COPYFILE2_MESSAGE_ACTION {
    // SAFETY: Windows passes on the pointer that `copy_file` gave it. That is a `Watch` which
    // nothing else uses during the copy, and there is one call at a time.
    let watch = unsafe { &mut *watch.cast_mut().cast::<Watch<'_>>() };
    // SAFETY: Windows gives a valid message.
    let message = unsafe { &*message };
    if message.Type != COPYFILE2_CALLBACK_CHUNK_FINISHED {
        return COPYFILE2_PROGRESS_CONTINUE;
    }
    // SAFETY: This is the part that belongs to this type of message.
    let total = unsafe { message.Info.ChunkFinished.uliTotalBytesTransferred };
    match watch.reached(total) {
        ControlFlow::Continue(()) => COPYFILE2_PROGRESS_CONTINUE,
        ControlFlow::Break(()) => COPYFILE2_PROGRESS_CANCEL,
    }
}

/// Makes the same link once more. What it points at is not touched.
fn copy_link(source: &File, facts: &Facts, temp: &Path) -> Result<(), OpError> {
    let mut data = vec![0_u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut len = 0;
    // SAFETY: The handle is open, and the pointer and size describe `data`.
    unsafe {
        DeviceIoControl(
            source.handle(),
            FSCTL_GET_REPARSE_POINT,
            None,
            0,
            Some(data.as_mut_ptr().cast()),
            data.len() as u32,
            Some(&raw mut len),
            None,
        )
    }
    .map_err(op_error)?;

    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let link = if facts.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        WindowsDisk.make_folder(temp)?;
        File::open(temp, GENERIC_WRITE.0, share)?
    } else {
        let flags = FILE_FLAGS_AND_ATTRIBUTES(0);
        File::open_with(temp, GENERIC_WRITE.0, share, CREATE_NEW, flags)?
    };
    // SAFETY: The handle is open, and the pointer and size describe what was read above.
    unsafe {
        DeviceIoControl(
            link.handle(),
            FSCTL_SET_REPARSE_POINT,
            Some(data.as_ptr().cast()),
            len,
            None,
            0,
            None,
            None,
        )
    }
    .map_err(op_error)?;
    let info: FILE_BASIC_INFO = source.read().map_err(op_error)?;
    // A link with today's date still leads to the same place.
    let _ = link.write(&FILE_BASIC_INFO {
        FileAttributes: info.FileAttributes & KEPT_ATTRIBUTES,
        ChangeTime: 0,
        ..info
    });
    Ok(())
}
