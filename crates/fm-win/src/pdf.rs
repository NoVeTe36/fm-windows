//! Draws a page of a PDF with what comes with Windows. Only for the helper that can do no harm.

use fm_engine::PreviewError;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::Streams::IRandomAccessStream;
use windows::Win32::Foundation::{E_OUTOFMEMORY, REGDB_E_CLASSNOTREG, S_OK};
use windows::Win32::Graphics::Imaging::CLSID_WICBmpEncoder;
use windows::Win32::System::Com::{IStream, STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::System::WinRT::{BSOS_DEFAULT, CreateRandomAccessStreamOverStream};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::Result;

/// The first page as the content of a BMP file, and how many pages there are.
///
/// The page is as large as `within` allows, since its lines stay sharp at every size. The
/// thread has to have entered COM.
pub(crate) fn first_page(
    bytes: &[u8],
    within: (u32, u32),
) -> std::result::Result<(Vec<u8>, u32), PreviewError> {
    let document = load(bytes).map_err(|error| match error.code() {
        // Windows has more than one number for these, and none that says it for all of them.
        _ if is_locked(bytes) => PreviewError::Locked,
        REGDB_E_CLASSNOTREG => PreviewError::NotSupported,
        E_OUTOFMEMORY => PreviewError::TooLarge,
        _ => PreviewError::Damaged,
    })?;
    let pages = document.PageCount().map_err(|_| PreviewError::Damaged)?;
    let page = draw(&document, within).map_err(|error| match error.code() {
        E_OUTOFMEMORY => PreviewError::TooLarge,
        _ => PreviewError::Damaged,
    })?;
    Ok((page, pages))
}

/// Whether a PDF says that it is encrypted. Its list of keys is never compressed.
fn is_locked(bytes: &[u8]) -> bool {
    let key = b"/Encrypt";
    bytes.windows(key.len()).any(|part| part == key)
}

fn load(bytes: &[u8]) -> Result<PdfDocument> {
    let stream = memory(Some(bytes))?;
    // Nothing else runs on this thread, so it can wait.
    PdfDocument::LoadFromStreamAsync(&shared(&stream)?)?.join()
}

fn draw(document: &PdfDocument, within: (u32, u32)) -> Result<Vec<u8>> {
    let page = document.GetPage(0)?;
    let size = page.Size()?;
    let (width, height) = fit((size.Width, size.Height), within);
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(width)?;
    options.SetDestinationHeight(height)?;
    // Faster than the usual PNG, and it goes nowhere.
    options.SetBitmapEncoderId(CLSID_WICBmpEncoder)?;
    let stream = memory(None)?;
    page.RenderWithOptionsToStreamAsync(&shared(&stream)?, &options)?
        .join()?;
    read(&stream)
}

/// The largest size of the same shape.
fn fit(size: (f32, f32), within: (u32, u32)) -> (u32, u32) {
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    let scale = (f64::from(within.0) / width).min(f64::from(within.1) / height);
    // A page without a size gives no number, which becomes 0 here.
    let length = |length: f64, most: u32| ((length * scale).round() as u32).clamp(1, most.max(1));
    (length(width, within.0), length(height, within.1))
}

fn memory(content: Option<&[u8]>) -> Result<IStream> {
    // SAFETY: The content is copied during the call.
    unsafe { SHCreateMemStream(content) }.ok_or_else(|| E_OUTOFMEMORY.into())
}

/// The same stream in the form that newer parts of Windows take.
fn shared(stream: &IStream) -> Result<IRandomAccessStream> {
    // SAFETY: A plain call on a valid object.
    unsafe { CreateRandomAccessStreamOverStream(stream, BSOS_DEFAULT) }
}

/// Everything in `stream`.
fn read(stream: &IStream) -> Result<Vec<u8>> {
    let mut len = 0;
    // SAFETY: Plain calls on a valid object. `len` is valid during the first.
    unsafe {
        stream.Seek(0, STREAM_SEEK_END, Some(&raw mut len))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
    }
    let len = u32::try_from(len).map_err(|_| E_OUTOFMEMORY)?;
    let mut content = vec![0; len as usize];
    let mut read = 0;
    // SAFETY: `content` has room for `len` bytes, and both pointers are valid during the call.
    let result = unsafe { stream.Read(content.as_mut_ptr().cast(), len, Some(&raw mut read)) };
    if result != S_OK {
        // Less than there is, which cannot be a whole picture.
        result.ok()?;
    }
    content.truncate(read as usize);
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_fills_the_room_in_its_shape() {
        for (size, within, fitted) in [
            ((200.0, 100.0), (1000, 1000), (1000, 500)),
            ((2000.0, 4000.0), (300, 200), (100, 200)),
            ((100_000.0, 1.0), (200, 200), (200, 1)),
            ((0.0, 0.0), (200, 100), (1, 1)),
            ((f32::NAN, 5.0), (200, 100), (1, 1)),
        ] {
            let (width, height) = fit(size, within);
            assert!(width <= within.0 && height <= within.1, "{size:?}");
            if size.0 > 0.0 {
                assert_eq!((width, height), fitted, "{size:?}");
            }
        }
    }
}
