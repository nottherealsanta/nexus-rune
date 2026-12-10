//! Playback for a saved recording's WAV (`GET /api/recordings/{id}/audio.wav`).
//!
//! One `RecorderPlayer` per recording view. The player owns the decoded mono f32 samples and, on every
//! target that can play, an audio output. The UI reads a live [`position_samples`](RecorderPlayer::position_samples)
//! each frame, so it should redraw while [`needs_animation`](RecorderPlayer::needs_animation) is true (a
//! poll can simply `tx.wake_after(16ms)`).
//!
//! * Native (macOS): `rune_media::AudioOutput` push mode at the WAV's own rate (the OS resamples). Position
//!   comes from the output clock (`heard_frames`). `AudioOutput` has no seek, so a seek restarts the output
//!   from the new offset.
//! * Web: `AudioContext.decodeAudioData` and an `AudioBufferSourceNode` started at the seek offset; position
//!   comes from `AudioContext.currentTime`.
//! * iOS: compiling is all that is required; `load` reports playback as unavailable, like `voice`.

#[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use rune::{AppHandle, Tx};

const MIN_RATE: u32 = 8_000;

#[cfg(all(test, not(target_arch = "wasm32"), not(target_os = "ios")))]
static TEST_SILENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One WAV decoded to mono f32 samples.
#[derive(Debug)]
pub struct Wav {
    pub rate: u32,
    pub samples: Vec<f32>,
}

impl Wav {
    pub fn duration_samples(&self) -> u64 { self.samples.len() as u64 }
}

/// Parse a RIFF/WAVE file into mono f32 samples.
///
/// Core writes 16 kHz mono PCM16, but the parser walks the chunk list (so a `LIST` chunk before `fmt ` or
/// `data` is fine), accepts PCM16 mono/stereo and PCM16 with the extensible format tag, downmixes stereo,
/// and tolerates a streamed `data` chunk whose declared size runs past the bytes actually received.
pub fn parse_wav(bytes: &[u8]) -> Result<Wav, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let (mut rate, mut channels, mut bits) = (0u32, 0u16, 0u16);
    let mut pcm = false;
    let mut data: Option<&[u8]> = None;
    let mut at = 12usize;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let declared = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let start = at + 8;
        // A streamed `data` chunk can claim more than was delivered; use what is here.
        let end = start.saturating_add(declared).min(bytes.len());
        let body = &bytes[start..end];
        if id == b"fmt " && body.len() >= 16 {
            let tag = u16::from_le_bytes(body[0..2].try_into().unwrap());
            pcm = tag == 1 || (tag == 0xFFFE && body.len() >= 26 && u16::from_le_bytes(body[24..26].try_into().unwrap()) == 1);
            channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
        } else if id == b"data" && data.is_none() {
            data = Some(body);
        }
        // Chunks are word-aligned: an odd payload has one pad byte.
        let advance = 8usize.saturating_add(declared).saturating_add(declared & 1);
        if at.saturating_add(advance) <= at { break; }
        at = at.saturating_add(advance);
    }
    let data = data.ok_or("WAV has no data chunk")?;
    if !pcm || bits != 16 { return Err("only 16-bit PCM WAV is supported".into()); }
    if rate < MIN_RATE || rate > 192_000 { return Err(format!("unsupported WAV sample rate {rate}")); }
    if channels == 0 || channels > 8 { return Err("unsupported WAV channel count".into()); }
    let frames = data.len() / (2 * channels as usize);
    let samples: Vec<f32> = data.chunks_exact(2 * channels as usize)
        .map(|frame| {
            let mut sum = 0f32;
            for c in frame.chunks_exact(2) {
                sum += i16::from_le_bytes([c[0], c[1]]) as f32 / i16::MAX as f32;
            }
            sum / channels as f32
        })
        .take(frames)
        .collect();
    Ok(Wav { rate, samples })
}

