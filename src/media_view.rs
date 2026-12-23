//! Media file tabs: images (zoom/pan over a `Canvas`), video with transport controls, the simple
//! audio player, and the shared info card for files the editor or a failed player cannot show.
//! Extension routing lives here; Rune-only (the TUI keeps images and its info card).

use std::collections::HashMap;

use rune::{El, KeyEvent, Player, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Canvas, Kit, Slider, ZoomPan};
use serde_json::Value;

use crate::app::State;
use crate::layout::{FileDoc, FileInfo, FileRef, ImageDoc, Tab, VideoDoc};
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

pub const IMAGE_PADDING: f32 = 16.0;
pub const IMAGE_MIN_SCALE: f32 = 0.01;
pub const IMAGE_MAX_SCALE: f32 = 16.0;
/// Keyboard zoom step (√2, the Canvas default).
const IMAGE_ZOOM_STEP: f32 = std::f32::consts::SQRT_2;

/// The kind of viewer a file path opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind { Image, Video, Audio, Pdf, Text }

fn ext(path: &str) -> String { path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase() }

/// Containers Rune's video backends open.
pub fn is_video(path: &str) -> bool {
    matches!(ext(path).as_str(), "mp4" | "m4v" | "mov" | "webm")
}

/// Audio-only containers `rune::Player::audio` opens (Ogg depends on the framework's `ogg-audio` feature).
pub fn is_audio(path: &str) -> bool {
    matches!(ext(path).as_str(), "mp3" | "wav" | "m4a" | "ogg" | "flac")
}

/// Either kind of file played by `rune::Player` in a media tab. Existing loaders route through
/// `editor::is_video`, which is this union so audio tabs use the same loading path.
pub fn is_player(path: &str) -> bool { is_video(path) || is_audio(path) }

/// Rune's `ImageCache` decodes these (SVG included).
pub fn is_image(path: &str) -> bool {
    matches!(ext(path).as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg")
}

pub fn is_pdf(path: &str) -> bool { ext(path) == "pdf" }

/// The type-routing decision for a file path, by extension.
pub fn media_kind(path: &str) -> MediaKind {
    if is_image(path) { MediaKind::Image }
    else if is_video(path) { MediaKind::Video }
    else if is_audio(path) { MediaKind::Audio }
    else if is_pdf(path) { MediaKind::Pdf }
    else { MediaKind::Text }
}

/// Whether animated images (GIF, WebP, APNG) should stay on their first frame: the OS setting or
/// Settings › Appearance › Animations (`ui.reduced_motion`).
pub fn animated_images_paused(system_reduced: bool, config: Option<&Value>) -> bool {
    system_reduced || crate::activity::config_reduced_motion(config)
}

/// Keep animated images playing normally, or held on their first frame under reduced motion.
pub fn poll(s: &State, tx: &mut Tx) {
    tx.set_animated_images_paused(animated_images_paused(s.system_reduced_motion.get(), s.config.as_ref()));
}

/// Per-tab media viewer state that does not belong to the Core data (`FileDoc`): image zoom/pan
/// and the measured stage size.
#[derive(Default)]
pub struct MediaState {
    images: HashMap<String, ImageView>,
}

#[derive(Default)]
pub struct ImageView {
    pub zoom: ZoomPan,
    pub pane: Option<[f32; 2]>,
}

impl MediaState {
    pub fn image_mut(&mut self, id: &str) -> &mut ImageView {
        self.images.entry(id.to_owned()).or_default()
    }
    pub fn image(&self, id: &str) -> Option<&ImageView> { self.images.get(id) }
}

impl ImageView {
    /// Fit the whole image in the stage (never enlarged past 100%).
    pub fn show_fit(&mut self, tx: &mut Tx) { self.zoom.fit(tx); }
    /// Draw at 100%: one image pixel per layout point, centred.
    pub fn show_actual(&mut self, tx: &mut Tx) {
        let viewport = self.zoom.geom().viewport;
        self.zoom.zoom_at(1.0, [viewport[0] / 2.0, viewport[1] / 2.0], tx);
    }
}

/// `+`/`-` (bare or with ⌘/Ctrl) and `0` for the image canvas; the global image-tab zoom chords
/// are only the ⌘ forms below.
pub fn image_zoom_direction(ev: &KeyEvent) -> Option<i32> {
    if crate::commands::chord_matches("cmd+=", ev) || crate::commands::chord_matches("cmd+shift+=", ev) {
        Some(1)
    } else if crate::commands::chord_matches("cmd+-", ev) {
        Some(-1)
    } else {
        None
    }
}

/// ⌘+ / ⌘- while an image tab is the focused group's active tab zoom the image, not the whole UI.
pub fn image_zoom_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(Tab::File(file)) = s.layout.focused().active_tab().cloned() else { return false };
    if !is_image(&file.path) { return false; }
    let Some(dir) = image_zoom_direction(ev) else { return false };
    let view = s.media.image_mut(&file.id());
    view.zoom.zoom_by(if dir > 0 { IMAGE_ZOOM_STEP } else { 1.0 / IMAGE_ZOOM_STEP }, tx);
    s.model.bump();
    true
}

