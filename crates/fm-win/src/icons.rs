use std::cell::Cell;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, Prefix};
use std::sync::{Mutex, PoisonError};

use fm_core::DriveKind;
use fm_engine::{IconKey, IconPixels, IconSource, ui_thread};
use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_SHELLEXTENSION, AssocQueryStringW, SHFILEINFOW,
    SHGFI_ICONLOCATION, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES, SHGSI_ICONLOCATION,
    SHGetFileInfoW, SHGetImageList, SHGetStockIconInfo, SHIL_EXTRALARGE, SHIL_LARGE, SHIL_SMALL,
    SHSTOCKICONID, SHSTOCKICONINFO, SIID_DESKTOPPC, SIID_DOCNOASSOC, SIID_DRIVECD, SIID_DRIVEFIXED,
    SIID_DRIVENET, SIID_DRIVEREMOVE, SIID_DRIVEUNKNOWN, SIID_FOLDER, SIID_MYNETWORK,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW,
};
use windows::core::{HSTRING, w};

use crate::com::Apartment;
use crate::drives::is_built_in;
use crate::list::no_dialogs;

/// The icons Explorer shows, taken without running extensions of other programs.
///
/// Kinds of files are asked for by extension alone. For an icon inside a file only its
/// resources are read.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShellIcons;

impl IconSource for ShellIcons {
    fn icon(&self, key: &IconKey, size: u32) -> Option<IconPixels> {
        ui_thread::assert_not_here();
        no_dialogs();
        enter_for_good();
        // While the shell makes its list of icons for one thread, it gives others none. An
        // icon in a file does not come from the shell, and may take long.
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _turn = (!matches!(key, IconKey::Own { .. }))
            .then(|| ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner));
        let icon = match key {
            IconKey::Folder => stock(SIID_FOLDER, size),
            IconKey::Drive(kind) => stock(
                match kind {
                    DriveKind::Fixed => SIID_DRIVEFIXED,
                    DriveKind::Removable => SIID_DRIVEREMOVE,
                    DriveKind::Network => SIID_DRIVENET,
                    DriveKind::Optical => SIID_DRIVECD,
                    DriveKind::Other => SIID_DRIVEUNKNOWN,
                },
                size,
            ),
            IconKey::Computer => stock(SIID_DESKTOPPC, size),
            IconKey::Network => stock(SIID_MYNETWORK, size),
            IconKey::Resource { file, index } => extract(&fixed(file)?, *index, size),
            IconKey::Kind(extension) => of_kind(extension, size),
            IconKey::Own { path, .. } => own(path, size),
        }?;
        icon.pixels(size)
    }
}

/// Gives the thread COM, which the shell needs, for as long as the thread lives. Leaving it
/// when the thread ends would be too late: Windows is already taking the thread apart.
fn enter_for_good() {
    thread_local! {
        static HAS_ENTERED: Cell<bool> = const { Cell::new(false) };
    }
    if !HAS_ENTERED.replace(true) {
        std::mem::forget(Apartment::enter());
    }
}

/// The icon inside a file on a built-in drive. Elsewhere that could take long, or keep a
/// drive from being unplugged.
fn own(path: &Path, size: u32) -> Option<Icon> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return None;
    };
    if !is_built_in(char::from(letter)) {
        return None;
    }
    extract(&fixed(path)?, 0, size)
}

/// The path in the form that `extract` wants.
fn fixed(path: &Path) -> Option<[u16; MAX_PATH as usize]> {
    let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
    if units.contains(&0) {
        return None;
    }
    units.resize(units.len().max(MAX_PATH as usize), 0);
    // Windows cannot do this for longer paths.
    let file: [u16; MAX_PATH as usize] = units.try_into().ok()?;
    (file.last() == Some(&0)).then_some(file)
}

