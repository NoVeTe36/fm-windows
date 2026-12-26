//! Plays movies with what comes with Windows, taken apart in a program that can do no harm.
//!
//! The helper gets one open file and nothing else. It sends pictures and sound with their
//! times, as fast as they are taken from it, so that a movie rests when nobody reads.

use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use fm_core::{MovieKind, movie_kind};
use fm_engine::{
    Frame, Jumper, Movie, MovieFacts, MovieParts, Part, PreviewError, SoundFormat, Stop,
};
use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL, HANDLE, S_FALSE, S_OK, STG_E_ACCESSDENIED};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaType, IMFSample, IMFSourceReader, MF_BYTESTREAM_CONTENT_TYPE,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_MT_VIDEO_ROTATION, MF_PD_DURATION, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_DISABLE_DXVA, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION, MFAudioFormat_Float,
    MFCreateAttributes, MFCreateMFByteStreamOnStream, MFCreateMediaType,
    MFCreateSourceReaderFromByteStream, MFMediaType_Audio, MFMediaType_Video, MFSTARTUP_LITE,
    MFStartup, MFVideoFormat_RGB32,
};
use windows::Win32::Storage::FileSystem::{GetFileSizeEx, ReadFile};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE,
    STATFLAG, STATSTG, STGC, STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_SET,
};
use windows::Win32::System::IO::OVERLAPPED;
use windows::core::{Error, GUID, HRESULT, HSTRING, Interface, Ref, Result, implement};

use crate::file::File;
use crate::sandbox;

/// The first argument that turns this program into the helper.
pub const DECODE_MOVIE: &str = "--decode-movie";

/// Larger pictures are made to fit. More would only be work.
const MOST_WIDTH: u32 = 1280;
const MOST_HEIGHT: u32 = 720;

/// Nobody makes movies larger than this.
const LARGEST_SIDE: u32 = 16_384;

/// How long the first answer may take.
const LONGEST: Duration = Duration::from_secs(10);

/// Before each part: its kind, its turn, its time in two halves, three numbers, and how many
/// bytes follow.
const NUMBERS: usize = 8;
const HEADER: usize = NUMBERS * 4;

const FACTS: u32 = 1;
const FRAME: u32 = 2;
const SOUND: u32 = 3;
const END: u32 = 4;
const FAILED: u32 = 5;

/// The most sound in one part, which is far more than a decoder gives at once.
const MOST_SOUND: usize = 4 * 1024 * 1024;

/// Behind the first header: width and height before they were made to fit, how many samples a
/// second has, and how many channels. The last two are 0 without sound.
const MORE_FACTS: usize = 16;

/// A time in units of 100 ns, as an order to go there.
const ORDER: usize = 8;

fn units(time: Duration) -> i64 {
    i64::try_from(time.as_nanos() / 100).unwrap_or(i64::MAX)
}

fn time(units: i64) -> Duration {
    // What comes before the start is due at once.
    Duration::from_nanos(u64::try_from(units).unwrap_or(0).saturating_mul(100))
}

// In the application, which believes nothing that the helper says without a look.

struct Header {
    kind: u32,
    turn: u32,
    at: Duration,
    numbers: [u32; 3],
    len: usize,
}

fn read_header(from: &mut impl Read) -> std::io::Result<Header> {
    let mut bytes = [0; HEADER];
    from.read_exact(&mut bytes)?;
    let mut numbers = [0; NUMBERS];
    for (number, bytes) in numbers.iter_mut().zip(bytes.as_chunks().0) {
        *number = u32::from_le_bytes(*bytes);
    }
    let [kind, turn, low, high, a, b, c, len] = numbers;
    Ok(Header {
        kind,
        turn,
        at: time((u64::from(high) << 32 | u64::from(low)).cast_signed()),
        numbers: [a, b, c],
        len: len as usize,
    })
}

struct Parts {
    from: BufReader<std::fs::File>,
    facts: MovieFacts,
    /// Gone once the first picture is there. Until then the helper has little time.
    haste: Option<Haste>,
    /// Nobody wants it any more.
    is_closed: Arc<AtomicBool>,
}

struct Haste {
    _tell: mpsc::Sender<()>,
    is_late: Arc<AtomicBool>,
}

