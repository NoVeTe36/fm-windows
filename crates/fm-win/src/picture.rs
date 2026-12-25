//! Decodes pictures and pages with what comes with Windows, in a program that can do no harm.

use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use fm_core::{PictureKind, is_pdf, picture_kind};
use fm_engine::{Picture, PreviewError, Stop};
use windows::Win32::Foundation::{E_OUTOFMEMORY, REGDB_E_CLASSNOTREG};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICBmpDecoder, CLSID_WICGifDecoder, CLSID_WICHeifDecoder, CLSID_WICIcoDecoder,
    CLSID_WICImagingFactory, CLSID_WICJpegDecoder, CLSID_WICPngDecoder, CLSID_WICTiffDecoder,
    CLSID_WICWebpDecoder, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppPBGRA,
    IWICBitmapDecoder, IWICBitmapFrameDecode, IWICBitmapSource, IWICImagingFactory,
    WICBitmapCacheOnLoad, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICBitmapTransformFlipHorizontal, WICBitmapTransformFlipVertical,
    WICBitmapTransformOptions, WICBitmapTransformRotate0, WICBitmapTransformRotate90,
    WICBitmapTransformRotate180, WICBitmapTransformRotate270, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{GUID, Interface, PCWSTR, w};

use crate::{pdf, sandbox};

/// The first argument that turns this program into the helper.
pub const DECODE_PICTURE: &str = "--decode-picture";

/// Larger ones would take too long and too much memory.
const MOST_PIXELS: u64 = 100_000_000;

const LONGEST: Duration = Duration::from_secs(5);

/// Nobody has a larger screen.
const MOST_WIDTH: u32 = 16_384;

/// These numbers come before the pixels: width, height, both before it was made to fit, and
/// how many pages there are, which is 0 for a picture.
const NUMBERS: usize = 5;
const HEADER: usize = NUMBERS * 4;

/// In place of a width, these say why there is no picture.
const DAMAGED: u32 = u32::MAX;
const TOO_LARGE: u32 = u32::MAX - 1;
const NOT_SUPPORTED: u32 = u32::MAX - 2;
const LOCKED: u32 = u32::MAX - 3;

/// Lets `helper` decode a picture, and believes nothing it says without a look.
pub(crate) fn decode_apart(
    helper: &Path,
    bytes: &[u8],
    within: (u32, u32),
    stop: &Stop,
) -> Result<Picture, PreviewError> {
    let has_pages = is_pdf(bytes);
    // Not worth a process.
    if picture_kind(bytes).is_none() && !has_pages {
        return Err(PreviewError::NotSupported);
    }
    let within = (within.0.clamp(1, MOST_WIDTH), within.1.clamp(1, MOST_WIDTH));
    let arguments = format!("{DECODE_PICTURE} {} {}", within.0, within.1);
    // One more than there can be, to notice too much.
    let most = HEADER + within.0 as usize * within.1 as usize * 4 + 1;
    let output = sandbox::run(helper, &arguments, bytes, most, LONGEST, stop)?;
    parse(output, within, has_pages)
}

fn parse(
    mut output: Vec<u8>,
    within: (u32, u32),
    has_pages: bool,
) -> Result<Picture, PreviewError> {
    let Some(header) = output.first_chunk::<HEADER>() else {
        return Err(PreviewError::Damaged);
    };
    let (numbers, _) = header.as_chunks();
    let number = |ix: usize| {
        numbers
            .get(ix)
            .map_or(0, |bytes| u32::from_le_bytes(*bytes))
    };
    let (width, height, original) = (number(0), number(1), (number(2), number(3)));
    match width {
        DAMAGED => return Err(PreviewError::Damaged),
        TOO_LARGE => return Err(PreviewError::TooLarge),
        NOT_SUPPORTED => return Err(PreviewError::NotSupported),
        LOCKED => return Err(PreviewError::Locked),
        _ => {}
    }
    let pages = number(4);
    let is_possible = (1..=within.0).contains(&width)
        && (1..=within.1).contains(&height)
        && original.0 >= width
        && original.1 >= height
        && (pages > 0) == has_pages
        && output.len() - HEADER == width as usize * height as usize * 4;
    if !is_possible {
        return Err(PreviewError::Damaged);
    }
    output.drain(..HEADER);
    Ok(Picture {
        width,
        height,
        original,
        pages: has_pages.then_some(pages),
        bgra: output,
    })
}