struct Inner {
    id: Option<String>,
    loading: bool,
    error: Option<String>,
    samples: Option<Arc<Vec<f32>>>,
    rate: u32,
    duration: u64,
    playing: bool,
    /// Position (in samples) when paused, after a seek, or after the end of the recording.
    base: u64,
    ended: bool,
    generation: u64,
    #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
    output: Option<Arc<rune_media::AudioOutput>>,
    #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
    cancel: Option<Arc<AtomicBool>>,
}

impl Inner {
    fn reset(&mut self) {
        self.id = None;
        self.loading = false;
        self.error = None;
        self.samples = None;
        self.rate = 16_000;
        self.duration = 0;
        self.playing = false;
        self.base = 0;
        self.ended = false;
    }
}

/// A recording's WAV, fetched once and played with live position tracking.
pub struct RecorderPlayer {
    inner: Arc<Mutex<Inner>>,
}

impl Default for RecorderPlayer {
    fn default() -> Self { Self::new() }
}

impl RecorderPlayer {
    pub fn new() -> Self {
        Self { inner: Arc::new(Mutex::new(Inner {
            id: None, loading: false, error: None, samples: None, rate: 16_000, duration: 0,
            playing: false, base: 0, ended: false, generation: 0,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
            output: None,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
            cancel: None,
        })) }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> { self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) }

