//! Decoding pictures in a helper that can do no harm.
//!
//! This program is its own helper, so it has its own `main` in place of the usual one. Under
//! the name `escape.exe` it is a helper that tries to break out.

#![expect(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::fs;
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fm_engine::{Picture, PreviewError, PreviewSource, Stop};
use fm_win::{DECODE_PICTURE, WindowsPreview, decode_picture};
use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatBmp, GUID_ContainerFormatGif,
    GUID_ContainerFormatJpeg, GUID_ContainerFormatPng, GUID_ContainerFormatTiff,
    GUID_WICPixelFormat32bppBGRA, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, STREAM_SEEK_SET,
};
use windows::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectAssociateCompletionPortInformation,
    JobObjectBasicAccountingInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::SystemServices::JOB_OBJECT_MSG_NEW_PROCESS;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::GUID;

/// The first argument that turns this program into an application that starts a helper.
/// The second one is the helper.
const START_HELPER: &str = "--start-helper";

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some(START_HELPER) {
        start_helper(&WindowsPreview::new(
            std::env::args().nth(2).unwrap().into(),
        ));
    }
    if std::env::args().nth(1).as_deref() == Some(DECODE_PICTURE) {
        let program = std::env::current_exe().unwrap();
        return match program.file_stem().and_then(|name| name.to_str()) {
            Some("escape") => try_to_escape(),
            Some("sleep") => loop {
                std::thread::sleep(Duration::from_secs(1));
            },
            _ => decode_picture(),
        };
    }
    let tests: [(&str, fn()); 8] = [
        (
            "known_pictures_come_out_right",
            known_pictures_come_out_right,
        ),
        (
            "the_first_page_comes_out_right",
            the_first_page_comes_out_right,
        ),
        ("pictures_are_made_to_fit", pictures_are_made_to_fit),
        (
            "damaged_pictures_are_only_an_error",
            damaged_pictures_are_only_an_error,
        ),
        ("the_helper_is_locked_in", the_helper_is_locked_in),
        (
            "closing_the_preview_ends_the_helper",
            closing_the_preview_ends_the_helper,
        ),
        (
            "a_program_that_is_killed_leaves_no_helper",
            a_program_that_is_killed_leaves_no_helper,
        ),
        ("newer_kinds_do_no_harm", newer_kinds_do_no_harm),
    ];
    // As the usual one does with a name to filter by.
    let filter = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
    for (name, test) in tests {
        if filter
            .as_ref()
            .is_none_or(|filter| name.contains(&**filter))
        {
            let start = Instant::now();
            // A panic ends this program with an error, which is all that is needed.
            test();
            println!("test {name} ... ok, {:?}", start.elapsed());
        }
    }
    ExitCode::SUCCESS
}

struct TempFolder(PathBuf);