/// Why the helper is gone. Without a reason, the content of the file has ended it.
fn why_gone(haste: Option<&Haste>, is_closed: &AtomicBool) -> PreviewError {
    if is_closed.load(Ordering::SeqCst) {
        PreviewError::Stopped
    } else if haste.is_some_and(|haste| haste.is_late.load(Ordering::SeqCst)) {
        PreviewError::TooSlow
    } else {
        PreviewError::Damaged
    }
}

impl MovieParts for Parts {
    fn next(&mut self) -> std::result::Result<(u32, Part), PreviewError> {
        let gone = |haste: &Option<Haste>| why_gone(haste.as_ref(), &self.is_closed);
        let header = read_header(&mut self.from).map_err(|_| gone(&self.haste))?;
        let mut rest = |len: usize| {
            let mut bytes = vec![0; len];
            let read = self.from.read_exact(&mut bytes);
            read.map(|()| bytes).map_err(|_| gone(&self.haste))
        };
        let (width, height) = (self.facts.width, self.facts.height);
        let picture = width as usize * height as usize * 4;
        let part = match header.kind {
            FRAME if header.len == picture => {
                let bgra = rest(picture)?;
                self.haste = None;
                Part::Frame(Frame {
                    at: header.at,
                    width,
                    height,
                    bgra,
                })
            }
            SOUND if is_sound(self.facts.sound, header.len) => {
                let bytes = rest(header.len)?;
                let samples = bytes.as_chunks().0.iter();
                // A number that is none would be a loud noise or worse.
                let sample = |bytes: &[u8; 4]| {
                    let sample = f32::from_le_bytes(*bytes);
                    if sample.is_finite() {
                        sample.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }
                };
                Part::Sound {
                    at: header.at,
                    samples: samples.map(sample).collect(),
                }
            }
            END => Part::End,
            FAILED => return Err(why_of(header.numbers[0])),
            _ => return Err(PreviewError::Damaged),
        };
        Ok((header.turn, part))
    }
}

/// Whether so many bytes can be sound for a movie with this format.
fn is_sound(format: Option<SoundFormat>, len: usize) -> bool {
    format.is_some_and(|format| {
        len > 0 && len <= MOST_SOUND && len.is_multiple_of(format.channels as usize * 4)
    })
}

struct Orders {
    is_closed: Arc<AtomicBool>,
    to: std::fs::File,
    job: Arc<sandbox::Job>,
}

impl Jumper for Orders {
    fn jump(&mut self, to: Duration) {
        // Fails only when the helper is gone, which the parts tell.
        let _ = self.to.write_all(&units(to).to_le_bytes());
    }
}

impl Drop for Orders {
    fn drop(&mut self) {
        self.is_closed.store(true, Ordering::SeqCst);
        self.job.end();
    }
}

/// Opens a movie. The content of `file` is on this drive, and begins with `start`.
pub(crate) fn open(
    helper: &Path,
    file: &File,
    start: &[u8],
    within: (u32, u32),
    stop: &Stop,
) -> std::result::Result<Movie, PreviewError> {
    let kind = movie_kind(start).ok_or(PreviewError::NotSupported)?;
    let within = (
        within.0.clamp(16, MOST_WIDTH),
        within.1.clamp(16, MOST_HEIGHT),
    );
    let kind = match kind {
        MovieKind::Mp4 => "video/mp4",
        MovieKind::Avi => "video/avi",
        MovieKind::Wmv => "video/x-ms-wmv",
        MovieKind::Matroska => "video/x-matroska",
    };
    let arguments = format!("{DECODE_MOVIE} {} {} {kind}", within.0, within.1);
    let running = sandbox::start_with(helper, &arguments, file).map_err(sandbox::error)?;
    let job = Arc::new(running.job);
    let is_closed = Arc::new(AtomicBool::new(false));
    let orders = Orders {
        is_closed: Arc::clone(&is_closed),
        to: running.input,
        job: Arc::clone(&job),
    };
    let mut from = BufReader::new(running.output);

    let (tell, told) = mpsc::channel::<()>();
    let is_late = Arc::new(AtomicBool::new(false));
    let late = Arc::clone(&is_late);
    let stopped = Arc::clone(&job);
    stop.on_stop(Box::new(move || stopped.end()));
    let watch = thread::Builder::new().name("movie".to_owned());
    watch
        .spawn(move || {
            if told.recv_timeout(LONGEST) == Err(mpsc::RecvTimeoutError::Timeout) {
                late.store(true, Ordering::SeqCst);
                job.end();
            }
        })
        .map_err(|error| PreviewError::Other {
            code: error.raw_os_error().unwrap_or_default().cast_unsigned(),
        })?;
    let facts = read_facts(&mut from, within);
    if stop.is_stopped() {
        return Err(PreviewError::Stopped);
    }
    let haste = Haste {
        _tell: tell,
        is_late,
    };
    if haste.is_late.load(Ordering::SeqCst) {
        return Err(PreviewError::TooSlow);
    }
    let facts = facts?;
    Ok(Movie {
        facts,
        parts: Box::new(Parts {
            from,
            facts,
            haste: Some(haste),
            is_closed,
        }),
        jumper: Box::new(orders),
    })
}