/// Flip the player's loop flag; returns the new state.
pub fn toggle_loop(player: &Player) -> bool {
    let on = !player.looping();
    player.set_looping(on);
    on
}

/// The absolute path of a project file on this machine (the default app opens it).
fn absolute(file: &FileRef) -> String { crate::open_path::absolute(file) }

/// The info card for a binary or oversized file, centered in its tab. Wording is shared with the TUI.
pub(crate) fn info_view(file: &FileRef, info: &FileInfo, t: &Tokens) -> El {
    let name = file.path.rsplit('/').next().unwrap_or(&file.path).to_owned();
    let path = absolute(file);
    let line = |label: &'static str, value: String| row().w_full().gap(8.0).center_y()
        .child(text(label).font(META).color(t.muted).w(72.0))
        .child(text(value).font(BASE).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0));
    let mut card = col().key("file-info").w_full().max_w(440.0).padding(20.0).gap(10.0).radius(6.0).fill(t.card).border(1.0, t.border)
        .child(text(name.clone()).font(BASE_MED).color(t.text).truncate());
    let host = crate::open_path::is_host(file);
    if host || file.path != name {
        card = card.child(text(if host { path.clone() } else { file.path.clone() }).font(META).color(t.muted).truncate_middle());
    }
    card = card.child(el().h(1.0).w_full().fill(t.border))
        .child(line("Type", info.mime.clone().unwrap_or_else(|| "Unknown".into())))
        .child(line("Size", info.size.map(crate::editor::format_bytes).unwrap_or_else(|| "Unknown".into())))
        .child(text(crate::editor::reason_label(&info.reason)).font(BASE).color(t.text).py(2.0));
    if let Some(note) = crate::editor::large_file_note(&info.reason) {
        card = card.child(text(note).font(META).color(t.secondary).py(2.0));
    }
    let host = crate::open_path::is_host(file);
    card = card
        .child(row().w_full().justify_center().child(el().h(24.0).px(10.0).center().radius(4.0).fill(t.panel).border(1.0, t.border)
            .hover_fill(t.hover).role("button").label("Open in default app").key("open-default-app")
            .child(text("Open in default app").font(META).color(t.text))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if host {
                    crate::open_path::open_external(s, &path);
                    return;
                }
                match tx.open_path(&path) {
                    Ok(()) => s.notice = Some(format!("Opened {name} in the default app")),
                    Err(e) => s.notice = Some(format!("Could not open the file: {e}")),
                }
            })));
    col().key("file-info-wrap").w_full().h_full().items_center().justify_center().padding(24.0).child(card)
}

fn media_control(key: &'static str, label: String, enabled: bool, t: &Tokens) -> El {
    el().key(key).h(26.0).px(10.0).radius(3.0).center().opacity(if enabled { 1.0 } else { 0.5 })
        .hover_fill(if enabled { t.hover } else { rune::Color::TRANSPARENT }).role("button").label(label.clone())
        .child(text(label).font(META).color(t.text))
}