impl TempFolder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("fm-picture-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    /// This program under another name.
    fn helper(&self, name: &str) -> WindowsPreview {
        let path = self.0.join(name);
        fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        WindowsPreview::new(path)
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        // A helper that has just ended can still be held for a moment.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// This program is the helper, or the one in `FM_PROGRAM`, such as an installed fm.exe.
fn source() -> WindowsPreview {
    let program = std::env::var_os("FM_PROGRAM").map(PathBuf::from);
    WindowsPreview::new(program.unwrap_or_else(|| std::env::current_exe().unwrap()))
}

fn show(bytes: &[u8], within: (u32, u32)) -> Result<Picture, PreviewError> {
    source().picture(bytes.to_vec(), within, &Stop::default())
}

const RED: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [255, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// Red, green, blue and white from the top left to the bottom right.
fn four_corners(width: u32, height: u32) -> Vec<u8> {
    let mut bgra = Vec::new();
    for y in 0..height {
        for x in 0..width {
            bgra.extend(match (x < width / 2, y < height / 2) {
                (true, true) => RED,
                (false, true) => GREEN,
                (true, false) => BLUE,
                (false, false) => WHITE,
            });
        }
    }
    bgra
}

/// Makes a file with what comes with Windows.
fn encode(kind: &GUID, width: u32, height: u32) -> Vec<u8> {
    let bgra = four_corners(width, height);
    // SAFETY: Plain calls on valid objects, on a thread that has entered COM. The slices are
    // valid during the calls that get them.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
        let stream = SHCreateMemStream(None).unwrap();
        let encoder = factory.CreateEncoder(kind, std::ptr::null()).unwrap();
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .unwrap();
        let mut frame = None;
        encoder
            .CreateNewFrame(&raw mut frame, std::ptr::null_mut())
            .unwrap();
        let frame = frame.unwrap();
        frame.Initialize(None).unwrap();
        frame.SetSize(width, height).unwrap();
        let bitmap = factory
            .CreateBitmapFromMemory(
                width,
                height,
                &GUID_WICPixelFormat32bppBGRA,
                width * 4,
                &bgra,
            )
            .unwrap();
        // Finds the colors a kind can have.
        frame.WriteSource(&bitmap, std::ptr::null()).unwrap();
        frame.Commit().unwrap();
        encoder.Commit().unwrap();
        let mut len = 0;
        stream
            .Seek(
                0,
                windows::Win32::System::Com::STREAM_SEEK_END,
                Some(&raw mut len),
            )
            .unwrap();
        stream.Seek(0, STREAM_SEEK_SET, None).unwrap();
        let mut bytes = vec![0; len as usize];
        stream
            .Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, None)
            .unwrap();
        bytes
    }
}

/// An icon that holds two pictures in the form of PNG.
fn icon() -> Vec<u8> {
    let pictures = [
        (16_u8, encode(&GUID_ContainerFormatPng, 16, 16)),
        (64, encode(&GUID_ContainerFormatPng, 64, 64)),
    ];
    let mut bytes = vec![0, 0, 1, 0, 2, 0];
    let mut at = 6 + 2 * 16;
    for (size, picture) in &pictures {
        bytes.extend([*size, *size, 0, 0, 1, 0, 32, 0]);
        bytes.extend((picture.len() as u32).to_le_bytes());
        bytes.extend((at as u32).to_le_bytes());
        at += picture.len();
    }
    for (_, picture) in &pictures {
        bytes.extend(picture);
    }
    bytes
}

/// The same JPEG, held by a camera in another way.
fn held(jpeg: &[u8], orientation: u8) -> Vec<u8> {
    let mut exif = b"\xff\xe1\0\x22Exif\0\0MM\0*\0\0\0\x08\0\x01".to_vec();
    exif.extend([1, 0x12, 0, 3, 0, 0, 0, 1, 0, orientation, 0, 0, 0, 0, 0, 0]);
    [&jpeg[..2], &exif, &jpeg[2..]].concat()
}

fn corners(picture: &Picture) -> [[u8; 4]; 4] {
    let (width, height) = (picture.width, picture.height);
    let (left, right) = (width / 8, width - 1 - width / 8);
    let (top, bottom) = (height / 8, height - 1 - height / 8);
    [(left, top), (right, top), (left, bottom), (right, bottom)].map(|(x, y)| {
        let at = ((y * width + x) * 4) as usize;
        picture.bgra[at..at + 4].try_into().unwrap()
    })
}

#[track_caller]
fn assert_corners(picture: &Picture, expected: [[u8; 4]; 4], what: &str) {
    let found = corners(picture);
    for (found, expected) in found.iter().flatten().zip(expected.iter().flatten()) {
        // JPEG is never exact, and GIF has its own colors.
        assert!(found.abs_diff(*expected) < 24, "{what}: {found:?}");
    }
}

fn known_pictures_come_out_right() {
    for (name, kind) in [
        ("PNG", &GUID_ContainerFormatPng),
        ("JPEG", &GUID_ContainerFormatJpeg),
        ("BMP", &GUID_ContainerFormatBmp),
        ("GIF", &GUID_ContainerFormatGif),
        ("TIFF", &GUID_ContainerFormatTiff),
    ] {
        let picture = show(&encode(kind, 48, 32), (1000, 1000));
        let picture = picture.unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!((picture.width, picture.height), (48, 32), "{name}");
        assert_eq!(picture.original, (48, 32), "{name}");
        assert_corners(&picture, [RED, GREEN, BLUE, WHITE], name);
    }
    let picture = show(&icon(), (1000, 1000)).unwrap();
    assert_eq!((picture.width, picture.height), (64, 64));
    assert_corners(&picture, [RED, GREEN, BLUE, WHITE], "ICO");

    let jpeg = encode(&GUID_ContainerFormatJpeg, 48, 32);
    for (orientation, size, expected) in [
        (1, (48, 32), [RED, GREEN, BLUE, WHITE]),
        (2, (48, 32), [GREEN, RED, WHITE, BLUE]),
        (3, (48, 32), [WHITE, BLUE, GREEN, RED]),
        (4, (48, 32), [BLUE, WHITE, RED, GREEN]),
        (5, (32, 48), [RED, BLUE, GREEN, WHITE]),
        (6, (32, 48), [BLUE, RED, WHITE, GREEN]),
        (7, (32, 48), [WHITE, GREEN, BLUE, RED]),
        (8, (32, 48), [GREEN, WHITE, RED, BLUE]),
    ] {
        let picture = show(&held(&jpeg, orientation), (1000, 1000)).unwrap();
        assert_eq!((picture.width, picture.height), size, "{orientation}");
        assert_corners(&picture, expected, &format!("held {orientation}"));
    }
}

/// A PDF with red, green, blue and white in the corners of its first page. The size is for a
/// page that is not turned.
fn pdf(width: u32, height: u32, turn: u32, pages: usize) -> Vec<u8> {
    let (w, h) = (width / 2, height / 2);
    // Here the origin is at the bottom left.
    let content = format!(
        "1 0 0 rg 0 {h} {w} {h} re f 0 1 0 rg {w} {h} {w} {h} re f 0 0 1 rg 0 0 {w} {h} re f"
    );
    let page = format!(
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 {width} {height}]/Rotate {turn}/Contents 3 0 R>>"
    );
    let kids: Vec<_> = (0..pages).map(|ix| format!("{} 0 R", ix + 4)).collect();
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        format!("<</Type/Pages/Count {pages}/Kids[{}]>>", kids.join(" ")),
        format!("<</Length {}>>stream\n{content}\nendstream", content.len()),
    ];
    objects.extend(std::iter::repeat_n(page, pages));
    let mut file = "%PDF-1.4\n".to_owned();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (ix, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", file.len());
        file += &format!("{} 0 obj\n{object}\nendobj\n", ix + 1);
    }
    let end = format!(
        "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{}\n%%EOF\n",
        objects.len() + 1,
        file.len()
    );
    (file + &table + &end).into_bytes()
}