fn read_facts(
    from: &mut impl Read,
    within: (u32, u32),
) -> std::result::Result<MovieFacts, PreviewError> {
    let header = read_header(from).map_err(|_| PreviewError::Damaged)?;
    if header.kind == FAILED {
        return Err(why_of(header.numbers[0]));
    }
    let mut more = [0; MORE_FACTS];
    if header.kind != FACTS || header.len != MORE_FACTS || from.read_exact(&mut more).is_err() {
        return Err(PreviewError::Damaged);
    }
    let mut numbers = [0; 4];
    for (number, bytes) in numbers.iter_mut().zip(more.as_chunks().0) {
        *number = u32::from_le_bytes(*bytes);
    }
    let [original_width, original_height, rate, channels] = numbers;
    let [width, height, _] = header.numbers;
    let is_possible = (1..=within.0).contains(&width)
        && (1..=within.1).contains(&height)
        && (1..=LARGEST_SIDE).contains(&original_width)
        && (1..=LARGEST_SIDE).contains(&original_height)
        && ((rate == 0 && channels == 0)
            || ((8_000..=192_000).contains(&rate) && (1..=8).contains(&channels)));
    if !is_possible {
        return Err(PreviewError::Damaged);
    }
    Ok(MovieFacts {
        width,
        height,
        original: (original_width, original_height),
        length: header.at,
        sound: (rate > 0).then_some(SoundFormat { rate, channels }),
    })
}

/// What Media Foundation says when Windows has nothing for this kind of movie.
fn why_of(code: u32) -> PreviewError {
    let error = HRESULT(code.cast_signed());
    use windows::Win32::Media::MediaFoundation::{
        MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_TOPO_CODEC_NOT_FOUND,
        MF_E_UNSUPPORTED_BYTESTREAM_TYPE, MF_E_UNSUPPORTED_FORMAT, MF_E_UNSUPPORTED_SERVICE,
    };
    const OF_MEDIA_FOUNDATION: u32 = 0xC00D;
    const NONE_FOR_THIS: [HRESULT; 5] = [
        MF_E_INVALIDMEDIATYPE,
        MF_E_TOPO_CODEC_NOT_FOUND,
        MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
        MF_E_UNSUPPORTED_FORMAT,
        MF_E_UNSUPPORTED_SERVICE,
    ];
    if error == MF_E_INVALIDSTREAMNUMBER {
        // Sound alone, in the same wrapping.
        PreviewError::NotSupported
    } else if NONE_FOR_THIS.contains(&error) {
        PreviewError::NoDecoder
    } else if error.0.cast_unsigned() >> 16 == OF_MEDIA_FOUNDATION {
        PreviewError::Damaged
    } else {
        // Not about the movie.
        PreviewError::Other {
            code: error.0.cast_unsigned(),
        }
    }
}

// In the helper.

/// Sends one part, whose kind, turn, time and numbers come first.
fn send(kind: u32, turn: u32, at: i64, numbers: [u32; 3], rest: &[u8]) -> std::io::Result<()> {
    let at = at.cast_unsigned();
    let [a, b, c] = numbers;
    let len = rest.len() as u32;
    let mut header = Vec::with_capacity(HEADER);
    for number in [kind, turn, at as u32, (at >> 32) as u32, a, b, c, len] {
        header.extend(number.to_le_bytes());
    }
    let mut output = std::io::stdout().lock();
    output.write_all(&header)?;
    output.write_all(rest)?;
    output.flush()
}

/// The jumps that were asked for: how many, and where the last one leads.
type Asked = Arc<Mutex<(u32, i64)>>;