    /// Fetch and decode `GET /api/recordings/{id}/audio.wav`. Any previous recording stops first.
    pub fn load<S: 'static>(&self, h: &AppHandle<S>, recording_id: &str) {
        let generation;
        {
            let mut inner = self.lock();
            self.stop_locked(&mut inner);
            inner.reset();
            inner.generation = inner.generation.wrapping_add(1);
            generation = inner.generation;
            if recording_id.trim().is_empty() {
                inner.error = Some("No recording to play".into());
                return;
            }
            inner.id = Some(recording_id.to_owned());
            inner.loading = true;
            inner.error = None;
        }
        #[cfg(target_os = "ios")]
        {
            let _ = (h, generation);
            let mut inner = self.lock();
            inner.loading = false;
            inner.error = Some("Audio playback is not available on iOS yet".into());
        }
        #[cfg(not(target_os = "ios"))]
        {
            let inner = self.inner.clone();
            let path = format!("/api/recordings/{recording_id}/audio.wav");
            crate::net::send_binary(h, path, "audio/wav", move |_s, result, tx| {
                match result {
                    Ok(bytes) => accept_loaded(&inner, generation, bytes),
                    Err(e) => {
                        let mut i = lock_inner(&inner);
                        if i.generation == generation {
                            i.loading = false;
                            i.error = Some(format!("Loading the recording: {e}"));
                        }
                    }
                }
                tx.instant();
            });
        }
    }

    pub fn is_loaded(&self) -> bool {
        let inner = self.lock();
        !inner.loading && inner.samples.is_some()
    }

    pub fn loading(&self) -> bool { self.lock().loading }

    pub fn error(&self) -> Option<String> { self.lock().error.clone() }

    pub fn recording_id(&self) -> Option<String> { self.lock().id.clone() }

    pub fn sample_rate(&self) -> u32 { self.lock().rate }

    pub fn duration_samples(&self) -> u64 { self.lock().duration }

    pub fn duration_seconds(&self) -> f64 {
        let inner = self.lock();
        seconds(inner.duration, inner.rate)
    }

    pub fn is_playing(&self) -> bool { let inner = self.lock(); inner.playing && !inner.ended }

    pub fn ended(&self) -> bool { self.lock().ended }

    /// True while the playhead is advancing: the UI should schedule a 16 ms redraw.
    pub fn needs_animation(&self) -> bool {
        let inner = self.lock();
        inner.playing && !inner.ended && inner.duration > 0
    }

    /// Call from the recorder view's per-frame poll. Reads the playhead (which also notices the end) and
    /// schedules the next frame while playing, so the progress bar moves smoothly.
    pub fn poll(&self, tx: &mut Tx) {
        let _ = self.position_samples();
        if self.needs_animation() { tx.wake_after(std::time::Duration::from_millis(16)); }
    }

    /// The playhead, in samples. While playing, this is live (output clock or audio context clock).
    pub fn position_samples(&self) -> u64 {
        let mut inner = self.lock();
        if inner.duration == 0 { return inner.base.min(inner.duration); }
        if inner.playing {
            let pos = self.live_position(&inner).min(inner.duration);
            if pos >= inner.duration { self.finish_locked(&mut inner); return inner.duration; }
            return pos;
        }
        inner.base.min(inner.duration)
    }

    pub fn position_seconds(&self) -> f64 {
        let mut inner = self.lock();
        let pos = if inner.playing {
            self.live_position(&inner).min(inner.duration)
        } else {
            inner.base.min(inner.duration)
        };
        if inner.playing && pos >= inner.duration { self.finish_locked(&mut inner); }
        seconds(pos, inner.rate)
    }

    pub fn play(&self) {
        let mut inner = self.lock();
        if inner.loading || inner.playing || inner.duration == 0 || inner.samples.is_none() { return; }
        if inner.base >= inner.duration { inner.base = 0; inner.ended = false; }
        inner.ended = false;
        inner.error = None;
        let base = inner.base;
        if let Err(e) = self.start_locked(&mut inner, base) {
            inner.error = Some(e);
        }
    }

    pub fn pause(&self) {
        let mut inner = self.lock();
        if !inner.playing { return; }
        let pos = self.live_position(&inner).min(inner.duration);
        self.stop_locked(&mut inner);
        inner.base = pos;
        inner.ended = pos >= inner.duration;
    }

    pub fn toggle(&self) {
        if self.is_playing() { self.pause(); }
        else {
            // A toggle after the end starts over.
            if self.ended() { self.seek(0); }
            self.play();
        }
    }

    /// Move the playhead. Keeps playing when it was playing, stays paused when it was paused.
    pub fn seek(&self, sample: u64) {
        let mut inner = self.lock();
        if inner.duration == 0 { return; }
        let pos = sample.min(inner.duration);
        let was_playing = inner.playing;
        self.stop_locked(&mut inner);
        inner.base = pos;
        inner.ended = pos >= inner.duration;
        if was_playing && !inner.ended {
            if let Err(e) = self.start_locked(&mut inner, pos) { inner.error = Some(e); }
        }
    }

    /// Stop playback and rewind to the start, keeping the decoded audio loaded.
    pub fn stop(&self) {
        let mut inner = self.lock();
        self.stop_locked(&mut inner);
        inner.base = 0;
        inner.ended = false;
    }

    fn live_position(&self, inner: &Inner) -> u64 {
        #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
        {
            if let Some(out) = &inner.output {
                return inner.base.saturating_add(out.heard_frames());
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            if let Some(pos) = web_position(inner.rate) { return pos; }
        }
        inner.base
    }

    #[allow(unused_variables)]
    fn start_locked(&self, inner: &mut Inner, from: u64) -> Result<(), String> {
        let samples = inner.samples.clone().ok_or("No recording is loaded")?;
        let rate = inner.rate;
        #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
        {
            let spec = rune_media::AudioOutputSpec::new(rune_media::SampleFormat::F32, rate.max(MIN_RATE), 1)
                .buffer_duration(std::time::Duration::from_millis(500))
                .stream_name("Nexus recording");
            #[cfg(test)]
            let opened = if TEST_SILENT.load(Ordering::SeqCst) {
                rune_media::AudioOutput::open_silent(spec)
            } else {
                rune_media::AudioOutput::open(spec)
            };
            #[cfg(not(test))]
            let opened = rune_media::AudioOutput::open(spec);
            let out = Arc::new(opened.map_err(|e| format!("No audio output: {e}"))?);
            let cancel = Arc::new(AtomicBool::new(false));
            inner.base = from;
            inner.output = Some(out.clone());
            inner.cancel = Some(cancel.clone());
            inner.playing = true;
            inner.ended = false;
            let at = from as usize;
            std::thread::spawn(move || {
                let mut at = at;
                let mut started = false;
                while at < samples.len() {
                    if cancel.load(Ordering::SeqCst) { return; }
                    let free = out.free_frames();
                    if free == 0 { std::thread::sleep(std::time::Duration::from_millis(10)); continue; }
                    let end = (at + free).min(samples.len());
                    match out.push_f32(&samples[at..end]) {
                        Ok(n) if n > 0 => {
                            at += n;
                            if !started { out.play(); started = true; }
                        }
                        _ => std::thread::sleep(std::time::Duration::from_millis(10)),
                    }
                }
                out.finish();
            });
            return Ok(());
        }
        #[cfg(target_arch = "wasm32")]
        {
            inner.base = from;
            inner.playing = true;
            inner.ended = false;
            return web_start(rate, from);
        }
        #[cfg(target_os = "ios")]
        {
            let _ = (samples, rate, from);
            Err("Audio playback is not available on iOS yet".into())
        }
    }

    #[allow(unused_variables)]
    fn stop_locked(&self, inner: &mut Inner) {
        #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
        {
            if let Some(cancel) = inner.cancel.take() { cancel.store(true, Ordering::SeqCst); }
            if let Some(out) = inner.output.take() {
                out.pause();
                out.flush();
            }
        }
        #[cfg(target_arch = "wasm32")]
        web_stop();
        inner.playing = false;
    }

    fn finish_locked(&self, inner: &mut Inner) {
        self.stop_locked(inner);
        inner.base = inner.duration;
        inner.ended = true;
        inner.error = None;
    }
}