/// The in-app video player: header facts, a fit-to-tab picture with neutral letterboxing, and transport
/// controls. No autoplay: the first frame is preloaded and paused.
pub(crate) fn video_view(file: &FileRef, doc: &VideoDoc, k: &Kit, t: &Tokens) -> El {
    let caption = crate::editor::video_caption(doc);
    let mut head = row().key("video-head").w_full().min_h(36.0).px(12.0).gap(8.0).center_y().fill(t.sidebar)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text(if crate::open_path::is_host(file) { absolute(file) } else { file.path.clone() }).font(MONO).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0).key("video-name"))
        .child(text(caption).font(META).color(t.muted).key("video-caption"));
    if crate::open_path::is_host(file) {
        let reveal_path = absolute(file);
        head = head.child(media_control("reveal-in-finder", "Reveal in Finder".into(), true, t)
            .on_press(move |s: &mut State| crate::open_path::reveal(s, &reveal_path)));
    }
    let duration = doc.player.duration().unwrap_or(0.0);
    let current = doc.player.time().clamp(0.0, duration.max(0.0));
    let playing = doc.player.is_playing();
    let id = file.id();
    let play_id = id.clone();
    let play = media_control("video-play", if playing { "Pause".into() } else { "Play".into() }, true, t)
        .on_press(move |s: &mut State| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get(&play_id) {
                if d.player.is_playing() { d.player.pause(); } else { d.player.play(); }
                s.model.bump();
            }
        });
    let seek_id = id.clone();
    let seek = Slider::new(format!("video-seek:{id}"), current as f32).range(0.0..=duration.max(0.001) as f32)
        .knobless().fill().keyboard_step(5.0).label("Seek").hide_label()
        .value_text(format!("{} of {}", crate::editor::format_time(current), crate::editor::format_time(duration)))
        .on_change(move |s: &mut State, v: f32, done: bool| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get(&seek_id) {
                if done { d.player.seek(v as f64); } else { d.player.seek_fast(v as f64); }
            }
            s.model.bump();
        })
        .build(k);
    let mute_id = id.clone();
    let mute = media_control("video-mute", if doc.muted { "Unmute".into() } else { "Mute".into() }, true, t)
        .on_press(move |s: &mut State| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get_mut(&mute_id) {
                d.muted = !d.muted;
                d.player.set_muted(d.muted);
                s.model.bump();
            }
        });
    let looping = doc.player.looping();
    let loop_id = id.clone();
    let loop_button = el().key("video-loop").h(26.0).px(10.0).radius(3.0).center()
        .fill(if looping { t.row_selected } else { rune::Color::TRANSPARENT })
        .hover_fill(t.hover).role("button").label(if looping { "Loop on" } else { "Loop off" })
        .child(text("Loop").font(META).color(if looping { t.accent } else { t.text }))
        .on_press(move |s: &mut State| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get_mut(&loop_id) {
                toggle_loop(&d.player);
                s.model.bump();
            }
        });
    let controls = row().key("video-controls").w_full().h(44.0).px(10.0).gap(10.0).center_y()
        .fill(t.sidebar).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(play)
        .child(text(crate::editor::format_time(current)).font(META).color(t.muted).key("video-time"))
        .child(el().grow(1.0).shrink().min_w(0.0).child(seek))
        .child(text(crate::editor::format_time(duration)).font(META).color(t.muted).key("video-duration"))
        .child(loop_button)
        .child(mute);
    col().key("video-view").w_full().grow(1.0).min_h(0.0)
        .child(head)
        .child(row().key("video-stage").grow(1.0).w_full().min_h(0.0).fill(t.canvas).items_center().justify_center().focusable(true).label("Video player")
            .on_press(|_: &mut State, tx: &mut Tx| tx.focus("video-stage", true))
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
                let space = matches!(&ev.key, rune::Key::Text(t) if t == " ") && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift;
                space && crate::editor::toggle_active_video(s)
            })
            .child(el().key("video-surface").w_full().h_full().video(&doc.player, rune::SurfaceFit::Fit)
                .on_press(|_: &mut State, tx: &mut Tx| tx.focus("video-stage", true))))
        .child(controls)
}