/// The whole work of the helper. The arguments behind [`DECODE_MOVIE`] are the largest width
/// and height, what the file is, and the number of its handle.
pub fn decode_movie() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(2).collect();
    let [width, height, kind, file] = &arguments[..] else {
        return ExitCode::FAILURE;
    };
    let (Ok(width), Ok(height), Ok(file)) = (width.parse(), height.parse(), file.parse()) else {
        return ExitCode::FAILURE;
    };
    // SAFETY: The application made this handle for this process, and nothing else uses it.
    let file = unsafe { File::from_handle(HANDLE(std::ptr::without_provenance_mut(file))) };

    let asked = Asked::default();
    let ask = Arc::clone(&asked);
    let orders = thread::Builder::new().spawn(move || {
        let mut order = [0; ORDER];
        while std::io::stdin().read_exact(&mut order).is_ok() {
            let mut asked = ask.lock().unwrap_or_else(PoisonError::into_inner);
            *asked = (asked.0.wrapping_add(1), i64::from_le_bytes(order));
        }
        // Nobody wants the movie any more.
        std::process::exit(0);
    });
    if orders.is_err() {
        return ExitCode::FAILURE;
    }
    match play(file, kind, (width, height), &asked) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let code = error.code().0.cast_unsigned();
            let _ = send(FAILED, 0, 0, [code, 0, 0], &[]);
            ExitCode::FAILURE
        }
    }
}

/// Which of the two streams comes next, and whether they are at their ends.
#[derive(Default)]
struct Track {
    is_there: bool,
    is_over: bool,
    /// The time of its last part.
    at: i64,
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0.cast_unsigned();
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0.cast_unsigned();

fn play(file: File, kind: &str, within: (u32, u32), asked: &Asked) -> Result<()> {
    // SAFETY: The first use of COM and of Media Foundation in this process, which ends with
    // them.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
    }
    let reader = open_reader(file, kind)?;
    let (size, original) = choose_video(&reader, within)?;
    let sound = choose_sound(&reader);
    // Back from the look at the first pictures. Any earlier, there would be no sound.
    // SAFETY: The null GUID means that times are in units of 100 ns.
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0_i64)) }?;
    let length = length(&reader);
    let (rate, channels) = sound.unwrap_or_default();
    let mut more = Vec::with_capacity(MORE_FACTS);
    for number in [original.0, original.1, rate, channels] {
        more.extend(number.to_le_bytes());
    }
    let sent = |sent: std::io::Result<()>| sent.map_err(|_| Error::from(E_FAIL));
    sent(send(FACTS, 0, length, [size.0, size.1, 0], &more))?;

    let mut turn = 0;
    let mut video = Track {
        is_there: true,
        ..Track::default()
    };
    let mut audio = Track {
        is_there: sound.is_some(),
        ..Track::default()
    };
    let mut has_ended = false;
    // Where the last jump leads. Movies can only begin at some of their pictures, so there
    // may be many before it.
    let mut target = 0;
    let mut skipped: Option<(i64, IMFSample)> = None;
    let send_picture = |turn, at, sample: &IMFSample| {
        // It can change in the middle of a movie.
        // SAFETY: Only asks.
        let form = unsafe { reader.GetCurrentMediaType(VIDEO) }?;
        let picture = with_bytes(sample, |bytes| picture(bytes, &form, size))?;
        sent(send(FRAME, turn, at, [0; 3], &picture.ok_or(E_FAIL)?))
    };
    loop {
        let (now, to) = *asked.lock().unwrap_or_else(PoisonError::into_inner);
        if now != turn {
            turn = now;
            target = to.max(0);
            if length > 0 {
                target = target.min(length);
            }
            skipped = None;
            let to = PROPVARIANT::from(target);
            // SAFETY: The null GUID means that times are in units of 100 ns.
            unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &to) }?;
            for track in [&mut video, &mut audio] {
                track.is_over = false;
                track.at = i64::MIN;
            }
            has_ended = false;
        }
        if video.is_over && (audio.is_over || !audio.is_there) {
            if !has_ended {
                sent(send(END, turn, 0, [0; 3], &[]))?;
                has_ended = true;
            }
            // The person may still go back.
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        let is_sound = audio.is_there && !audio.is_over && (video.is_over || audio.at < video.at);
        let (stream, track) = if is_sound {
            (AUDIO, &mut audio)
        } else {
            (VIDEO, &mut video)
        };
        let (mut flags, mut at, mut sample) = (0, 0, None);
        // SAFETY: The pointers are valid during the call.
        unsafe {
            reader.ReadSample(
                stream,
                0,
                None,
                Some(&raw mut flags),
                Some(&raw mut at),
                Some(&raw mut sample),
            )
        }?;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0.cast_unsigned() != 0 {
            track.is_over = true;
            // The last picture is all there is to see at the end.
            if !is_sound && let Some((at, sample)) = skipped.take() {
                send_picture(turn, at, &sample)?;
            }
        }
        let Some(sample) = sample else {
            continue;
        };
        track.at = at;
        // SAFETY: Only asks. Without an answer it is taken for a moment.
        let lasts = unsafe { sample.GetSampleDuration() }.unwrap_or(1);
        let is_before = at.saturating_add(lasts) <= target;
        if is_sound && is_before {
            continue;
        }
        if is_sound {
            let bytes = with_bytes(&sample, <[u8]>::to_vec)?;
            for bytes in bytes.chunks(MOST_SOUND) {
                sent(send(SOUND, turn, at, [0; 3], bytes))?;
            }
        } else if is_before {
            skipped = Some((at, sample));
        } else {
            skipped = None;
            send_picture(turn, at, &sample)?;
        }
    }
}