/// The decoder from Microsoft. Asking Windows for any decoder that fits could bring in one of
/// another program.
fn decoder(kind: PictureKind) -> &'static GUID {
    match kind {
        PictureKind::Png => &CLSID_WICPngDecoder,
        PictureKind::Jpeg => &CLSID_WICJpegDecoder,
        PictureKind::Gif => &CLSID_WICGifDecoder,
        PictureKind::Bmp => &CLSID_WICBmpDecoder,
        PictureKind::Tiff => &CLSID_WICTiffDecoder,
        PictureKind::Ico => &CLSID_WICIcoDecoder,
        PictureKind::Webp => &CLSID_WICWebpDecoder,
        PictureKind::Heif => &CLSID_WICHeifDecoder,
    }
}

/// The whole work of the helper: reads the content of a file from its input and writes the
/// pixels to its output. The arguments behind [`DECODE_PICTURE`] are the largest width and
/// height.
pub fn decode_picture() -> ExitCode {
    let mut numbers = std::env::args().skip(2).map(|arg| arg.parse());
    let (Some(Ok(width)), Some(Ok(height))) = (numbers.next(), numbers.next()) else {
        return ExitCode::FAILURE;
    };
    let mut bytes = Vec::new();
    if std::io::stdin().read_to_end(&mut bytes).is_err() {
        return ExitCode::FAILURE;
    }
    let (numbers, bgra) = match decode(&bytes, (width, height)) {
        Ok(picture) => {
            let (width, height) = picture.original;
            let pages = picture.pages.unwrap_or(0);
            let numbers = [picture.width, picture.height, width, height, pages];
            (numbers, picture.bgra)
        }
        Err(PreviewError::TooLarge) => ([TOO_LARGE; NUMBERS], Vec::new()),
        Err(PreviewError::NotSupported) => ([NOT_SUPPORTED; NUMBERS], Vec::new()),
        Err(PreviewError::Locked) => ([LOCKED; NUMBERS], Vec::new()),
        Err(_) => ([DAMAGED; NUMBERS], Vec::new()),
    };
    let header: Vec<u8> = numbers.iter().flat_map(|n| n.to_le_bytes()).collect();
    let mut output = std::io::stdout().lock();
    let written = output
        .write_all(&header)
        .and_then(|()| output.write_all(&bgra))
        .and_then(|()| output.flush());
    if written.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn decode(bytes: &[u8], within: (u32, u32)) -> Result<Picture, PreviewError> {
    // SAFETY: The first call on this thread. The process ends with it, so nothing undoes it.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(decode_error)?;
    if is_pdf(bytes) {
        let (page, pages) = pdf::first_page(bytes, within)?;
        let mut picture = decode_kind(&page, PictureKind::Bmp, within)?;
        picture.pages = Some(pages);
        return Ok(picture);
    }
    let kind = picture_kind(bytes).ok_or(PreviewError::NotSupported)?;
    decode_kind(bytes, kind, within)
}

fn decode_kind(
    bytes: &[u8],
    kind: PictureKind,
    within: (u32, u32),
) -> Result<Picture, PreviewError> {
    let (frame, size, turn) = open(bytes, kind)?;
    let is_sideways = turn.0 & WICBitmapTransformRotate90.0 != 0;
    let turned = |(width, height)| {
        if is_sideways {
            (height, width)
        } else {
            (width, height)
        }
    };
    let fitted = fit(size, turned(within));
    let is_jpeg = kind == PictureKind::Jpeg;
    let bgra = pixels(&frame, size, fitted, turn, is_jpeg).map_err(decode_error)?;
    let (width, height) = turned(fitted);
    Ok(Picture {
        width,
        height,
        original: turned(size),
        pages: None,
        bgra,
    })
}

type Opened = (IWICBitmapFrameDecode, (u32, u32), WICBitmapTransformOptions);

fn factory() -> windows::core::Result<IWICImagingFactory> {
    // SAFETY: `decode` entered COM on this thread.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// The first frame, or the largest one of an icon, its size, and how it has to be turned.
fn open(bytes: &[u8], kind: PictureKind) -> Result<Opened, PreviewError> {
    if u32::try_from(bytes.len()).is_err() {
        return Err(PreviewError::TooLarge);
    }
    let decoder = || -> windows::core::Result<IWICBitmapDecoder> {
        // SAFETY: `bytes` outlives the stream, since `decode_kind` lets go of all that holds it
        // before it returns, and `decode` entered COM on this thread.
        unsafe {
            let stream = factory()?.CreateStream()?;
            stream.InitializeFromMemory(bytes)?;
            let decoder: IWICBitmapDecoder =
                CoCreateInstance(decoder(kind), None, CLSCTX_INPROC_SERVER)?;
            decoder.Initialize(&stream, WICDecodeMetadataCacheOnDemand)?;
            Ok(decoder)
        }
    };
    let decoder = decoder().map_err(|error| match error.code() {
        // Windows knows this kind of picture only once the person has installed it.
        REGDB_E_CLASSNOTREG => PreviewError::NotSupported,
        _ if matches!(kind, PictureKind::Heif | PictureKind::Webp) => PreviewError::NotSupported,
        _ => decode_error(error),
    })?;
    let frames = match kind {
        // SAFETY: A plain call on a valid object.
        PictureKind::Ico => unsafe { decoder.GetFrameCount() }.map_err(decode_error)?,
        _ => 1,
    };
    let mut best: Option<(IWICBitmapFrameDecode, (u32, u32))> = None;
    for ix in 0..frames {
        // SAFETY: A plain call on a valid object.
        let frame = unsafe { decoder.GetFrame(ix) }.map_err(decode_error)?;
        let size = size(&frame).map_err(decode_error)?;
        if best.as_ref().is_none_or(|(_, best)| size.0 > best.0) {
            best = Some((frame, size));
        }
    }
    let (frame, size) = best.ok_or(PreviewError::Damaged)?;
    if size.0 == 0 || size.1 == 0 {
        return Err(PreviewError::Damaged);
    }
    if u64::from(size.0) * u64::from(size.1) > MOST_PIXELS {
        return Err(PreviewError::TooLarge);
    }
    let orientation = match kind {
        PictureKind::Jpeg => orientation(&frame, w!("/app1/ifd/{ushort=274}")),
        PictureKind::Tiff => orientation(&frame, w!("/ifd/{ushort=274}")),
        _ => None,
    };
    Ok((frame, size, transform(orientation.unwrap_or(1))))
}

fn size(source: &IWICBitmapSource) -> windows::core::Result<(u32, u32)> {
    let (mut width, mut height) = (0, 0);
    // SAFETY: Both pointers are valid during the call.
    unsafe { source.GetSize(&raw mut width, &raw mut height) }?;
    Ok((width, height))
}

/// How the camera was held, as the numbers of EXIF have it.
fn orientation(frame: &IWICBitmapFrameDecode, at: PCWSTR) -> Option<u16> {
    let mut value = PROPVARIANT::default();
    // SAFETY: The name is a constant, and `value` is valid during the call and freed when it
    // is dropped.
    unsafe {
        let metadata = frame.GetMetadataQueryReader().ok()?;
        metadata.GetMetadataByName(at, &raw mut value).ok()?;
    }
    u16::try_from(&value).ok()
}

/// What undoes an orientation. Turning comes first, then the mirror.
fn transform(orientation: u16) -> WICBitmapTransformOptions {
    let (turn, mirror) = match orientation {
        2 => (WICBitmapTransformRotate0, WICBitmapTransformFlipHorizontal),
        3 => (WICBitmapTransformRotate180, WICBitmapTransformRotate0),
        4 => (WICBitmapTransformRotate0, WICBitmapTransformFlipVertical),
        // Windows mirrors first and turns after that.
        5 => (
            WICBitmapTransformRotate270,
            WICBitmapTransformFlipHorizontal,
        ),
        6 => (WICBitmapTransformRotate90, WICBitmapTransformRotate0),
        7 => (WICBitmapTransformRotate90, WICBitmapTransformFlipHorizontal),
        8 => (WICBitmapTransformRotate270, WICBitmapTransformRotate0),
        _ => (WICBitmapTransformRotate0, WICBitmapTransformRotate0),
    };
    WICBitmapTransformOptions(turn.0 | mirror.0)
}

/// The largest size of the same shape. Small pictures stay small.
fn fit(size: (u32, u32), within: (u32, u32)) -> (u32, u32) {
    let (width, height) = (u64::from(size.0), u64::from(size.1));
    let (most_width, most_height) = (u64::from(within.0), u64::from(within.1));
    if width <= most_width && height <= most_height {
        return size;
    }
    let (width, height) = if width * most_height >= height * most_width {
        (most_width, height * most_width / width)
    } else {
        (width * most_height / height, most_height)
    };
    // Both are at most what `within` has.
    (width.max(1) as u32, height.max(1) as u32)
}

fn pixels(
    frame: &IWICBitmapSource,
    size: (u32, u32),
    fitted: (u32, u32),
    turn: WICBitmapTransformOptions,
    is_jpeg: bool,
) -> windows::core::Result<Vec<u8>> {
    let factory = factory()?;
    let convert = |source: &IWICBitmapSource, format: &GUID| {
        // SAFETY: Plain calls on valid objects. `format` outlives them.
        unsafe {
            let converter = factory.CreateFormatConverter()?;
            converter.Initialize(
                source,
                format,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            converter.cast::<IWICBitmapSource>()
        }
    };
    let mut source = frame.clone();
    if fitted != size {
        // The decoder for JPEG makes small pictures faster than large ones, if it is asked
        // directly. Others need colors that can be mixed, without those of clear pixels.
        if !is_jpeg {
            source = convert(&source, &GUID_WICPixelFormat32bppPBGRA)?;
        }
        // SAFETY: Plain calls on valid objects.
        source = unsafe {
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(&source, fitted.0, fitted.1, WICBitmapInterpolationModeFant)?;
            scaler.cast()?
        };
    }
    source = convert(&source, &GUID_WICPixelFormat32bppBGRA)?;
    let (mut width, mut height) = fitted;
    if turn != WICBitmapTransformRotate0 {
        // SAFETY: Plain calls on valid objects.
        source = unsafe {
            // Turning goes through the rows many times, so they have to be ready.
            let ready = factory.CreateBitmapFromSource(&source, WICBitmapCacheOnLoad)?;
            let rotator = factory.CreateBitmapFlipRotator()?;
            rotator.Initialize(&ready, turn)?;
            rotator.cast()?
        };
        if turn.0 & WICBitmapTransformRotate90.0 != 0 {
            (width, height) = (height, width);
        }
    }
    let mut bgra = vec![0; width as usize * height as usize * 4];
    // SAFETY: Without a rectangle it copies everything, which is what `bgra` has room for.
    unsafe { source.CopyPixels(std::ptr::null(), width * 4, &mut bgra) }?;
    Ok(bgra)
}

fn decode_error(error: windows::core::Error) -> PreviewError {
    if error.code() == E_OUTOFMEMORY {
        PreviewError::TooLarge
    } else {
        PreviewError::Damaged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_shape() {
        for (size, within, fitted) in [
            ((100, 50), (200, 200), (100, 50)),
            ((400, 200), (200, 200), (200, 100)),
            ((200, 400), (200, 200), (100, 200)),
            ((100_000, 1), (200, 200), (200, 1)),
            ((u32::MAX, u32::MAX), (300, 200), (200, 200)),
        ] {
            assert_eq!(fit(size, within), fitted, "{size:?}");
        }
    }

    #[test]
    fn the_helper_is_not_believed() {
        let answer_for = |has_pages: bool, numbers: [u32; NUMBERS], len: usize| {
            let mut output: Vec<u8> = numbers.iter().flat_map(|n| n.to_le_bytes()).collect();
            output.resize(HEADER + len, 7);
            parse(output, (100, 100), has_pages)
        };
        let page = answer_for(true, [2, 3, 2, 3, 7], 24).unwrap();
        assert_eq!(page.pages, Some(7));
        for (has_pages, pages) in [(true, 0), (false, 7)] {
            let answer = answer_for(has_pages, [2, 3, 2, 3, pages], 24);
            assert_eq!(answer, Err(PreviewError::Damaged));
        }
        let locked = answer_for(true, [LOCKED; NUMBERS], 0);
        assert_eq!(locked, Err(PreviewError::Locked));

        let answer = |[a, b, c, d]: [u32; 4], len| answer_for(false, [a, b, c, d, 0], len);
        let good = answer([2, 3, 20, 30], 24).unwrap();
        assert_eq!((good.width, good.height, good.original), (2, 3, (20, 30)));
        assert_eq!(good.bgra, [7; 24]);
        for (numbers, len) in [
            ([2, 3, 20, 30], 23),
            ([2, 3, 20, 30], 25),
            ([101, 1, 101, 1], 404),
            ([1, 101, 1, 101], 404),
            ([0, 3, 20, 30], 0),
            ([2, 3, 1, 30], 24),
            // Its bytes would be none on a computer of 32 bits.
            ([1 << 16, 1 << 14, 1 << 16, 1 << 14], 0),
        ] {
            assert_eq!(answer(numbers, len), Err(PreviewError::Damaged));
        }
        assert_eq!(
            parse(vec![0; HEADER - 1], (9, 9), false),
            Err(PreviewError::Damaged)
        );
        assert_eq!(answer([TOO_LARGE; 4], 0), Err(PreviewError::TooLarge));
    }
}