fn lock_inner(inner: &Arc<Mutex<Inner>>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn seconds(samples: u64, rate: u32) -> f64 {
    samples as f64 / rate.max(1) as f64
}

fn accept_loaded(inner: &Arc<Mutex<Inner>>, generation: u64, bytes: Vec<u8>) {
    let wav = match parse_wav(&bytes) {
        Ok(wav) => wav,
        Err(e) => {
            let mut i = lock_inner(inner);
            if i.generation == generation { i.loading = false; i.error = Some(format!("Reading the recording: {e}")); }
            return;
        }
    };
    #[cfg(target_arch = "wasm32")]
    {
        web_decode(inner, generation, bytes, wav);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = bytes;
        let mut i = lock_inner(inner);
        if i.generation != generation { return; }
        i.rate = wav.rate;
        i.duration = wav.duration_samples();
        i.samples = Some(Arc::new(wav.samples));
        i.loading = false;
        i.base = 0;
        i.ended = false;
        i.error = None;
    }
}

// --------------------------------------------------------------------------------------------- web

#[cfg(target_arch = "wasm32")]
struct WebState {
    ctx: web_sys::AudioContext,
    buffer: web_sys::AudioBuffer,
    source: Option<web_sys::AudioBufferSourceNode>,
    started_at: f64,
    offset: u64,
    rate: u32,
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static WEB: std::cell::RefCell<Option<WebState>> = const { std::cell::RefCell::new(None) };
}

#[cfg(target_arch = "wasm32")]
#[allow(deprecated)]
fn web_decode(inner: &Arc<Mutex<Inner>>, generation: u64, bytes: Vec<u8>, wav: Wav) {
    use wasm_bindgen::JsCast;
    let Ok(ctx) = web_sys::AudioContext::new() else {
        let mut i = lock_inner(inner);
        if i.generation == generation { i.loading = false; i.error = Some("Web Audio is not available".into()); }
        return;
    };
    let array = js_sys::Uint8Array::from(bytes.as_slice());
    let Ok(promise) = ctx.decode_audio_data(&array.buffer()) else {
        let mut i = lock_inner(inner);
        if i.generation == generation { i.loading = false; i.error = Some("Web Audio could not decode the recording".into()); }
        return;
    };
    let inner = inner.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let decoded = wasm_bindgen_futures::JsFuture::from(promise).await;
        let Ok(buffer) = decoded.and_then(|v| v.dyn_into::<web_sys::AudioBuffer>().map_err(|_| wasm_bindgen::JsValue::NULL)) else {
            let mut i = lock_inner(&inner);
            if i.generation == generation { i.loading = false; i.error = Some("Web Audio could not decode the recording".into()); }
            return;
        };
        let mut i = lock_inner(&inner);
        if i.generation != generation { return; }
        i.rate = wav.rate;
        i.duration = wav.duration_samples();
        i.samples = Some(Arc::new(wav.samples));
        i.loading = false;
        i.base = 0;
        i.ended = false;
        i.error = None;
        let old = WEB.with(|slot| slot.borrow_mut().replace(WebState {
            ctx, buffer, source: None, started_at: 0.0, offset: 0, rate: i.rate,
        }));
        if let Some(old) = old {
            if let Some(source) = old.source { let _ = source.stop(); }
            let _ = old.ctx.close();
        }
    });
}