fn open_reader(file: File, kind: &str) -> Result<IMFSourceReader> {
    let stream: IStream = Content {
        file,
        at: Mutex::new(0),
    }
    .into();
    // SAFETY: Both take interfaces that live on in what they return.
    unsafe {
        let stream = MFCreateMFByteStreamOnStream(&stream)?;
        let kind = HSTRING::from(kind);
        let attributes: IMFAttributes = stream.cast()?;
        attributes.SetString(&MF_BYTESTREAM_CONTENT_TYPE, &kind)?;
        let mut wishes = None;
        MFCreateAttributes(&raw mut wishes, 2)?;
        let wishes = wishes.ok_or(E_FAIL)?;
        // Fits the pictures into the size that is asked for, and turns them.
        wishes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        // The drivers of the graphics card stay out of this.
        wishes.SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 1)?;
        let reader = MFCreateSourceReaderFromByteStream(&stream, &wishes)?;
        let all = MF_SOURCE_READER_ALL_STREAMS.0.cast_unsigned();
        reader.SetStreamSelection(all, false)?;
        Ok(reader)
    }
}

fn pair(value: u64) -> (u32, u32) {
    ((value >> 32) as u32, value as u32)
}

fn joined((high, low): (u32, u32)) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

/// Asks for pictures that fit, and returns their size and the one before.
fn choose_video(reader: &IMFSourceReader, within: (u32, u32)) -> Result<((u32, u32), (u32, u32))> {
    // SAFETY: All of these work on interfaces that are there, with values that Windows
    // copies.
    unsafe {
        reader.SetStreamSelection(VIDEO, true)?;
        let native = reader.GetNativeMediaType(VIDEO, 0)?;
        let mut original = pair(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let (across, down) = native
            .GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO)
            .map_or((1, 1), pair);
        original.0 = in_squares(original.0, across, down);
        // A phone held upright films lying pictures and says so.
        if matches!(native.GetUINT32(&MF_MT_VIDEO_ROTATION), Ok(90 | 270)) {
            original = (original.1, original.0);
        }
        let size = fit(original, within);
        let form = MFCreateMediaType()?;
        form.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        form.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        form.SetUINT64(&MF_MT_FRAME_SIZE, joined(size))?;
        form.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, joined((1, 1)))?;
        form.SetUINT32(&MF_MT_DEFAULT_STRIDE, size.0 * 4)?;
        if let Some(rate) = hidden_rate(reader, &native)? {
            form.SetUINT64(&MF_MT_FRAME_RATE, joined(rate))?;
        }
        reader.SetCurrentMediaType(VIDEO, None, &form)?;
        Ok((size, original))
    }
}

/// How many pictures there are to look at, to know how fast they follow each other.
const LOOKED_AT: usize = 32;

