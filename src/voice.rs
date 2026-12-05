//! Dictation (`voice.dictate`): the microphone's samples become a 16 kHz mono PCM16 WAV, Core
//! transcribes it (`POST /api/voice/transcribe`), and the text lands in the composer.
//!
//! Native only: the browser build would need `getUserMedia`, which Rune does not expose here yet.

use serde_json::Value;

/// Voice model state (`GET /api/voice`) and the microphone while recording.
#[derive(Default)]
pub struct Voice {
    pub models: Option<Value>,
    pub recording: Option<Recorder>,
    /// Transcribing the last recording.
    pub busy: bool,
    pub push_to_talk: Option<String>,
    pub holding: bool,
    pub notification_sounds: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue { Finished, Input, ManagerStart, LiveConnected }

fn frequencies(cue: Cue) -> &'static [f32] {
    match cue {
        Cue::Finished => &[660.0], Cue::Input => &[880.0, 1174.7],
        Cue::ManagerStart => &[523.3, 784.0], Cue::LiveConnected => &[659.3, 784.0, 1046.5],
    }
}

pub fn event_cue(ty: &str, has_session: bool, was_busy: bool, now_busy: bool, phone: bool) -> Option<Cue> {
    if has_session && matches!(ty, "permission.asked" | "question.asked") || ty == "automation.notified" && !phone {
        Some(Cue::Input)
    } else if was_busy && !now_busy { Some(Cue::Finished) } else { None }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub fn play_cue(cue: Cue) {
    std::thread::spawn(move || {
        let spec = rune_media::AudioOutputSpec::new(rune_media::SampleFormat::F32, 48_000, 1)
            .buffer_duration(std::time::Duration::from_millis(500));
        let Ok(output) = rune_media::AudioOutput::open(spec) else { return };
        let mut samples = Vec::new();
        for &hz in frequencies(cue) {
            for i in 0..4800 {
                let time = i as f32 / 48_000.0;
                let gain = if time < 0.02 { 0.0001 * 1000.0_f32.powf(time / 0.02) }
                    else if time < 0.09 { 0.1 * 0.001_f32.powf((time - 0.02) / 0.07) } else { 0.0 };
                samples.push((time * hz * std::f32::consts::TAU).sin() * gain);
            }
        }
        if output.push_f32(&samples).is_ok() { output.play(); std::thread::sleep(std::time::Duration::from_millis((frequencies(cue).len() as u64 + 2) * 100)); }
    });
}

#[cfg(target_arch = "wasm32")]
pub fn play_cue(cue: Cue) {
    use wasm_bindgen::JsCast;
    let Ok(context) = web_sys::AudioContext::new() else { return };
    let _ = context.resume();
    let now = context.current_time();
    for (i, &frequency) in frequencies(cue).iter().enumerate() {
        let (Ok(osc), Ok(gain)) = (context.create_oscillator(), context.create_gain()) else { continue };
        let start = now + i as f64 * 0.1;
        osc.frequency().set_value(frequency);
        let p = gain.gain();
        let _ = p.set_value_at_time(0.0001, start);
        let _ = p.exponential_ramp_to_value_at_time(0.1, start + 0.02);
        let _ = p.exponential_ramp_to_value_at_time(0.0001, start + 0.09);
        let _ = osc.connect_with_audio_node(&gain);
        let _ = gain.connect_with_audio_node(&context.destination());
        let _ = osc.start_with_when(start);
        let _ = osc.stop_with_when(start + 0.1);
        if i + 1 == frequencies(cue).len() {
            let ctx = context.clone();
            let close = wasm_bindgen::closure::Closure::once_into_js(move || { let _ = ctx.close(); });
            osc.set_onended(Some(close.unchecked_ref()));
        }
    }
}

#[cfg(target_os = "ios")]
pub fn play_cue(_: Cue) {}

pub fn chord(ev: &rune::KeyEvent) -> Option<String> {
    let key = match &ev.key {
        rune::Key::Text(s) if s == " " => "space".to_owned(),
        rune::Key::Text(s) if s.chars().count() == 1 => s.to_lowercase(),
        rune::Key::Command(c) => c.to_lowercase().to_string(),
        rune::Key::Function(n) => format!("f{n}"),
        _ => return None,
    };
    let m = ev.mods;
    let mut parts = Vec::new();
    if m.ctrl { parts.push("ctrl"); }
    if m.alt { parts.push("alt"); }
    if m.shift { parts.push("shift"); }
    if m.cmd { parts.push("cmd"); }
    parts.push(&key);
    Some(parts.join("+"))
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub struct Recorder {
    stream: rune_media::AudioInputStream,
    samples: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
    pub started: f64,
}

#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
pub struct Recorder { pub started: f64 }

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub fn start() -> Result<Recorder, String> {
    use std::sync::{Arc, Mutex};
    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
    let sink = samples.clone();
    let config = rune_media::AudioInputConfig::new(48_000, 1)
        .buffer_duration(std::time::Duration::from_millis(500))
        .on_samples(move |chunk: &[f32]| { if let Ok(mut v) = sink.lock() { v.extend_from_slice(chunk); } });
    let stream = rune_media::AudioInputStream::open(config).map_err(|e| e.to_string())?;
    Ok(Recorder { stream, samples, started: crate::fmt::now() })
}

#[cfg(target_arch = "wasm32")]
pub fn start() -> Result<Recorder, String> { Err("Dictation is not available in the browser build yet".into()) }

#[cfg(target_os = "ios")]
pub fn start() -> Result<Recorder, String> { Err("Dictation is not available on iOS yet".into()) }

impl Recorder {
    /// The recorded samples and the device's rate.
    pub fn take(&self) -> (Vec<f32>, u32) {
        #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
        { (self.samples.lock().map(|v| v.clone()).unwrap_or_default(), self.stream.sample_rate()) }
        #[cfg(any(target_arch = "wasm32", target_os = "ios"))]
        { (Vec::new(), 48_000) }
    }
}

/// The recorder's samples as the WAV Core transcribes.
pub fn wav(rec: &Recorder) -> Vec<u8> {
    let (samples, rate) = rec.take();
    wav_bytes(&samples, rate)
}

/// 16 kHz mono PCM16 WAV from interleaved mono `f32` samples at `rate` (decimated to 16 kHz).
pub fn wav_bytes(samples: &[f32], rate: u32) -> Vec<u8> {
    let step = ((rate.max(16_000) as f64) / 16_000.0).round().max(1.0) as usize;
    let pcm: Vec<i16> = samples.iter().step_by(step).map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).collect();
    let data_len = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + pcm.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&16_000u32.to_le_bytes());
    out.extend_from_slice(&32_000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm { out.extend_from_slice(&s.to_le_bytes()); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_has_the_expected_header() {
        // 48 kHz in, four samples of silence out.
        let bytes = wav_bytes(&[0.0f32; 192], 48_000);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 1);
        assert_eq!(bytes.len(), 44 + 64 * 2);
        let one = wav_bytes(&[0.5, -0.5], 16_000);
        assert_eq!(one[44..46], ((0.5f32 * i16::MAX as f32) as i16).to_le_bytes());
        assert_eq!(one[46..48], ((-0.5f32 * i16::MAX as f32) as i16).to_le_bytes());
    }

    #[test]
    fn shortcut_capture_names_the_key_and_modifiers() {
        let mut ev = rune::KeyEvent::from(rune::Key::Text(" ".into()));
        ev.mods.ctrl = true;
        assert_eq!(chord(&ev).as_deref(), Some("ctrl+space"));
        ev.key = rune::Key::Command('K');
        ev.mods.shift = true;
        assert_eq!(chord(&ev).as_deref(), Some("ctrl+shift+k"));
        ev.key = rune::Key::Escape;
        assert_eq!(chord(&ev), None);
    }

    #[test]
    fn notification_events_follow_the_reference_cues() {
        assert_eq!(event_cue("permission.asked", true, false, false, false), Some(Cue::Input));
        assert_eq!(event_cue("question.asked", true, false, false, false), Some(Cue::Input));
        assert_eq!(event_cue("automation.notified", false, false, false, false), Some(Cue::Input));
        assert_eq!(event_cue("automation.notified", false, false, false, true), None);
        assert_eq!(event_cue("session.status", true, true, false, false), Some(Cue::Finished));
        assert_eq!(event_cue("session.status", true, true, true, false), None);
        assert_eq!(frequencies(Cue::Input), &[880.0, 1174.7]);
    }
}