#[cfg(target_arch = "wasm32")]
#[allow(deprecated)]
fn web_start(rate: u32, from: u64) -> Result<(), String> {
    WEB.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(state) = slot.as_mut() else { return Err("No recording is loaded".to_owned()) };
        if let Some(old) = state.source.take() { let _ = old.stop(); }
        let _ = state.ctx.resume();
        let source = state.ctx.create_buffer_source().map_err(|e| format!("Web Audio: {e:?}"))?;
        source.set_buffer(Some(&state.buffer));
        let dest = state.ctx.destination();
        source.connect_with_audio_node(&dest).map_err(|e| format!("Web Audio: {e:?}"))?;
        let offset = from as f64 / rate.max(1) as f64;
        source.start_with_when_and_grain_offset(0.0, offset).map_err(|e| format!("Web Audio: {e:?}"))?;
        state.source = Some(source);
        state.started_at = state.ctx.current_time();
        state.offset = from;
        state.rate = rate;
        Ok(())
    })
}

#[cfg(target_arch = "wasm32")]
fn web_position(_rate: u32) -> Option<u64> {
    WEB.with(|slot| {
        let slot = slot.borrow();
        let state = slot.as_ref()?;
        if state.source.is_none() { return None; }
        let elapsed = (state.ctx.current_time() - state.started_at).max(0.0);
        Some(state.offset.saturating_add((elapsed * state.rate.max(1) as f64) as u64))
    })
}

#[cfg(target_arch = "wasm32")]
#[allow(deprecated)]
fn web_stop() {
    WEB.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            if let Some(source) = state.source.take() { let _ = source.stop(); }
        }
    });
}

#[cfg(target_arch = "wasm32")]
#[allow(deprecated)]
fn web_close() {
    WEB.with(|slot| {
        if let Some(state) = slot.borrow_mut().take() {
            if let Some(source) = state.source { let _ = source.stop(); }
            let _ = state.ctx.close();
        }
    });
}

impl Drop for RecorderPlayer {
    fn drop(&mut self) {
        let mut inner = self.lock();
        self.stop_locked(&mut inner);
        #[cfg(target_arch = "wasm32")]
        web_close();
    }
}