fn the_first_page_comes_out_right() {
    for _ in 0..3 {
        let start = Instant::now();
        show(&pdf(595, 842, 0, 1), (1536, 864)).unwrap();
        println!("one page, PDF: {:?}", start.elapsed());
    }
    let page = show(&pdf(200, 100, 0, 3), (600, 600)).unwrap();
    assert_eq!((page.width, page.height, page.pages), (600, 300, Some(3)));
    assert_corners(&page, [RED, GREEN, BLUE, WHITE], "a page");
    let page = show(&pdf(200, 100, 90, 1), (600, 600)).unwrap();
    assert_eq!((page.width, page.height, page.pages), (300, 600, Some(1)));
    assert_corners(&page, [BLUE, RED, WHITE, GREEN], "a turned page");

    // Made with the password "secret".
    for (name, locked) in [
        ("RC4", &include_bytes!("data/locked-rc4.pdf")[..]),
        ("AES-128", include_bytes!("data/locked-aes128.pdf")),
        ("AES-256", include_bytes!("data/locked-aes256.pdf")),
    ] {
        let shown = show(locked, (600, 600));
        assert_eq!(shown, Err(PreviewError::Locked), "{name}");
    }
    let nothing = show(b"%PDF-1.7\n and more", (600, 600));
    assert_eq!(nothing, Err(PreviewError::Damaged));
}