/// The audio-only player over the same `Player` and `VideoDoc` as video: play/pause, seek, time
/// and mute, with no video surface and no autoplay.
pub(crate) fn audio_view(file: &FileRef, doc: &VideoDoc, k: &Kit, t: &Tokens) -> El {
    let caption = crate::editor::video_caption(doc);
    let mut head = row().key("audio-head").w_full().min_h(36.0).px(12.0).gap(8.0).center_y().fill(t.sidebar)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text(if crate::open_path::is_host(file) { absolute(file) } else { file.path.clone() }).font(MONO).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0).key("audio-name"))
        .child(text(caption).font(META).color(t.muted).key("audio-caption"));
    if crate::open_path::is_host(file) {
        let reveal_path = absolute(file);
        head = head.child(media_control("reveal-in-finder", "Reveal in Finder".into(), true, t)
            .on_press(move |s: &mut State| crate::open_path::reveal(s, &reveal_path)));
    }
    let duration = doc.player.duration().unwrap_or(0.0);
    let current = doc.player.time().clamp(0.0, duration.max(0.0));
    let playing = doc.player.is_playing();
    let id = file.id();
    let play_id = id.clone();
    let play = media_control("audio-play", if playing { "Pause".into() } else { "Play".into() }, true, t)
        .on_press(move |s: &mut State| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get(&play_id) {
                if d.player.is_playing() { d.player.pause(); } else { d.player.play(); }
                s.model.bump();
            }
        });
    let seek_id = id.clone();
    let seek = Slider::new(format!("audio-seek:{id}"), current as f32).range(0.0..=duration.max(0.001) as f32)
        .knobless().fill().keyboard_step(5.0).label("Seek").hide_label()
        .value_text(format!("{} of {}", crate::editor::format_time(current), crate::editor::format_time(duration)))
        .on_change(move |s: &mut State, v: f32, done: bool| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get(&seek_id) {
                if done { d.player.seek(v as f64); } else { d.player.seek_fast(v as f64); }
            }
            s.model.bump();
        })
        .build(k);
    let mute_id = id.clone();
    let mute = media_control("audio-mute", if doc.muted { "Unmute".into() } else { "Mute".into() }, true, t)
        .on_press(move |s: &mut State| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get_mut(&mute_id) {
                d.muted = !d.muted;
                d.player.set_muted(d.muted);
                s.model.bump();
            }
        });
    let controls = row().key("audio-controls").w_full().gap(10.0).center_y()
        .child(play)
        .child(text(crate::editor::format_time(current)).font(META).color(t.muted).key("audio-time"))
        .child(el().grow(1.0).shrink().min_w(120.0).child(seek))
        .child(text(crate::editor::format_time(duration)).font(META).color(t.muted).key("audio-duration"))
        .child(mute);
    let card = col().key("audio-card").w_full().max_w(520.0).padding(18.0).gap(12.0).radius(6.0)
        .fill(t.card).border(1.0, t.border).child(controls);
    col().key("audio-view").w_full().grow(1.0).min_h(0.0)
        .child(head)
        .child(row().key("audio-stage").grow(1.0).w_full().min_h(0.0).fill(t.canvas).items_center().justify_center().padding(24.0).focusable(true).label("Audio player")
            .on_press(|_: &mut State, tx: &mut Tx| tx.focus("audio-stage", true))
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
                let space = matches!(&ev.key, rune::Key::Text(t) if t == " ") && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift;
                space && crate::editor::toggle_active_video(s)
            })
            .child(card))
}

fn image_lens(id: String) -> impl for<'a> Fn(&'a mut State) -> &'a mut ZoomPan {
    move |s: &mut State| &mut s.media.image_mut(&id).zoom
}

