//! The recorder modal (NSH's `ui/recorder.tsx`): idle, capture, saved/interrupted, transcript and
//! recovery states, plus the delete confirmation. Opening never starts capture.

use rune::{El, ScrollSpec, Tx, col, el, row, text};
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

fn action_fill(label: impl Into<String>, key: impl Into<String>, fill: rune::Color, t: &Tokens) -> El {
    let label = label.into();
    el().key(key).h(32.0).px(12.0).center().radius(3.0).fill(fill).hover_fill(t.hover)
        .role("button").label(label.clone()).child(text(label).font(BASE).color(t.text))
}

pub fn header_label(s: &State) -> String { s.recorder.header(s.now) }

pub fn stage(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.recorder.open { return; }
    let r = &s.recorder;
    let (capture, color) = match r.phase {
        Phase::Idle => (r.capture_line(s.now), t.muted),
        Phase::Starting => (r.capture_line(s.now), t.info),
        Phase::Recording => (r.capture_line(s.now), t.error),
        Phase::Stopping => (r.capture_line(s.now), t.warning),
        Phase::Stopped => (r.capture_line(s.now), t.success),
        Phase::Interrupted => (r.capture_line(s.now), t.warning),
        Phase::Failed => (r.capture_line(s.now), t.error),
    };
    let mut body = col().w_full().gap(10.0)
        .child(text("Microphone: default input").font(META).color(t.muted).key("recorder-source"))
        .child(el().key("recorder-title").size(0.0, 0.0))
        .child(text(capture).font(BASE_MED).color(color).wrap().key("recorder-capture"));
    if let Some(e) = &r.error { body = body.child(text(e.clone()).font(BASE).color(t.error).wrap().key("recorder-error")); }
    if r.phase == Phase::Recording {
        body = body.child(row().w_full().h(6.0).radius(3.0).fill(t.border)
            .child(el().key("recorder-level").h(6.0).radius(3.0).fill(t.accent).w_frac(r.level.clamp(0.02, 1.0))));
    }
    if r.phase != Phase::Idle {
        body = body.child(text(r.audio_line()).font(META).color(t.muted).key("recorder-audio"));
        let (status, detail) = r.transcript_status();
        if let Some(status) = status {
            body = body.child(text(status).font(META).color(t.muted).key("recorder-transcription"));
        }
        if let Some(detail) = detail {
            body = body.child(text(detail).font(META).color(t.warning).wrap().key("recorder-transcription-detail"));
        }
    }
    if !r.transcript.is_empty() {
        let mut lines = col().key("recorder-transcript").w_full().gap(6.0).radius(4.0).fill(t.panel).padding(10.0).max_h(260.0).scroll(ScrollSpec::default());
        for seg in &r.transcript {
            lines = lines.child(text(seg.text.clone()).font(BASE).color(if seg.provisional { t.muted } else { t.text }).wrap()
                .key(format!("recorder-segment-{}", seg.id)));
        }
        body = body.child(lines);
    } else if r.phase == Phase::Idle || r.phase == Phase::Stopped {
        body = body.child(text("The transcript appears here as you speak.").font(BASE).color(t.muted).wrap().key("recorder-empty"));
    }
    if !r.recent.is_empty() && matches!(r.phase, Phase::Idle | Phase::Stopped) {
        let mut list = col().key("recorder-recent").w_full().gap(4.0);
        for item in r.recent.iter().take(10) {
            let id = item["id"].as_str().unwrap_or_default().to_owned();
            let short: String = id.chars().take(8).collect();
            let status = item["capture_state"].as_str().or_else(|| item["status"].as_str()).unwrap_or("saved");
            let label = format!("{short} · {status}");
            let key = format!("recorder-recent-{id}");
            let press = id.clone();
            let selected = r.selected_recent.as_deref() == Some(id.as_str());
            list = list.child(el().key(key.clone()).h(26.0).px(8.0).center_y().radius(3.0)
                .fill(if selected { t.hover } else { t.panel }).role("button").label(label.clone())
                .child(text(label).font(MONO).color(t.secondary).key(format!("recorder-recent-label-{id}")))
                .on_press(move |s: &mut State| recorder::select_recent(s, &press)));
        }
        body = body.child(col().w_full().gap(4.0)
            .child(text("Recent recordings").font(META).color(t.muted).key("recorder-recent-title"))
            .child(list));
    }
    let mut buttons = row().w_full().gap(6.0).center_y();
    match r.phase {
        Phase::Idle | Phase::Stopped | Phase::Interrupted | Phase::Failed => {
            if r.phase == Phase::Interrupted && r.recoverable {
                buttons = buttons.child(action_fill("Recover unsaved audio", "recorder-recover", t.warning, t)
                    .on_press(|s: &mut State| recorder::recover(s)));
            } else if r.phase != Phase::Stopped {
                buttons = buttons.child(action("Start recording", "recorder-start", t).on_press(|s: &mut State| recorder::start(s)));
            } else {
                buttons = buttons.child(action("Start recording", "recorder-start", t).on_press(|s: &mut State| recorder::start(s)));
            }
            if !r.transcript.is_empty() {
                buttons = buttons.child(action("Copy transcript", "recorder-copy", t)
                    .on_press_tx(|s: &mut State, tx: &mut Tx| recorder::copy_transcript(s, tx)));
            }
            if r.phase != Phase::Idle && r.recording.is_some() && r.transcription != "complete" && r.transcription != "live" && r.transcription != "preparing" {
                buttons = buttons.child(action("Retry transcription", "recorder-retry", t).on_press(|s: &mut State| recorder::retry_transcript(s)));
            }
            if r.phase != Phase::Idle && r.recording.is_some() {
                buttons = buttons.child(action("Delete…", "recorder-delete", t).on_press(|s: &mut State| recorder::request_delete(s)));
            }
        }
        Phase::Recording | Phase::Starting | Phase::Stopping => {
            buttons = buttons.child(action("Minimize", "recorder-minimize", t).on_press(|s: &mut State| recorder::minimize(s)));
            buttons = buttons.child(action_fill("Stop", "recorder-stop", t.error, t).on_press(|s: &mut State| recorder::stop(s)));
        }
    }
    buttons = buttons.child(el().grow(1.0)).child(action("Close", "recorder-close", t).on_press(|s: &mut State| recorder::close(s)));
    Dialog::new("recorder-modal", "Recorder").open(true).width(560.0).fit()
        .on_close(|s: &mut State| recorder::close(s))
        .child(body.padding(16.0))
        .footer(buttons.padding(12.0))
        .build(k, layer);

    if let Some(id) = &r.confirm_delete {
        let id = id.clone();
        let body = text("Deletes its audio and transcript from Core. Copies you saved are not affected.")
            .font(BASE).color(t.muted).wrap().key("recorder-delete-body");
        let buttons = row().w_full().gap(6.0).center_y()
            .child(el().grow(1.0))
            .child(action("Cancel", "recorder-delete-cancel", t).on_press(|s: &mut State| recorder::cancel_delete(s)));
        // The cancel/confirm presses go through the recorder command path.
        let buttons = buttons.child(action_fill("Delete", "recorder-delete-confirm", t.error, t)
            .on_press(move |s: &mut State| { let _ = &id; recorder::confirm_delete(s); }));
        Dialog::new("recorder-delete-modal", "Delete this recording?").open(true).width(460.0).fit()
            .on_close(|s: &mut State| s.recorder.confirm_delete = None)
            .child(body.padding(16.0))
            .footer(buttons.padding(12.0))
            .build(k, layer);
    }
}