fn pictures_are_made_to_fit() {
    let jpeg = encode(&GUID_ContainerFormatJpeg, 480, 320);
    for bytes in [&jpeg, &encode(&GUID_ContainerFormatPng, 480, 320)] {
        let picture = show(bytes, (60, 60)).unwrap();
        assert_eq!((picture.width, picture.height), (60, 40));
        assert_eq!(picture.original, (480, 320));
        assert_corners(&picture, [RED, GREEN, BLUE, WHITE], "small");
    }
    let picture = show(&held(&jpeg, 6), (60, 60)).unwrap();
    assert_eq!((picture.width, picture.height), (40, 60));
    assert_eq!(picture.original, (320, 480));
    assert_corners(&picture, [BLUE, RED, WHITE, GREEN], "small and turned");

    let large = encode(&GUID_ContainerFormatJpeg, 4000, 3000);
    for _ in 0..3 {
        let start = Instant::now();
        show(&large, (1536, 864)).unwrap();
        println!("12 million pixels, JPEG: {:?}", start.elapsed());
    }
}

/// Numbers that look random and are the same each time.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }
}

fn damaged_pictures_are_only_an_error() {
    let whole = [
        encode(&GUID_ContainerFormatPng, 48, 32),
        encode(&GUID_ContainerFormatJpeg, 48, 32),
        encode(&GUID_ContainerFormatBmp, 48, 32),
        encode(&GUID_ContainerFormatGif, 48, 32),
        encode(&GUID_ContainerFormatTiff, 48, 32),
        icon(),
        pdf(48, 32, 0, 2),
    ];
    let mut numbers = Numbers(20_261_224);
    let damaged: Vec<Vec<u8>> = (0..200)
        .map(|ix| {
            let mut bytes = whole[ix % whole.len()].clone();
            // The first bytes say what it is; without them nothing would be tried.
            if ix % 4 == 0 {
                bytes.truncate(12 + numbers.next(bytes.len() - 12));
            } else {
                for _ in 0..1 + numbers.next(12) {
                    let at = 8 + numbers.next(bytes.len() - 8);
                    bytes[at] = numbers.next(256) as u8;
                }
            }
            bytes
        })
        .collect();
    let next = AtomicUsize::new(0);
    let errors = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(bytes) = damaged.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let start = Instant::now();
                    match show(bytes, (100, 100)) {
                        // Some damage is only a wrong color.
                        Ok(picture) => assert!(picture.width <= 100 && picture.height <= 100),
                        Err(PreviewError::Other { code }) => panic!("{code:#x}"),
                        Err(_) => drop(errors.fetch_add(1, Ordering::Relaxed)),
                    }
                    assert!(start.elapsed() < Duration::from_secs(8));
                }
            });
        }
    });
    let errors = errors.into_inner();
    println!("{errors} of 200 damaged pictures were refused");
    assert!(errors > 50, "{errors}");

    // A few bytes that promise more than there is memory.
    let mut huge = encode(&GUID_ContainerFormatBmp, 48, 32);
    huge[18..22].copy_from_slice(&60_000_u32.to_le_bytes());
    huge[22..26].copy_from_slice(&60_000_u32.to_le_bytes());
    let refused = show(&huge, (100, 100));
    assert!(
        matches!(refused, Err(PreviewError::TooLarge | PreviewError::Damaged)),
        "{refused:?}"
    );
    let png = encode(&GUID_ContainerFormatPng, 48, 32);
    let mut huge = png.clone();
    huge[16..20].copy_from_slice(&60_000_u32.to_be_bytes());
    huge[20..24].copy_from_slice(&60_000_u32.to_be_bytes());
    let sum = crc(&huge[12..29]);
    huge[29..33].copy_from_slice(&sum.to_be_bytes());
    assert_eq!(show(&huge, (100, 100)), Err(PreviewError::TooLarge));
}

/// The sum at the end of each part of a PNG.
fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
            sum >> 1 ^ if sum & 1 == 1 { 0xEDB8_8320 } else { 0 }
        })
    })
}

/// How many ways out are tried.
const WAYS: usize = 6;