fn of_kind(extension: &[u16], size: u32) -> Option<Icon> {
    if extension.is_empty() {
        return stock(SIID_DOCNOASSOC, size);
    }
    let mut dotted = vec![u16::from(b'.')];
    dotted.extend_from_slice(extension);
    let dotted = HSTRING::from_wide(&dotted);
    let is_link = dotted == ".lnk";
    // Shortcuts have an extension of Windows itself.
    if !is_link && has_icon_extension(&dotted) {
        return stock(SIID_DOCNOASSOC, size);
    }
    let name = HSTRING::from(format!("file{dotted}"));
    let info = |flags| {
        let mut info = SHFILEINFOW::default();
        // SAFETY: The name is null-terminated, and the pointer and size describe `info`.
        // With this flag Windows takes the attributes as given and looks for no file.
        let answer = unsafe {
            SHGetFileInfoW(
                &name,
                FILE_ATTRIBUTE_NORMAL,
                Some(&raw mut info),
                size_of::<SHFILEINFOW>() as u32,
                flags | SHGFI_USEFILEATTRIBUTES,
            )
        };
        (answer != 0).then_some(info)
    };
    // Where the icon comes from in every size it has, if it comes from a file.
    if let Some(info) = info(SHGFI_ICONLOCATION)
        && info.szDisplayName[0] != 0
        && let Some(icon) = extract(&info.szDisplayName, info.iIcon, size)
    {
        return Some(icon);
    }
    from_list(info(SHGFI_SYSICONINDEX)?.iIcon, size)
}

/// Whether a program registered code of its own that makes icons for these files.
fn has_icon_extension(dotted: &HSTRING) -> bool {
    let mut len = 0;
    // SAFETY: The strings are null-terminated; without a buffer only `len` is written.
    let answer = unsafe {
        AssocQueryStringW(
            ASSOCF_INIT_IGNOREUNKNOWN,
            ASSOCSTR_SHELLEXTENSION,
            dotted,
            w!("IconHandler"),
            None,
            &mut len,
        )
    };
    answer.is_ok() && len > 1
}