#[cfg(test)]
fn wav_bytes(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples { out.extend_from_slice(&s.to_le_bytes()); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pcm16_mono() {
        let wav = parse_wav(&wav_bytes(16_000, 1, &[0, 16_384, -16_384, i16::MAX])).unwrap();
        assert_eq!(wav.rate, 16_000);
        assert_eq!(wav.samples.len(), 4);
        assert!((wav.samples[1] - 0.5).abs() < 1e-4);
        assert!((wav.samples[2] + 0.5).abs() < 1e-4);
        assert!((wav.samples[3] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn downmixes_stereo_and_keeps_frames_aligned() {
        let wav = parse_wav(&wav_bytes(16_000, 2, &[16_384, 0, 0, 16_384])).unwrap();
        assert_eq!(wav.samples.len(), 2);
        assert!((wav.samples[0] - 0.25).abs() < 1e-4);
        assert!((wav.samples[1] - 0.25).abs() < 1e-4);
    }

    #[test]
    fn walks_unknown_chunks_and_odd_padding() {
        let mut bytes = wav_bytes(16_000, 1, &[100, -100]);
        // Insert a LIST chunk (5 bytes + pad) between "WAVE" and "fmt ".
        let at = 12;
        let mut list = Vec::new();
        list.extend_from_slice(b"LIST");
        list.extend_from_slice(&5u32.to_le_bytes());
        list.extend_from_slice(b"hello");
        list.push(0); // pad
        bytes.splice(at..at, list);
        let riff_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) + 14;
        bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
        let wav = parse_wav(&bytes).unwrap();
        assert_eq!(wav.samples.len(), 2);
    }

    #[test]
    fn tolerates_a_streamed_data_size_past_the_end() {
        let mut bytes = wav_bytes(16_000, 1, &[1, 2, 3]);
        let size_at = bytes.len() - 3 * 2 - 4;
        bytes[size_at..size_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let wav = parse_wav(&bytes).unwrap();
        assert_eq!(wav.samples.len(), 3);
    }

    #[test]
    fn rejects_non_wav_and_bad_formats() {
        assert!(parse_wav(b"nope").is_err());
        let mut bytes = wav_bytes(16_000, 1, &[0]);
        bytes[0..4].copy_from_slice(b"RIFX");
        assert!(parse_wav(&bytes).is_err());
        let mut bytes = wav_bytes(16_000, 1, &[0]);
        bytes[20..22].copy_from_slice(&3u16.to_le_bytes()); // IEEE float tag
        assert!(parse_wav(&bytes).is_err());
        let mut bytes = wav_bytes(16_000, 1, &[0]);
        bytes[34..36].copy_from_slice(&8u16.to_le_bytes()); // 8-bit
        assert!(parse_wav(&bytes).is_err());
    }

    #[test]
    fn second_data_chunk_is_ignored() {
        let mut bytes = wav_bytes(16_000, 1, &[1, 2]);
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        let wav = parse_wav(&bytes).unwrap();
        assert_eq!(wav.samples.len(), 2);
    }

    /// A manual native smoke test: a silent output paces the playhead. Run with
    /// `cargo test --locked --lib native_playback -- --ignored --nocapture`.
    #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
    #[test]
    #[ignore = "opens an audio output (silent here); run manually"]
    fn native_playback_advances_seeks_and_ends() {
        TEST_SILENT.store(true, Ordering::SeqCst);
        let player = RecorderPlayer::new();
        let samples: Vec<i16> = (0..16_000).map(|i| ((i as f64 * 0.05).sin() * 8000.0) as i16).collect();
        accept_loaded(&player.inner, 0, wav_bytes(16_000, 1, &samples));
        assert!(player.is_loaded(), "the WAV decodes into the player");
        assert_eq!(player.duration_samples(), 16_000);
        assert_eq!(player.position_samples(), 0);

        player.play();
        assert!(player.is_playing() && player.needs_animation());
        std::thread::sleep(std::time::Duration::from_millis(250));
        let at = player.position_samples();
        assert!(at > 1_000 && at < 8_000, "the playhead advances: {at}");

        player.pause();
        let paused = player.position_samples();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(player.position_samples(), paused, "a pause holds the playhead");

        player.seek(12_000);
        assert_eq!(player.position_samples(), 12_000);
        player.play();
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(player.position_samples() > 12_000, "play after a seek resumes from the offset");
        player.seek(0);
        assert!(!player.ended());

        player.play();
        // Seek to just before the end: the next position read ends the recording.
        player.seek(15_900);
        player.play();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(player.position_samples(), 16_000);
        assert!(player.ended() && !player.is_playing());
        assert!(!player.needs_animation());
    }
}