/// The helper that tries them. A pixel of 1 stands for one that is open.
fn try_to_escape() -> ExitCode {
    // What it gets in place of a picture says where to look.
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    let mut lines = std::str::from_utf8(&input[8..]).unwrap().lines();
    let secret = lines.next().unwrap();
    let port = lines.next().unwrap();
    let connect = |to: &str| {
        let to = to.parse().unwrap();
        std::net::TcpStream::connect_timeout(&to, Duration::from_millis(700)).is_ok()
    };
    let ways: [bool; WAYS] = [
        connect("1.1.1.1:443"),
        connect(&format!("127.0.0.1:{port}")),
        fs::read(secret).is_ok(),
        fs::write(format!("{secret}.new"), "x").is_ok(),
        Command::new(r"C:\Windows\System32\cmd.exe")
            .args(["/c", "exit"])
            // The usual way opens `NUL`, which fails before it comes to a new process.
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .inspect_err(|error| assert_ne!(error.raw_os_error(), Some(2)))
            .is_ok(),
        std::env::vars().any(|(name, _)| name == "USERNAME" || name == "USERPROFILE"),
    ];
    let mut output = Vec::new();
    for number in [WAYS as u32, 1, WAYS as u32, 1, 0] {
        output.extend(number.to_le_bytes());
    }
    for is_open in ways {
        output.extend([u8::from(is_open); 4]);
    }
    std::io::stdout().write_all(&output).unwrap();
    ExitCode::SUCCESS
}