fn mode_button(label: &'static str, key: &'static str, active: bool, t: &Tokens) -> El {
    el().key(key).h(24.0).px(8.0).center().radius(3.0).role("button").label(label)
        .fill(if active { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
        .child(text(label).font(META).color(if active { t.accent } else { t.secondary }))
}

/// The image viewer: header facts and fit/100% controls over a zoomable, pannable canvas.
pub(crate) fn image_view(s: &State, file: &FileRef, doc: &ImageDoc, t: &Tokens) -> El {
    let id = file.id();
    let caption = crate::editor::image_caption(doc);
    let error = doc.error.clone();
    let loaded = doc.image.as_ref().and_then(|image| image.intrinsic_size().map(|size| (image, size)));
    let fallback = ZoomPan::new();
    let image_state = s.media.image(&id);
    let zoom = image_state.map(|v| &v.zoom).unwrap_or(&fallback);
    let pane = image_state.and_then(|v| v.pane);

    let body = if let Some(error) = error {
        col().key("image-error").grow(1.0).w_full().items_center().justify_center().padding(24.0)
            .child(text(error).font(BASE).color(t.error).wrap())
    } else if let Some((image, [w, h])) = loaded {
        let content_size = [w.max(1.0), h.max(1.0)];
        let pixels = image.pixels();
        let content = el().key("file-image").w(content_size[0]).h(content_size[1])
            .pixels_fit(&pixels, SurfaceFit::Fit);
        let lens = image_lens(id.clone());
        let viewport = pane.unwrap_or([800.0, 600.0]);
        let canvas = Canvas::new(lens, content_size, content)
            .key("image-canvas").label("Image viewer")
            .min_scale(IMAGE_MIN_SCALE).max_scale(IMAGE_MAX_SCALE).padding(IMAGE_PADDING)
            .build(zoom, viewport);
        let measure = id.clone();
        col().key("image-stage").grow(1.0).w_full().min_h(0.0)
            .on_layout(move |s: &mut State, rect: [f32; 4]| {
                let (w, h) = (rect[2], rect[3]);
                if w <= 0.0 || h <= 0.0 { return; }
                let entry = s.media.image_mut(&measure);
                let changed = entry.pane.is_none_or(|old| (old[0] - w).abs() > 0.5 || (old[1] - h).abs() > 0.5);
                if changed { entry.pane = Some([w, h]); s.model.bump(); }
            })
            .child(col().key("image-pane").w_full().grow(1.0).min_h(0.0).child(canvas))
    } else {
        col().key("image-loading").grow(1.0).w_full().items_center().justify_center()
            .child(text("Loading image…").font(BASE).color(t.muted))
    };

    let mut head = row().key("image-head").w_full().min_h(36.0).px(12.0).gap(8.0).center_y().fill(t.sidebar)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text(if crate::open_path::is_host(file) { absolute(file) } else { file.path.clone() }).font(MONO).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0))
        .child(text(caption).font(META).color(t.muted).key("image-caption"));
    if crate::open_path::is_host(file) {
        let reveal_path = absolute(file);
        head = head.child(media_control("reveal-in-finder", "Reveal in Finder".into(), true, t)
            .on_press(move |s: &mut State| crate::open_path::reveal(s, &reveal_path)));
    }
    if loaded.is_some() {
        let fitted = zoom.fitted();
        let percent = (zoom.scale() * 100.0).round() as i64;
        let fit_id = id.clone();
        let actual_id = id.clone();
        head = head
            .child(text(format!("{percent}%")).font(META).color(t.muted).key("image-zoom"))
            .child(mode_button("Fit", "image-fit", fitted, t).on_press(move |s: &mut State, tx: &mut Tx| {
                s.media.image_mut(&fit_id).show_fit(tx);
                s.model.bump();
            }))
            .child(mode_button("100%", "image-actual", !fitted && (zoom.scale() - 1.0).abs() < 0.005, t).on_press(move |s: &mut State, tx: &mut Tx| {
                s.media.image_mut(&actual_id).show_actual(tx);
                s.model.bump();
            }));
    }
    col().key("image-view").w_full().h_full().child(head).child(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Key, KeyEvent, Mods, Player};
    use serde_json::json;

    #[test]
    fn extensions_route_to_the_right_viewer() {
        for p in ["a.png", "b.JPG", "c.jpeg", "d.gif", "e.webp", "f.bmp", "g.ico", "h.svg"] {
            assert_eq!(media_kind(p), MediaKind::Image, "{p}");
        }
        for p in ["a.mp4", "b.M4V", "c.mov", "d.webm"] {
            assert_eq!(media_kind(p), MediaKind::Video, "{p}");
        }
        for p in ["a.mp3", "b.WAV", "c.m4a", "d.ogg", "e.FLAC"] {
            assert_eq!(media_kind(p), MediaKind::Audio, "{p}");
            assert!(is_player(p), "{p} uses the Player loading path");
        }
        assert_eq!(media_kind("doc.pdf"), MediaKind::Pdf);
        for p in ["main.rs", "notes.md", "clip.avi", "noext"] {
            assert_eq!(media_kind(p), MediaKind::Text, "{p}");
        }
        assert!(!is_video("a.mp3"), "audio and video stay distinct for routing");
    }

    #[test]
    fn image_zoom_and_pan_are_clamped_to_scale_limits_and_content_bounds() {
        let mut g = ZoomPan::new().geom();
        g.content = [1000.0, 800.0];
        g.viewport = [500.0, 400.0];
        g.padding = IMAGE_PADDING;
        g.min_scale = IMAGE_MIN_SCALE;
        g.max_scale = IMAGE_MAX_SCALE;
        g.grows = false;
        let fit = g.fit_scale();
        assert!((fit - ((400.0 - 2.0 * IMAGE_PADDING) / 800.0)).abs() < 1e-4, "fit {fit}");
        assert_eq!(g.clamp_scale(1000.0), IMAGE_MAX_SCALE);
        assert_eq!(g.clamp_scale(0.00001), IMAGE_MIN_SCALE);
        // At 2x the 2000×1600 image overflows the padded 468×368 room; pan stops at the edge.
        let pan = g.clamp_pan(2.0, [9999.0, -9999.0]);
        assert!((pan[0] - (2000.0 - 468.0) / 2.0).abs() < 1e-3, "pan {pan:?}");
        assert!((pan[1] + (1600.0 - 368.0) / 2.0).abs() < 1e-3, "pan {pan:?}");
        // A fit-sized image is centred, so any pan clamps back to zero.
        assert_eq!(g.clamp_pan(fit, [120.0, -80.0]), [0.0, 0.0]);
        // Zooming about a pointer keeps that point fixed and clamps the resulting scale.
        let (next, _) = g.zoom_about(1.0, [0.0, 0.0], 1000.0, [100.0, 100.0]).unwrap();
        assert_eq!(next, IMAGE_MAX_SCALE);
    }

    #[test]
    fn image_tab_zoom_chords_win_over_ui_zoom_only_for_images() {
        let cmd_eq = KeyEvent { key: Key::Command('='), mods: Mods { cmd: true, ..Mods::default() } };
        let cmd_plus = KeyEvent { key: Key::Text("+".into()), mods: Mods { cmd: true, shift: true, ..Mods::default() } };
        let cmd_minus = KeyEvent { key: Key::Command('-'), mods: Mods { cmd: true, ..Mods::default() } };
        let plain_eq = KeyEvent { key: Key::Text("=".into()), mods: Mods::default() };
        let cmd_zero = KeyEvent { key: Key::Command('0'), mods: Mods { cmd: true, ..Mods::default() } };
        assert_eq!(image_zoom_direction(&cmd_eq), Some(1));
        assert_eq!(image_zoom_direction(&cmd_plus), Some(1));
        assert_eq!(image_zoom_direction(&cmd_minus), Some(-1));
        assert_eq!(image_zoom_direction(&plain_eq), None);
        assert_eq!(image_zoom_direction(&cmd_zero), None, "reset/other UI zoom keeps its usual path");
    }

    #[test]
    fn loop_toggles_and_reports_its_state() {
        let p = Player::url("https://example.com/clip.mp4");
        assert!(!p.looping());
        assert!(toggle_loop(&p));
        assert!(p.looping());
        assert!(!toggle_loop(&p));
        assert!(!p.looping());
    }

    #[test]
    fn reduced_motion_holds_animated_images() {
        assert!(!animated_images_paused(false, None));
        assert!(!animated_images_paused(false, Some(&json!({"values":{"ui":{"reduced_motion":false}}}))));
        assert!(animated_images_paused(false, Some(&json!({"values":{"ui":{"reduced_motion":true}}}))));
        assert!(animated_images_paused(true, Some(&json!({"values":{"ui":{"reduced_motion":false}}}))));
    }
}