/// An icon that belongs to Windows.
fn stock(id: SHSTOCKICONID, size: u32) -> Option<Icon> {
    let mut info = SHSTOCKICONINFO {
        cbSize: size_of::<SHSTOCKICONINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` says how large it is.
    unsafe { SHGetStockIconInfo(id, SHGSI_ICONLOCATION, &mut info) }.ok()?;
    extract(&info.szPath, info.iIcon, size)
}

/// The icon closest to `size` among those of a file. `file` ends with a null.
fn extract(file: &[u16; MAX_PATH as usize], index: i32, size: u32) -> Option<Icon> {
    let size = i32::try_from(size).ok()?;
    let mut icons = [HICON::default()];
    // SAFETY: The path is null-terminated within its fixed size, and there is room for one
    // icon.
    let count = unsafe { PrivateExtractIconsW(file, index, size, size, Some(&mut icons), None, 0) };
    // `u32::MAX` means that there is no such file.
    (count == 1 && !icons[0].is_invalid()).then_some(Icon(icons[0]))
}

/// An icon that Windows made already, in the smallest size that is large enough.
fn from_list(index: i32, size: u32) -> Option<Icon> {
    let (lists, mut found) = ([SHIL_SMALL, SHIL_LARGE, SHIL_EXTRALARGE], None);
    for list in lists {
        // SAFETY: Takes no pointers. The list belongs to Windows and lives on.
        let Ok(list) = (unsafe { SHGetImageList::<IImageList>(list as i32) }) else {
            continue;
        };
        let (mut width, mut height) = (0, 0);
        // SAFETY: Both pointers are valid during the call.
        let known = unsafe { list.GetIconSize(&mut width, &mut height) };
        found = Some(list);
        if known.is_ok() && u32::try_from(width).is_ok_and(|width| width >= size) {
            break;
        }
    }
    // SAFETY: Takes no pointers. Gives a copy that belongs to the caller.
    let icon = unsafe { found?.GetIcon(index, ILD_TRANSPARENT.0) }.ok()?;
    Some(Icon(icon))
}

/// An icon that belongs to this program, destroyed when dropped.
struct Icon(HICON);

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: The icon is ours and used nowhere else.
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

impl Icon {
    fn pixels(&self, size: u32) -> Option<IconPixels> {
        let mut info = ICONINFO::default();
        // SAFETY: The icon is valid and so is the pointer.
        unsafe { GetIconInfo(self.0, &mut info) }.ok()?;
        // Both belong to the caller now.
        let (color, mask) = (Bitmap(info.hbmColor), Bitmap(info.hbmMask));
        let mask = mask.read()?;
        let picture = if color.0.is_invalid() {
            from_mask(&mask)?
        } else {
            with_mask(color.read()?, &mask)
        };
        Some(IconPixels {
            size,
            bgra: scaled(&picture, size),
        })
    }
}

struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: The bitmap is ours and selected nowhere.
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }
}

struct MemoryDc(HDC);

impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: The device context is ours.
        let _ = unsafe { DeleteDC(self.0) };
    }
}

/// Pixels in rows from the top: blue, green, red, opacity.
struct Picture {
    width: usize,
    height: usize,
    pixels: Vec<[u8; 4]>,
}

/// Larger than any icon there is.
const LARGEST: i32 = 1024;

impl Bitmap {
    fn read(&self) -> Option<Picture> {
        let mut about = BITMAP::default();
        // SAFETY: The handle is a bitmap, for which Windows writes a `BITMAP` of this size.
        let written = unsafe {
            GetObjectW(
                self.0.into(),
                size_of::<BITMAP>() as i32,
                Some((&raw mut about).cast()),
            )
        };
        let (width, height) = (about.bmWidth, about.bmHeight);
        let is_plausible = (1..=LARGEST).contains(&width) && (1..=2 * LARGEST).contains(&height);
        if written == 0 || !is_plausible {
            return None;
        }
        let mut layout = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative: from the top.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let (width, height) = (width as usize, height as usize);
        let mut pixels = vec![[0; 4]; width * height];
        // SAFETY: Takes no pointers.
        let dc = MemoryDc(unsafe { CreateCompatibleDC(None) });
        // SAFETY: `layout` asks for as many rows of as many 4-byte pixels as `pixels` has.
        let rows = unsafe {
            GetDIBits(
                dc.0,
                self.0,
                0,
                height as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut layout,
                DIB_RGB_COLORS,
            )
        };
        (rows as usize == height).then_some(Picture {
            width,
            height,
            pixels,
        })
    }
}

/// Old icons have no opacity of their own; for them black in the mask means solid.
fn with_mask(mut color: Picture, mask: &Picture) -> Picture {
    let has_opacity = color.pixels.iter().any(|pixel| pixel[3] != 0);
    if !has_opacity {
        for (pixel, mask) in color.pixels.iter_mut().zip(&mask.pixels) {
            pixel[3] = if mask[0] == 0 { 255 } else { 0 };
        }
    }
    color
}

/// Icons in black and white are a mask alone: above what to keep of the background, below
/// what to turn around there. Turning around cannot be stored, so that becomes black.
fn from_mask(mask: &Picture) -> Option<Picture> {
    let height = mask.height / 2;
    let (keep, turn) = mask.pixels.split_at_checked(mask.width * height)?;
    let pixels = keep
        .iter()
        .zip(turn)
        .map(|(keep, turn)| match (keep[0] == 0, turn[0] == 0) {
            (true, true) | (false, false) => [0, 0, 0, 255],
            (true, false) => [255; 4],
            (false, true) => [0; 4],
        });
    Some(Picture {
        width: mask.width,
        height,
        pixels: pixels.collect(),
    })
}

/// The picture as a square of `size`. Each new pixel is the average of what it covers.
fn scaled(picture: &Picture, size: u32) -> Vec<u8> {
    let size = size as usize;
    if (picture.width, picture.height) == (size, size) {
        return picture.pixels.as_flattened().to_vec();
    }
    // The old pixels under a new one, and how much of each.
    let covered = |ix: usize, len: usize| {
        let step = len as f32 / size as f32;
        let (start, end) = (ix as f32 * step, (ix + 1) as f32 * step);
        (start as usize..(end.ceil() as usize).min(len)).map(move |old| {
            let part = end.min(old as f32 + 1.0) - start.max(old as f32);
            (old, part.max(0.0))
        })
    };
    let mut bgra = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let (mut color, mut opacity, mut area) = ([0.0; 3], 0.0, 0.0);
            for (row, tall) in covered(y, picture.height) {
                for (column, wide) in covered(x, picture.width) {
                    let [b, g, r, a] = picture.pixels[row * picture.width + column];
                    let weight = tall * wide * f32::from(a);
                    area += tall * wide;
                    opacity += weight;
                    for (sum, value) in color.iter_mut().zip([b, g, r]) {
                        *sum += weight * f32::from(value);
                    }
                }
            }
            // Clear pixels have no say in the color.
            let color = color.map(|sum| if opacity > 0.0 { sum / opacity } else { 0.0 });
            bgra.extend(color.map(|value| value.round() as u8));
            bgra.push((opacity / area).round() as u8);
        }
    }
    bgra
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Gdi::CreateBitmap;
    use windows::Win32::UI::WindowsAndMessaging::CreateIconIndirect;

    use super::*;

    const CLEAR: [u8; 4] = [0; 4];
    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const WHITE: [u8; 4] = [255; 4];

    fn picture(width: usize, pixels: &[[u8; 4]]) -> Picture {
        Picture {
            width,
            height: pixels.len() / width,
            pixels: pixels.to_vec(),
        }
    }

    /// An icon of 16 by 16 whose left half is solid, without opacity of its own.
    fn left_half(color: Option<u32>) -> Icon {
        // One bit per pixel: 0 is solid.
        let mut mask = [[0x00_u8, 0xFF]; 32];
        // Below: white where solid, untouched elsewhere.
        mask[16..].fill([0xFF, 0x00]);
        let pixels = [color.unwrap_or_default(); 256];
        // SAFETY: Both buffers hold all rows of their bitmaps, each row a whole number of
        // 2-byte words.
        let (mask, color) = unsafe {
            let rows = if color.is_some() { 16 } else { 32 };
            (
                Bitmap(CreateBitmap(16, rows, 1, 1, Some(mask.as_ptr().cast()))),
                Bitmap(match color {
                    Some(_) => CreateBitmap(16, 16, 1, 32, Some(pixels.as_ptr().cast())),
                    None => HBITMAP::default(),
                }),
            )
        };
        let info = ICONINFO {
            fIcon: true.into(),
            hbmMask: mask.0,
            hbmColor: color.0,
            ..Default::default()
        };
        // SAFETY: Windows copies both bitmaps.
        Icon(unsafe { CreateIconIndirect(&info) }.unwrap())
    }

    #[test]
    fn icons_without_opacity_keep_their_shape() {
        for (color, expected) in [(Some(0x0011_2233), [0x33, 0x22, 0x11, 255]), (None, WHITE)] {
            let icon = left_half(color).pixels(16).unwrap();
            let row = icon.bgra[..64].as_chunks::<4>().0;
            assert_eq!(row[..8], [expected; 8], "{color:?}");
            assert_eq!(row[8][3], 0, "{color:?}");
        }
    }

    #[test]
    fn masks_alone_give_black_white_and_clear() {
        let mask = picture(4, &[BLACK, BLACK, WHITE, WHITE, BLACK, WHITE, BLACK, WHITE]);
        let icon = from_mask(&mask).unwrap();
        assert_eq!(icon.pixels, [BLACK, WHITE, CLEAR, BLACK]);
    }

    #[test]
    fn scaling_averages_what_can_be_seen() {
        let half = picture(2, &[[10, 20, 30, 255], CLEAR, [10, 20, 30, 255], CLEAR]);
        assert_eq!(scaled(&half, 1), [10, 20, 30, 128]);
        assert_eq!(scaled(&half, 2), half.pixels.as_flattened());
        let larger = scaled(&half, 4);
        assert_eq!(
            larger[..16].as_chunks().0,
            [[10, 20, 30, 255], [10, 20, 30, 255], CLEAR, CLEAR]
        );
        let uneven = scaled(&picture(3, &[WHITE; 9]), 2);
        assert_eq!(uneven, [255; 16]);
    }
}