/// How many pictures a second really has, as a fraction, if the file says that there are
/// fewer. Some Matroska files say half, and Windows would leave out every other picture.
///
/// Has to come before a format is chosen: until then the pictures are not even unpacked. The
/// reader is somewhere behind the start afterwards.
fn hidden_rate(reader: &IMFSourceReader, native: &IMFMediaType) -> Result<Option<(u32, u32)>> {
    // SAFETY: Only asks.
    let said = unsafe { native.GetUINT64(&MF_MT_FRAME_RATE) }.map(pair);
    let Ok((said, per @ 1..)) = said else {
        return Ok(None);
    };
    let mut times = Vec::with_capacity(LOOKED_AT);
    while times.len() < LOOKED_AT {
        let (mut flags, mut at, mut sample) = (0, 0, None);
        // SAFETY: The pointers are valid during the call.
        unsafe {
            reader.ReadSample(
                VIDEO,
                0,
                None,
                Some(&raw mut flags),
                Some(&raw mut at),
                Some(&raw mut sample),
            )
        }?;
        if sample.is_some() {
            times.push(at);
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0.cast_unsigned() != 0 {
            break;
        }
    }
    Ok(faster_than(f64::from(said) / f64::from(per), times))
}

/// The rate of pictures at these times, if it is clearly more than `said`.
fn faster_than(said: f64, mut times: Vec<i64>) -> Option<(u32, u32)> {
    const SECOND: u32 = 10_000_000;
    // They come in the order in which they are unpacked.
    times.sort_unstable();
    let gaps = times.array_windows();
    let mut gaps: Vec<i64> = gaps.map(|[from, to]| to.saturating_sub(*from)).collect();
    gaps.sort_unstable();
    let gap = u32::try_from(*gaps.get(gaps.len() / 2)?).ok()?;
    // More than 240 a second is no movie but a mistake.
    let is_faster = gap >= SECOND / 240 && f64::from(SECOND) / f64::from(gap) > said * 1.1;
    is_faster.then_some((SECOND, gap))
}

/// The width in pixels that are as wide as high.
fn in_squares(width: u32, across: u32, down: u32) -> u32 {
    if across == 0 || down == 0 {
        return width;
    }
    let width = u64::from(width) * u64::from(across) / u64::from(down);
    width.clamp(1, u64::from(LARGEST_SIDE)) as u32
}

/// The largest size of the same shape that fits, but no larger than it is. Both sides are
/// even, as many decoders want them.
fn fit(size: (u32, u32), within: (u32, u32)) -> (u32, u32) {
    let (width, height) = (f64::from(size.0.max(1)), f64::from(size.1.max(1)));
    let scale = (f64::from(within.0) / width)
        .min(f64::from(within.1) / height)
        .min(1.0);
    let side = |length: f64, most: u32| ((length * scale) as u32 & !1).clamp(2, most);
    (side(width, within.0), side(height, within.1))
}

/// Asks for sound as numbers, and returns how many a second has and for how many channels.
/// A movie whose sound nobody knows plays without it.
fn choose_sound(reader: &IMFSourceReader) -> Option<(u32, u32)> {
    let choose = |format: Option<(u32, u32)>| -> Result<(u32, u32)> {
        // SAFETY: As for the pictures.
        unsafe {
            reader.SetStreamSelection(AUDIO, true)?;
            let form: IMFMediaType = MFCreateMediaType()?;
            form.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            form.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            if let Some((rate, channels)) = format {
                form.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                form.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
            }
            reader.SetCurrentMediaType(AUDIO, None, &form)?;
            let form = reader.GetCurrentMediaType(AUDIO)?;
            Ok((
                form.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?,
                form.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?,
            ))
        }
    };
    let format = choose(Some((48_000, 2))).or_else(|_| choose(None));
    if format.is_err() {
        // SAFETY: Only says that this stream is not wanted, if there is one.
        let _ = unsafe { reader.SetStreamSelection(AUDIO, false) };
    }
    format.ok()
}

/// In units of 100 ns, or 0 when the file does not say.
fn length(reader: &IMFSourceReader) -> i64 {
    let source = MF_SOURCE_READER_MEDIASOURCE.0.cast_unsigned();
    // SAFETY: Only asks.
    let length = unsafe { reader.GetPresentationAttribute(source, &MF_PD_DURATION) };
    let length = length.and_then(|length| u64::try_from(&length));
    length.map_or(0, |length| i64::try_from(length).unwrap_or(0))
}

fn with_bytes<R>(sample: &IMFSample, work: impl FnOnce(&[u8]) -> R) -> Result<R> {
    let (mut start, mut len) = (std::ptr::null_mut(), 0);
    // SAFETY: Between the two calls the buffer stays where it is, with that many bytes.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        buffer.Lock(&raw mut start, None, Some(&raw mut len))?;
        let result = if start.is_null() {
            work(&[])
        } else {
            work(std::slice::from_raw_parts(start, len as usize))
        };
        buffer.Unlock()?;
        Ok(result)
    }
}