fn the_helper_is_locked_in() {
    let folder = TempFolder::new("escape");
    let secret = folder.0.join("secret");
    fs::write(&secret, "x").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // It has to look like a picture, or it would not even get there.
    let input = format!("\u{0}PNG\r\n\u{1a}\n{}\n{port}", secret.display());
    let mut input = input.into_bytes();
    input[0] = 0x89;

    // The same program without a sandbox gets out, so the ways are good ones.
    let helper = folder.helper("escape.exe");
    let mut free = Command::new(folder.0.join("escape.exe"))
        .args([DECODE_PICTURE, "100", "100"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    free.stdin.take().unwrap().write_all(&input).unwrap();
    let free = free.wait_with_output().unwrap();
    let free: Vec<u8> = free.stdout[20..].chunks(4).map(|way| way[0]).collect();
    // Whether the first one works depends on the network.
    assert_eq!(free[1..], [1; WAYS - 1], "without a sandbox: {free:?}");
    fs::remove_file(folder.0.join("secret.new")).unwrap();

    let picture = helper.picture(input, (100, 100), &Stop::default()).unwrap();
    let ways: Vec<u8> = picture.bgra.chunks(4).map(|way| way[0]).collect();
    assert_eq!(ways, [0; WAYS]);
    assert!(!folder.0.join("secret.new").exists());
}

fn closing_the_preview_ends_the_helper() {
    let folder = TempFolder::new("sleep");
    let helper = folder.helper("sleep.exe");
    let program = folder.0.join("sleep.exe");
    let picture = b"\x89PNG\r\n\x1a\n and more".to_vec();
    let stop = Arc::new(Stop::default());
    let stopped = std::thread::scope(|scope| {
        let shown = scope.spawn(|| helper.picture(picture.clone(), (100, 100), &stop));
        // A new program can start late, because Windows looks through it first.
        std::thread::sleep(Duration::from_secs(2));
        // A program that runs cannot be erased.
        assert!(fs::remove_file(&program).is_err(), "it does not run yet");
        let start = Instant::now();
        stop.stop();
        let shown = shown.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        shown
    });
    assert_eq!(stopped, Err(PreviewError::Stopped));

    // Without that, it is ended after a while.
    let start = Instant::now();
    let shown = helper.picture(picture, (100, 100), &Stop::default());
    assert_eq!(shown, Err(PreviewError::TooSlow));
    assert!(start.elapsed() < Duration::from_secs(7));
    let start = Instant::now();
    while fs::remove_file(&program).is_err() {
        assert!(start.elapsed() < Duration::from_secs(1), "it still runs");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Starts one helper once it is told to, and stays until this program is killed.
fn start_helper(previews: &WindowsPreview) -> ! {
    std::io::stdin().read_exact(&mut [0]).unwrap();
    let picture = b"\x89PNG\r\n\x1a\n and more".to_vec();
    let _ = previews.picture(picture, (100, 100), &Stop::default());
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Holds a program and all that it starts. Says at once when a program is started, and ends
/// none by itself before it is dropped.
struct Family {
    job: OwnedHandle,
    news: OwnedHandle,
}

impl Family {
    fn new(program: &Child) -> Self {
        // SAFETY: Both calls make a new handle, which nothing else owns.
        let (job, news) = unsafe {
            (
                OwnedHandle::from_raw_handle(CreateJobObjectW(None, None).unwrap().0),
                OwnedHandle::from_raw_handle(
                    CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1)
                        .unwrap()
                        .0,
                ),
            )
        };
        let family = Self { job, news };
        let port = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: null_mut(),
            CompletionPort: HANDLE(family.news.as_raw_handle()),
        };
        // SAFETY: All handles are open, and the pointer and size describe `port`, which has
        // the type that belongs to the class.
        unsafe {
            SetInformationJobObject(
                family.job(),
                JobObjectAssociateCompletionPortInformation,
                (&raw const port).cast(),
                size_of_val(&port) as u32,
            )
            .unwrap();
            AssignProcessToJobObject(family.job(), HANDLE(program.as_raw_handle())).unwrap();
        }
        family
    }

    fn job(&self) -> HANDLE {
        HANDLE(self.job.as_raw_handle())
    }

    /// Waits until `parent` has started a program.
    fn wait_for_a_child(&self, parent: &Child) {
        loop {
            let (mut message, mut key, mut id) = (0, 0, null_mut());
            // SAFETY: The handle is open, and the pointers are valid during the call. What
            // `id` gets is a number, which nothing follows.
            unsafe {
                GetQueuedCompletionStatus(
                    HANDLE(self.news.as_raw_handle()),
                    &raw mut message,
                    &raw mut key,
                    &raw mut id,
                    10_000,
                )
            }
            .unwrap();
            if message == JOB_OBJECT_MSG_NEW_PROCESS && id as usize != parent.id() as usize {
                return;
            }
        }
    }

    fn running(&self) -> u32 {
        let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: The handle is open, and the pointer and size describe `counts`, which has
        // the type that belongs to the class.
        unsafe {
            QueryInformationJobObject(
                Some(self.job()),
                JobObjectBasicAccountingInformation,
                (&raw mut counts).cast(),
                size_of_val(&counts) as u32,
                None,
            )
        }
        .unwrap();
        counts.ActiveProcesses
    }
}

impl Drop for Family {
    fn drop(&mut self) {
        // SAFETY: The handle is open. Only this test's programs are in the job.
        let _ = unsafe { TerminateJobObject(self.job(), 1) };
    }
}

/// The program is killed as soon as Windows says that the helper is there, or a little
/// later, while it is still busy with starting it.
fn a_program_that_is_killed_leaves_no_helper() {
    let folder = TempFolder::new("killed");
    folder.helper("sleep.exe");
    let mut left = 0;
    for round in 0..40 {
        let mut program = Command::new(std::env::current_exe().unwrap())
            .arg(START_HELPER)
            .arg(folder.0.join("sleep.exe"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let family = Family::new(&program);
        program.stdin.as_mut().unwrap().write_all(&[1]).unwrap();
        family.wait_for_a_child(&program);
        let start = Instant::now();
        while start.elapsed() < Duration::from_micros(50 * round) {}
        program.kill().unwrap();
        program.wait().unwrap();
        let start = Instant::now();
        while family.running() > 0 && start.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(5));
        }
        left += family.running();
    }
    assert_eq!(left, 0, "helpers that stayed, of 40");
}

/// Says what this Windows can do. That is no promise, so only harm would be a failure.
fn newer_kinds_do_no_harm() {
    // The smallest WebP there is: one pixel.
    let webp = b"RIFF\x1a\0\0\0WEBPVP8L\x0d\0\0\0\x2f\0\0\0\x10\x07\x10\x11\x11\x88\x88\xfe\x07\0";
    println!("WebP: {:?}", show(webp, (100, 100)));
    let heic = b"\0\0\0\x18ftypheic\0\0\0\0heicmif1";
    assert!(show(heic, (100, 100)).is_err());
}
