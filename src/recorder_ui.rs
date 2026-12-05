//! The recorder modal (NSH's `ui/recorder.tsx`): idle, capture, saved/interrupted and transcript states.

use rune::{El, ScrollSpec, col, el, row, text};
use rune_kit::{Dialog, Kit};

use crate::app::State;
use crate::recorder::{self, Phase};
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

fn action(label: impl Into<String>, key: impl Into<String>, t: &Tokens) -> El {
    let label = label.into();
    el().key(key).h(32.0).px(12.0).center().radius(3.0).border(1.0, t.border).hover_fill(t.hover)
        .role("button").label(label.clone()).child(text(label).font(BASE).color(t.text))
}

pub fn header_label(s: &State) -> String { s.recorder.header(s.now) }

pub fn stage(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.recorder.open { return; }
    let r = &s.recorder;
    let elapsed = recorder::clock(r.elapsed(s.now));
    let (capture, color) = match r.phase {
        Phase::Idle => ("Not recording".to_owned(), t.muted),
        Phase::Starting => ("Starting…".to_owned(), t.info),
        Phase::Recording => (format!("Recording · {elapsed}"), t.error),
        Phase::Stopping => (format!("Stopping · {elapsed}"), t.warning),
        Phase::Stopped => (format!("Stopped · {elapsed}"), t.success),
        Phase::Interrupted => (format!("Interrupted at {elapsed}"), t.warning),
        Phase::Failed => ("Failed".to_owned(), t.error),
    };
    let mut body = col().w_full().gap(10.0)
        .child(text("Microphone: default input").font(META).color(t.muted).key("recorder-source"))
        .child(el().key("recorder-title").size(0.0, 0.0))
        .child(text(capture).font(BASE_MED).color(color).key("recorder-capture"));
    if let Some(e) = &r.error { body = body.child(text(e.clone()).font(BASE).color(t.error).wrap().key("recorder-error")); }
    if r.phase == Phase::Recording {
        body = body.child(row().w_full().h(6.0).radius(3.0).fill(t.border)
            .child(el().key("recorder-level").h(6.0).radius(3.0).fill(t.accent).w_frac(r.level.clamp(0.02, 1.0))));
    }
    if r.phase != Phase::Idle {
        body = body.child(text(match r.transcription.as_str() {
            "preparing" => "Preparing transcription…", "live" => "Live", "complete" => "Complete",
            "unavailable" => "Recording audio · Transcription unavailable", _ => "Transcription",
        }).font(META).color(t.muted).key("recorder-transcription"));
    }
    if !r.transcript.is_empty() {
        let mut lines = col().key("recorder-transcript").w_full().gap(6.0).radius(4.0).fill(t.panel).padding(10.0).max_h(260.0).scroll(ScrollSpec::default());
        for seg in &r.transcript {
            lines = lines.child(text(seg.text.clone()).font(BASE).color(if seg.provisional { t.muted } else { t.text }).wrap()
                .key(format!("recorder-segment-{}", seg.id)));
        }
        body = body.child(lines);
    } else if r.phase == Phase::Idle {
        body = body.child(text("The transcript appears here as you speak.").font(BASE).color(t.muted).wrap().key("recorder-empty"));
    }
    if !r.recent.is_empty() && r.phase == Phase::Idle {
        let mut list = col().key("recorder-recent").w_full().gap(4.0);
        for item in r.recent.iter().take(8) {
            let id = item["id"].as_str().unwrap_or_default();
            list = list.child(text(format!("{} · {}", id.chars().take(8).collect::<String>(), item["capture_state"].as_str().unwrap_or("saved")))
                .font(MONO).color(t.secondary).key(format!("recorder-recent-{id}")));
        }
        body = body.child(list);
    }
    let mut buttons = row().w_full().gap(6.0).center_y();
    match r.phase {
        Phase::Idle | Phase::Stopped | Phase::Interrupted | Phase::Failed => {
            if r.phase == Phase::Interrupted {
                buttons = buttons.child(action("Recover unsaved audio", "recorder-recover", t).on_press(|s: &mut State| recorder::recover(s)));
            } else {
                buttons = buttons.child(action("Start recording", "recorder-start", t).on_press(|s: &mut State| recorder::start(s)));
            }
            if !r.transcript.is_empty() { buttons = buttons.child(action("Copy transcript", "recorder-copy", t).on_press(|s: &mut State| recorder::copy_transcript(s))); }
        }
        Phase::Recording | Phase::Starting | Phase::Stopping => {
            buttons = buttons.child(action("Minimize", "recorder-minimize", t).on_press(|s: &mut State| recorder::minimize(s)));
            buttons = buttons.child(action("Stop", "recorder-stop", t).fill(t.error).on_press(|s: &mut State| recorder::stop(s)));
        }
    }
    buttons = buttons.child(el().grow(1.0)).child(action("Close", "recorder-close", t).on_press(|s: &mut State| recorder::close(s)));
    Dialog::new("recorder-modal", "Recorder").open(true).width(560.0).fit()
        .on_close(|s: &mut State| recorder::close(s))
        .child(body.padding(16.0))
        .footer(buttons.padding(12.0))
        .build(k, layer);
}