/// The rows from the top, without gaps, or nothing if they are not all there.
fn picture(bytes: &[u8], form: &IMFMediaType, size: (u32, u32)) -> Option<Vec<u8>> {
    // SAFETY: Both only ask.
    let (stride, theirs) = unsafe {
        (
            form.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok(),
            form.GetUINT64(&MF_MT_FRAME_SIZE).ok().map(pair),
        )
    };
    if theirs != Some(size) {
        return None;
    }
    let row = size.0 as usize * 4;
    // Below zero, the last row comes first.
    let stride = stride.map_or(row as i32, u32::cast_signed);
    let step = stride.unsigned_abs() as usize;
    let rows = (0..size.1 as usize).map(|y| {
        let y = if stride < 0 {
            size.1 as usize - 1 - y
        } else {
            y
        };
        let start = y.checked_mul(step)?;
        bytes.get(start..start.checked_add(row)?)
    });
    let mut picture = Vec::with_capacity(row * size.1 as usize);
    for row in rows {
        picture.extend_from_slice(row?);
    }
    // Windows leaves anything in the fourth byte.
    for pixel in picture.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    Some(picture)
}

/// The open file for Media Foundation, which can only read it.
#[implement(IStream)]
struct Content {
    file: File,
    at: Mutex<u64>,
}

impl Content {
    fn len(&self) -> Result<u64> {
        let mut len = 0;
        // SAFETY: The file is open, and `len` is valid during the call.
        unsafe { GetFileSizeEx(self.file.handle(), &raw mut len) }?;
        Ok(len.cast_unsigned())
    }
}

impl ISequentialStream_Impl for Content_Impl {
    fn Read(&self, to: *mut core::ffi::c_void, len: u32, read: *mut u32) -> HRESULT {
        let mut at = self.at.lock().unwrap_or_else(PoisonError::into_inner);
        let mut place = OVERLAPPED::default();
        place.Anonymous.Anonymous.Offset = *at as u32;
        place.Anonymous.Anonymous.OffsetHigh = (*at >> 32) as u32;
        let mut done = 0;
        // SAFETY: The caller gives room for `len` bytes. The file was opened to wait for the
        // end of each read, so nothing is written after the call. At the end of the file it
        // fails and reads nothing.
        let result = unsafe {
            let to = std::slice::from_raw_parts_mut(to.cast(), len as usize);
            ReadFile(
                self.file.handle(),
                Some(to),
                Some(&raw mut done),
                Some(&raw mut place),
            )
        };
        *at += u64::from(done);
        if !read.is_null() {
            // SAFETY: Not null, so the caller wants the number there.
            unsafe { *read = done };
        }
        match result {
            Ok(()) if done == len => S_OK,
            Ok(()) => S_FALSE,
            Err(error) if error.code() == windows::Win32::Foundation::ERROR_HANDLE_EOF.into() => {
                S_FALSE
            }
            Err(error) => error.code(),
        }
    }

