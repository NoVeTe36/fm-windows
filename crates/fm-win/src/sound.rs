//! Plays sound on the device that the person has chosen in Windows.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use fm_engine::{SoundFormat, SoundOutput, SoundSource, ui_thread};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
    IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Owned, Result};

/// Samples as numbers of 32 bits, between -1 and 1.
const FLOAT: u16 = 3;

/// How much sound Windows holds, in units of 100 ns. Enough to bridge a busy moment.
const BUFFER: i64 = 1_000_000;

/// How long to wait for a device that is gone, before the next one is tried.
const AGAIN: Duration = Duration::from_millis(500);

/// Sound through Windows, beside that of other programs.
pub struct WindowsSound;

struct Playing(Arc<AtomicBool>);

impl Drop for Playing {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl SoundOutput for WindowsSound {
    fn play(&self, format: SoundFormat, source: Arc<dyn SoundSource>) -> Box<dyn Send> {
        let is_over = Arc::new(AtomicBool::new(false));
        let end = Arc::clone(&is_over);
        // Without the thread, the movie is silent.
        let _ = thread::Builder::new()
            .name("sound".to_owned())
            .spawn(move || {
                ui_thread::assert_not_here();
                // SAFETY: Balanced below, on the same thread.
                let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                if com.is_err() {
                    return;
                }
                while !end.load(Ordering::Relaxed) {
                    // Headphones can be pulled out at any time, and then another device goes
                    // on. Without any, the movie is silent.
                    if play(format, &*source, &end).is_err() {
                        thread::sleep(AGAIN);
                    }
                }
                // SAFETY: Balances the call above. All interfaces are gone.
                unsafe { CoUninitialize() };
            });
        Box::new(Playing(is_over))
    }
}

/// Plays until the end, or until the device is gone.
fn play(format: SoundFormat, source: &dyn SoundSource, end: &AtomicBool) -> Result<()> {
    let channels = format.channels.min(8) as u16;
    let moment = channels * 4;
    let wave = WAVEFORMATEX {
        wFormatTag: FLOAT,
        nChannels: channels,
        nSamplesPerSec: format.rate,
        nAvgBytesPerSec: format.rate * u32::from(moment),
        nBlockAlign: moment,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    // SAFETY: COM is there on this thread. `wave` outlives the call that takes it, and the
    // event is closed after the client that uses it, as it was made first.
    let (event, client, output): (Owned<HANDLE>, IAudioClient, IAudioRenderClient) = unsafe {
        let event = Owned::new(CreateEventW(None, false, false, None)?);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            BUFFER,
            0,
            &raw const wave,
            None,
        )?;
        client.SetEventHandle(*event)?;
        let output = client.GetService()?;
        (event, client, output)
    };
    // SAFETY: Only asks.
    let (room, latency) = unsafe { (client.GetBufferSize()?, client.GetStreamLatency()?) };
    let latency = Duration::from_nanos(latency.max(0).cast_unsigned() * 100);
    let fill = || -> Result<()> {
        // What is taken now would be missing where the movie goes on.
        if end.load(Ordering::Relaxed) {
            return Ok(());
        }
        // SAFETY: Only asks.
        let waiting = unsafe { client.GetCurrentPadding() }?;
        let free = room.saturating_sub(waiting);
        if free == 0 {
            return Ok(());
        }
        let before = Duration::from_secs(waiting.into()) / format.rate.max(1);
        // SAFETY: Windows gives room for so many moments of all channels, aligned for them,
        // until it is given back. All bits are a valid number, and `fill` only writes.
        unsafe {
            let start = output.GetBuffer(free)?;
            let len = free as usize * usize::from(channels);
            start.write_bytes(0, len * 4);
            source.fill(
                std::slice::from_raw_parts_mut(start.cast(), len),
                before + latency,
            );
            output.ReleaseBuffer(free, 0)
        }
    };
    fill()?;
    // SAFETY: The client was made ready above.
    unsafe { client.Start() }?;
    let result = loop {
        if end.load(Ordering::Relaxed) {
            break Ok(());
        }
        // SAFETY: The event is open.
        let is_wanted = unsafe { WaitForSingleObject(*event, 200) } == WAIT_OBJECT_0;
        if is_wanted && let Err(error) = fill() {
            break Err(error);
        }
        if !is_wanted {
            // A device that is gone wakes nobody, but this says so.
            // SAFETY: Only asks.
            unsafe { client.GetCurrentPadding() }?;
        }
    };
    // SAFETY: Nothing else uses the client.
    let _ = unsafe { client.Stop() };
    result
}