    fn Write(&self, _: *const core::ffi::c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for Content_Impl {
    fn Seek(&self, by: i64, from: STREAM_SEEK, now: *mut u64) -> Result<()> {
        let mut at = self.at.lock().unwrap_or_else(PoisonError::into_inner);
        let start = match from {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => *at,
            _ => self.len()?,
        };
        *at = start.checked_add_signed(by).ok_or(E_FAIL)?;
        if !now.is_null() {
            // SAFETY: Not null, so the caller wants the number there.
            unsafe { *now = *at };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(&self, _: Ref<'_, IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }

    fn Revert(&self) -> Result<()> {
        Ok(())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Stat(&self, facts: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        let len = self.len()?;
        // SAFETY: The caller gives room for the facts.
        unsafe {
            facts.write(STATSTG {
                r#type: STGTY_STREAM.0.cast_unsigned(),
                cbSize: len,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn Clone(&self) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_their_shape() {
        assert_eq!(fit((1920, 1080), (1280, 720)), (1280, 720));
        assert_eq!(fit((320, 180), (1280, 720)), (320, 180));
        assert_eq!(fit((1080, 1920), (600, 600)), (336, 600));
        assert_eq!(fit((16_384, 2), (100, 100)), (100, 2));
        assert_eq!(in_squares(720, 16, 15), 768);
        assert_eq!(in_squares(720, 0, 0), 720);
    }

    #[test]
    fn times_go_both_ways() {
        assert_eq!(
            time(units(Duration::from_millis(1500))),
            Duration::from_millis(1500)
        );
        assert_eq!(time(-1), Duration::ZERO);
    }

    #[test]
    fn a_file_that_says_too_few_pictures_is_found_out() {
        let every = |gap: i64| (0..32).map(|at| at * gap).collect::<Vec<_>>();
        let rate = Some((10_000_000, 400_000));
        assert_eq!(faster_than(12.5, every(400_000)), rate);
        assert_eq!(faster_than(25.0, every(400_000)), None);
        assert_eq!(faster_than(30.0, every(400_000)), None);
        assert_eq!(
            faster_than(12.5, vec![0, 1_200_000, 400_000, 800_000]),
            rate
        );
        assert_eq!(faster_than(25.0, every(10_000)), None);
        assert_eq!(faster_than(25.0, vec![0]), None);
    }

    /// The helper may be in the hands of whoever made the file.
    #[test]
    fn nonsense_from_the_helper_is_damage() {
        let bytes =
            |numbers: &[u32]| -> Vec<u8> { numbers.iter().flat_map(|n| n.to_le_bytes()).collect() };
        let facts = |numbers: &[u32]| read_facts(&mut &bytes(numbers)[..], (100, 100));
        let good = [FACTS, 0, 0, 0, 100, 50, 0, 16, 200, 100, 48_000, 2];
        assert!(facts(&good).is_ok());
        for (at, number) in [(0, 9), (4, 101), (5, 0), (7, 15), (8, 0), (10, 1), (11, 9)] {
            let mut bad = good;
            bad[at] = number;
            assert_eq!(facts(&bad), Err(PreviewError::Damaged), "{at}: {number}");
        }
        for len in 0..good.len() {
            assert_eq!(facts(&good[..len]), Err(PreviewError::Damaged));
        }
    }

    #[test]
    fn only_right_parts_are_taken() {
        let path = std::env::temp_dir().join(format!("fm-parts-{}", std::process::id()));
        let format = Some(SoundFormat {
            rate: 48_000,
            channels: 2,
        });
        let next = |sound: Option<SoundFormat>, kind: u32, len: u32, bytes: &[u8]| {
            let numbers = [kind, 7, 10_000, 0, 0, 0, 0, len];
            let mut all: Vec<u8> = numbers.iter().flat_map(|n| n.to_le_bytes()).collect();
            all.extend(bytes);
            std::fs::write(&path, all).unwrap();
            let mut parts = Parts {
                from: BufReader::new(std::fs::File::open(&path).unwrap()),
                facts: MovieFacts {
                    width: 2,
                    height: 1,
                    original: (2, 1),
                    length: Duration::ZERO,
                    sound,
                },
                haste: None,
                is_closed: Arc::default(),
            };
            parts.next()
        };
        let frame = next(None, FRAME, 8, &[9; 8]).unwrap();
        assert!(matches!(frame, (7, Part::Frame(frame)) if frame.at == Duration::from_millis(1)));
        let mut loud = f32::NAN.to_le_bytes().to_vec();
        loud.extend(9.0_f32.to_le_bytes());
        let Ok((7, Part::Sound { samples, .. })) = next(format, SOUND, 8, &loud) else {
            panic!("no sound");
        };
        assert_eq!(samples, [0.0, 1.0]);
        for (sound, kind, len, bytes) in [
            (None, FRAME, 4, 8),
            (None, FRAME, u32::MAX, 8),
            (None, FRAME, 8, 7),
            (None, SOUND, 8, 8),
            (format, SOUND, 0, 0),
            (format, SOUND, 4, 4),
            (format, SOUND, u32::MAX - 7, 8),
            (None, FACTS, 0, 0),
            (None, 77, 0, 0),
        ] {
            let result = next(sound, kind, len, &vec![1; bytes]);
            assert_eq!(result, Err(PreviewError::Damaged), "{kind} {len}");
        }
        std::fs::remove_file(path).unwrap();
    }
}
