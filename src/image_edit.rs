//! Image markup editor for composer attachments: freehand pen strokes in four inks,
//! GPU-rendered live over the image, and flattened into the attachment through `nexus-annotate`.

use base64::Engine;
use rune::color::hex;
use rune::shape::{LineCap, Path, Shape};
use rune::{Color, Cursor, Drag, El, Key, KeyEvent, Phase, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit};

use crate::app::State;
use crate::theme::Tokens;
use crate::ui::BASE_MED;

/// The four pen colours from `nexus-interface` `theme.toml` (`[annotation].ink`), kept independent of the UI theme
/// because they are baked into the sent image.
const INKS: [[u8; 3]; 4] = [
    [0xff, 0x3b, 0x30],
    [0xff, 0xcc, 0x00],
    [0x34, 0xc7, 0x59],
    [0x0a, 0x84, 0xff],
];

const INK_HEX: [&str; 4] = ["#ff3b30", "#ffcc00", "#34c759", "#0a84ff"];

/// Maximum combined decoded/base64 image payload per message (8 MiB + data URL overhead, matching the TUI and NSH).
const MAX_MESSAGE_DATA_URL_LEN: usize = 8 * 1024 * 1024 * 4 / 3 + 256;

/// Picture viewport inside the modal (points).
const ROOM_W: f32 = 668.0;
const ROOM_H: f32 = 460.0;

#[derive(Clone, Debug)]
pub struct ImageEdit {
    pub id: String,
    pub name: String,
    pub data_url: String,
    pub preview: Option<rune::Image>,
    pub natural: (u32, u32),
    pub strokes: Vec<nexus_annotate::Stroke>,
    pub redo: Vec<nexus_annotate::Stroke>,
    pub drawing: bool,
    pub ink: usize,
}

impl ImageEdit {
    pub fn open_for(s: &mut State, id: &str) {
        let Some(img) = s.images.iter().find(|i| i.id == id).cloned() else { return };
        let natural = natural_dimensions(&img.data_url)
            .or_else(|| img.preview.as_ref().and_then(|p| p.size()).map(|[w, h]| (w, h)))
            .unwrap_or((400, 300));
        s.image_edit = Some(Self {
            id: img.id,
            name: img.name,
            data_url: img.data_url,
            preview: img.preview,
            natural,
            strokes: Vec::new(),
            redo: Vec::new(),
            drawing: false,
            ink: 0,
        });
    }

    pub fn fitted_rect(&self, room_w: f32, room_h: f32) -> [f32; 4] {
        fit_rect(self.natural, [room_w, room_h])
    }

    pub fn begin_stroke(&mut self, point: [f32; 2]) {
        let color = INKS[self.ink.min(INKS.len() - 1)];
        self.redo.clear();
        self.strokes.push(nexus_annotate::Stroke { color, points: vec![point] });
        self.drawing = true;
    }

    pub fn extend_stroke(&mut self, point: [f32; 2]) {
        if !self.drawing { return; }
        if let Some(stroke) = self.strokes.last_mut() {
            if stroke.points.last() != Some(&point) {
                stroke.points.push(point);
            }
        }
    }

    pub fn end_stroke(&mut self) {
        self.drawing = false;
    }

    pub fn undo(&mut self) {
        self.drawing = false;
        if let Some(stroke) = self.strokes.pop() {
            self.redo.push(stroke);
        }
    }

    pub fn redo(&mut self) {
        self.drawing = false;
        if let Some(stroke) = self.redo.pop() {
            self.strokes.push(stroke);
        }
    }

    pub fn clear(&mut self) {
        self.drawing = false;
        if !self.strokes.is_empty() {
            self.strokes.clear();
            self.redo.clear();
        }
    }
}

pub fn open_for(s: &mut State, id: &str) {
    ImageEdit::open_for(s, id);
}

/// Fitted `[x, y, width, height]` inside `room`, preserving aspect ratio and enlarging small images.
pub fn fit_rect(natural: (u32, u32), room: [f32; 2]) -> [f32; 4] {
    let nw = natural.0.max(1) as f32;
    let nh = natural.1.max(1) as f32;
    let rw = room[0].max(1.0);
    let rh = room[1].max(1.0);
    let scale = (rw / nw).min(rh / nh);
    let fw = (nw * scale).round().clamp(1.0, rw);
    let fh = (nh * scale).round().clamp(1.0, rh);
    let x = ((rw - fw) / 2.0).floor();
    let y = ((rh - fh) / 2.0).floor();
    [x, y, fw, fh]
}

fn normalise_point(x: f32, y: f32, w: f32, h: f32) -> [f32; 2] {
    [(x / w.max(1.0)).clamp(0.0, 1.0), (y / h.max(1.0)).clamp(0.0, 1.0)]
}

fn decode_data_url_bytes(data_url: &str) -> Option<Vec<u8>> {
    let rest = data_url.strip_prefix("data:")?;
    let (head, body) = rest.split_once(',')?;
    if !head.starts_with("image/") || !head.ends_with(";base64") {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(body).ok()
}

/// Natural pixel dimensions of a base64 image data URL without decoding the full pixel buffer when headers suffice.
pub fn natural_dimensions(data_url: &str) -> Option<(u32, u32)> {
    let bytes = decode_data_url_bytes(data_url)?;
    if bytes.len() >= 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 { return Some((w, h)); }
    }
    if bytes.len() >= 10 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        if w > 0 && h > 0 { return Some((w, h)); }
    }
    if bytes.len() >= 4 && bytes[..2] == [0xff, 0xd8] {
        if let Some(dims) = jpeg_dimensions(&bytes) { return Some(dims); }
    }
    if bytes.len() >= 20 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        if let Some(dims) = webp_dimensions(&bytes) { return Some(dims); }
    }
    None
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xff { i += 1; continue; }
        while i < bytes.len() && bytes[i] == 0xff { i += 1; }
        let marker = *bytes.get(i)?;
        i += 1;
        if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) { continue; }
        if marker == 0xd9 || marker == 0xda { return None; }
        let len = usize::from(u16::from_be_bytes([*bytes.get(i)?, *bytes.get(i + 1)?]));
        if len < 2 || i + len > bytes.len() { return None; }
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            if len < 7 { return None; }
            let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
            let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            if w > 0 && h > 0 { return Some((w, h)); }
            return None;
        }
        i += len;
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 12;
    while i + 8 <= bytes.len() {
        let kind = &bytes[i..i + 4];
        let len = u32::from_le_bytes([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]) as usize;
        let data = bytes.get(i + 8..i + 8 + len)?;
        match kind {
            b"VP8 " if data.len() >= 10 && data[3..6] == [0x9d, 0x01, 0x2a] => {
                let w = u32::from(u16::from_le_bytes([data[6], data[7]]) & 0x3fff);
                let h = u32::from(u16::from_le_bytes([data[8], data[9]]) & 0x3fff);
                if w > 0 && h > 0 { return Some((w, h)); }
            }
            b"VP8L" if data.len() >= 5 && data[0] == 0x2f => {
                let v = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
                let w = (v & 0x3fff) + 1;
                let h = ((v >> 14) & 0x3fff) + 1;
                if w > 0 && h > 0 { return Some((w, h)); }
            }
            b"VP8X" if data.len() >= 10 => {
                let w = u32::from_le_bytes([data[4], data[5], data[6], 0]) + 1;
                let h = u32::from_le_bytes([data[7], data[8], data[9], 0]) + 1;
                if w > 0 && h > 0 { return Some((w, h)); }
            }
            _ => {}
        }
        i += 8 + len + (len & 1);
    }
    None
}

/// Flatten strokes onto the image, update the attachment in place (preserving its letter/marker) and refresh its preview.
pub fn save(s: &mut State) {
    let Some(edit) = s.image_edit.clone() else { return };
    if edit.strokes.iter().all(|st| st.points.is_empty()) {
        s.image_edit = None;
        return;
    }
    let flattened = match nexus_annotate::flatten(&edit.data_url, &edit.strokes) {
        Ok(url) => url,
        Err(error) => {
            s.notice = Some(error.to_string());
            return;
        }
    };
    let others: usize = s.images.iter().filter(|img| img.id != edit.id).map(|img| img.data_url.len()).sum();
    if others + flattened.len() > MAX_MESSAGE_DATA_URL_LEN {
        s.notice = Some("At most eight images and 8 MiB per message".into());
        return;
    }
    let preview = decode_data_url_bytes(&flattened)
        .and_then(|bytes| s.image_cache.as_ref().map(|cache| cache.load(bytes)));
    if let Some(img) = s.images.iter_mut().find(|img| img.id == edit.id) {
        img.data_url = flattened;
        if preview.is_some() {
            img.preview = preview;
        }
    }
    s.image_edit = None;
}

pub fn close(s: &mut State) {
    s.image_edit = None;
}

/// Build GPU path `Shape` for all current strokes at canvas size `size` (points).
pub fn strokes_shape(strokes: &[nexus_annotate::Stroke], size: [f32; 2]) -> Shape {
    let (w, h) = (size[0].max(1.0), size[1].max(1.0));
    let pen = (nexus_annotate::PEN_WIDTH * w.max(h)).max(2.0);
    let mut shape = Shape::new();
    for stroke in strokes {
        let color = hex(&format!("#{:02x}{:02x}{:02x}", stroke.color[0], stroke.color[1], stroke.color[2])).unwrap_or(Color::WHITE);
        match stroke.points.as_slice() {
            [] => {}
            [p] => {
                let cx = p[0].clamp(0.0, 1.0) * w;
                let cy = p[1].clamp(0.0, 1.0) * h;
                let r = pen / 2.0;
                shape = shape.rounded_rect([cx - r, cy - r, pen, pen], r, color);
            }
            points => {
                let at = |i: usize| [points[i][0].clamp(0.0, 1.0) * w, points[i][1].clamp(0.0, 1.0) * h];
                let mid = |i: usize| {
                    let (a, b) = (at(i), at(i + 1));
                    [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]
                };
                let last = points.len() - 1;
                let mut path = Path::new().move_to(at(0));
                for i in 1..last {
                    path = path.quad_to(at(i), mid(i));
                }
                path = path.line_to(at(last));
                shape = shape.stroke_path(&path, pen, LineCap::Round, color);
            }
        }
    }
    shape
}

pub fn key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    let Some(edit) = s.image_edit.as_mut() else { return false };
    if ev.key == Key::Escape {
        s.image_edit = None;
        return true;
    }
    if ev.key == Key::Enter && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
        save(s);
        return true;
    }
    if let Key::Text(k) = &ev.key {
        let lower = k.to_ascii_lowercase();
        if (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.alt && lower == "z" {
            if ev.mods.shift { edit.redo(); } else { edit.undo(); }
            return true;
        }
        if !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
            match lower.as_str() {
                "1" | "2" | "3" | "4" => {
                    edit.ink = lower.parse::<usize>().unwrap_or(1) - 1;
                    return true;
                }
                "u" => { edit.undo(); return true; }
                "x" => { edit.clear(); return true; }
                _ => {}
            }
        }
    }
    false
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(edit) = &s.image_edit else { return };
    let fitted = edit.fitted_rect(ROOM_W, ROOM_H);
    let [fx, fy, fw, fh] = fitted;
    let strokes = edit.strokes.clone();

    let mut picture = el()
        .key("image-edit-picture")
        .absolute(fx, fy)
        .size(fw, fh)
        .cursor(Cursor::Crosshair)
        .role("group")
        .label(format!("Canvas for {}", edit.name));
    if let Some(preview) = &edit.preview {
        picture = picture.pixels_fit(preview.pixels(), rune::SurfaceFit::Fit);
    }
    picture = picture
        .child(
            rune::canvas_with(move |size, _| strokes_shape(&strokes, size))
                .key("image-edit-canvas")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)),
        )
        .on_drag(move |s: &mut State, d: &mut Drag, _| {
            let Some(edit) = s.image_edit.as_mut() else { return };
            let pt = normalise_point(d.x, d.y, d.w, d.h);
            match d.phase {
                Phase::Down => edit.begin_stroke(pt),
                Phase::Move => edit.extend_stroke(pt),
                Phase::Up => {
                    if !d.cancelled() {
                        edit.extend_stroke(pt);
                    }
                    edit.end_stroke();
                }
            }
        });

    let stage = el()
        .key("image-edit-stage")
        .w(ROOM_W)
        .h(ROOM_H)
        .radius(6.0)
        .fill(t.panel)
        .border(1.0, t.border)
        .child(picture);

    let mut swatches = row().gap(6.0).center_y();
    for (i, hex_str) in INK_HEX.iter().enumerate() {
        let selected = edit.ink == i;
        let swatch_color = hex(hex_str).unwrap_or(t.accent);
        let mut btn = el()
            .key(format!("image-edit-ink-{}", i + 1))
            .size(30.0, 30.0)
            .radius(15.0)
            .center()
            .role("button")
            .label(format!("Pen colour {}", i + 1))
            .child(el().size(18.0, 18.0).radius(9.0).fill(swatch_color));
        if selected {
            btn = btn.border(2.0, t.text);
        } else {
            btn = btn.hover_fill(t.hover);
        }
        btn = btn.on_press(move |s: &mut State| {
            if let Some(e) = s.image_edit.as_mut() { e.ink = i; }
        });
        swatches = swatches.child(btn);
    }

    let can_undo = !edit.strokes.is_empty();
    let can_redo = !edit.redo.is_empty();
    let action_btn = |key_id: &'static str, label: &'static str, enabled: bool, on_press: fn(&mut State)| {
        let mut b = el()
            .key(key_id)
            .h(30.0)
            .px(10.0)
            .radius(4.0)
            .center()
            .role("button")
            .label(label)
            .child(text(label).font(BASE_MED).color(if enabled { t.text } else { t.muted }));
        if enabled {
            b = b.hover_fill(t.hover).on_press(on_press);
        }
        b
    };

    let mut done_btn = el()
        .key("image-edit-done")
        .h(30.0)
        .px(12.0)
        .radius(4.0)
        .center()
        .fill(t.accent)
        .role("button")
        .label("Done")
        .child(text("Done").font(BASE_MED).color(t.on_accent))
        .on_press(save);
    let _ = &mut done_btn;

    let toolbar = row()
        .key("image-edit-toolbar")
        .w_full()
        .center_y()
        .gap(4.0)
        .child(swatches)
        .child(el().grow(1.0))
        .child(action_btn("image-edit-undo", "Undo", can_undo, |s| { if let Some(e) = s.image_edit.as_mut() { e.undo(); } }))
        .child(action_btn("image-edit-redo", "Redo", can_redo, |s| { if let Some(e) = s.image_edit.as_mut() { e.redo(); } }))
        .child(action_btn("image-edit-clear", "Clear", can_undo, |s| { if let Some(e) = s.image_edit.as_mut() { e.clear(); } }))
        .child(action_btn("image-edit-cancel", "Cancel", true, close))
        .child(done_btn);

    let footer = crate::dialog_footer::hint(t, "1-4 colour · ⌘Z/u undo · ⌘⇧Z redo · x clear · enter done · esc cancel");

    let body = col()
        .key("image-edit-body")
        .w_full()
        .px(16.0)
        .gap(12.0)
        .focusable(true)
        .autofocus()
        .on_key_preview(key)
        .child(stage)
        .child(toolbar);

    Dialog::new("image-edit", format!("Mark up {}", edit.name))
        .open(true)
        .width(ROOM_W + 32.0)
        .fit()
        .on_close(close)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::Image;
    use rune::TextEdit;

    fn sample_png_url(w: u32, h: u32) -> String {
        let mut raw = Vec::new();
        // Build a valid RGBA PNG via nexus_annotate's flatten-friendly path using a tiny 2x2 or image crate?
        // Encode minimal uncompressed/zlib PNG so we don't need an extra direct `image` dependency in nexus-rune.
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        let mut scanlines = Vec::with_capacity((1 + w as usize * 4) * h as usize);
        for _ in 0..h {
            scanlines.push(0); // filter None
            for _ in 0..w {
                scanlines.extend_from_slice(&[40, 40, 40, 255]);
            }
        }
        // Uncompressed DEFLATE stream wrapped in zlib header + adler32
        let mut zlib = vec![0x78, 0x01];
        let mut chunks = scanlines.chunks(65535).peekable();
        while let Some(chunk) = chunks.next() {
            let last = u8::from(chunks.peek().is_none());
            zlib.push(last);
            let len = chunk.len() as u16;
            zlib.extend_from_slice(&len.to_le_bytes());
            zlib.extend_from_slice(&(!len).to_le_bytes());
            zlib.extend_from_slice(chunk);
        }
        let adler = adler32(&scanlines);
        zlib.extend_from_slice(&adler.to_be_bytes());

        raw.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        push_png_chunk(&mut raw, b"IHDR", &ihdr);
        push_png_chunk(&mut raw, b"IDAT", &zlib);
        push_png_chunk(&mut raw, b"IEND", &[]);
        format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(raw))
    }

    fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc_buf = Vec::with_capacity(4 + data.len());
        crc_buf.extend_from_slice(kind);
        crc_buf.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
    }

    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in data {
            a = (a + u32::from(byte)) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    #[test]
    fn undo_and_redo_restore_strokes_and_clear_resets_both() {
        let mut edit = ImageEdit {
            id: "img1".into(),
            name: "Image A".into(),
            data_url: sample_png_url(100, 100),
            preview: None,
            natural: (100, 100),
            strokes: Vec::new(),
            redo: Vec::new(),
            drawing: false,
            ink: 0,
        };
        edit.begin_stroke([0.1, 0.1]);
        edit.extend_stroke([0.5, 0.5]);
        edit.end_stroke();
        edit.ink = 3;
        edit.begin_stroke([0.2, 0.8]);
        edit.end_stroke();
        assert_eq!(edit.strokes.len(), 2);

        edit.undo();
        assert_eq!(edit.strokes.len(), 1);
        assert_eq!(edit.redo.len(), 1);
        edit.redo();
        assert_eq!(edit.strokes.len(), 2);
        assert!(edit.redo.is_empty());

        // Drawing a new stroke after undo drops the redo stack.
        edit.undo();
        edit.begin_stroke([0.9, 0.9]);
        edit.end_stroke();
        assert!(edit.redo.is_empty());

        edit.clear();
        assert!(edit.strokes.is_empty());
        assert!(edit.redo.is_empty());
    }

    #[test]
    fn stroke_rasterisation_flattens_and_save_keeps_attachment_letter() {
        let url = sample_png_url(120, 80);
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| el()));
        let mut s = State::new(app.handle());
        s.draft = TextEdit::new("see [Image A] and [Image B]");
        s.images = vec![
            Image { id: "img1".into(), name: "Image A".into(), data_url: url.clone(), preview: None },
            Image { id: "img2".into(), name: "Image B".into(), data_url: url.clone(), preview: None },
        ];

        ImageEdit::open_for(&mut s, "img1");
        let edit = s.image_edit.as_mut().unwrap();
        assert_eq!(edit.natural, (120, 80));
        edit.begin_stroke([0.2, 0.5]);
        edit.extend_stroke([0.8, 0.5]);
        edit.end_stroke();

        save(&mut s);
        assert!(s.image_edit.is_none());
        assert_eq!(s.draft.text, "see [Image A] and [Image B]");
        assert_eq!(s.images[0].id, "img1");
        assert_eq!(s.images[0].name, "Image A");
        assert_ne!(s.images[0].data_url, url);
        assert!(s.images[0].data_url.starts_with("data:image/png;base64,"));
        assert_eq!(s.images[1].data_url, url);
    }

    #[test]
    fn preview_box_contain_fits_wide_tall_tiny_and_large_images() {
        let room = [ROOM_W, ROOM_H];
        for (natural, aspect) in [((2000, 249), 2000.0 / 249.0), ((249, 2000), 249.0 / 2000.0), ((1, 1), 1.0), ((4000, 3000), 4.0 / 3.0)] {
            let [x, y, w, h] = fit_rect(natural, room);
            assert!(x >= 0.0 && y >= 0.0 && x + w <= ROOM_W + 0.5 && y + h <= ROOM_H + 0.5, "{natural:?}: {x},{y},{w},{h} leaves the room");
            assert!((w / h - aspect).abs() <= 1.0 / h.min(w) + 0.02, "{natural:?}: box {w}x{h} aspect {} != {aspect}", w / h);
            // Centred in the room.
            assert!((x - (ROOM_W - w) / 2.0).abs() <= 1.0 && (y - (ROOM_H - h) / 2.0).abs() <= 1.0, "{natural:?} not centred");
        }
    }

    #[test]
    fn natural_dimensions_reads_jpeg_webp_png_and_gif_headers() {
        // Minimal JPEG: SOI, APP0 skip, SOF0 with 2000x249.
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00];
        jpeg.extend_from_slice(&[0xff, 0xc0, 0x00, 0x0b, 0x08, 0x00, 0xf9, 0x07, 0xd0, 0x01, 0x01, 0x11, 0x00]);
        let url = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&jpeg));
        assert_eq!(natural_dimensions(&url), Some((2000, 249)));

        // Minimal lossless WebP (VP8L): 249x2000.
        let v: u32 = (248) | ((1999) << 14);
        let mut webp = b"RIFF\x00\x00\x00\x00WEBPVP8L\x05\x00\x00\x00\x2f".to_vec();
        webp.extend_from_slice(&v.to_le_bytes());
        webp.push(0);
        let url = format!("data:image/webp;base64,{}", base64::engine::general_purpose::STANDARD.encode(&webp));
        assert_eq!(natural_dimensions(&url), Some((249, 2000)));

        let png = sample_png_url(37, 11);
        assert_eq!(natural_dimensions(&png), Some((37, 11)));

        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&2000u16.to_le_bytes());
        gif.extend_from_slice(&249u16.to_le_bytes());
        gif.extend_from_slice(&[0; 8]);
        let url = format!("data:image/gif;base64,{}", base64::engine::general_purpose::STANDARD.encode(&gif));
        assert_eq!(natural_dimensions(&url), Some((2000, 249)));
    }

    #[test]
    fn wide_image_stroke_saves_in_natural_pixel_space() {
        let url = sample_png_url(2000, 249);
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| el()));
        let mut s = State::new(app.handle());
        s.draft = TextEdit::new("[Image A]");
        s.images = vec![Image { id: "img1".into(), name: "Image A".into(), data_url: url.clone(), preview: None }];

        ImageEdit::open_for(&mut s, "img1");
        let edit = s.image_edit.as_mut().unwrap();
        assert_eq!(edit.natural, (2000, 249));
        let [_, _, fw, fh] = edit.fitted_rect(ROOM_W, ROOM_H);
        assert!(fw / fh > 5.0 && fw <= ROOM_W && fh <= ROOM_H);
        // A drag at the box's centre maps to the image's centre in natural pixels, not a cropped box.
        let point = normalise_point(fw * 0.5, fh * 0.5, fw, fh);
        assert_eq!(point, [0.5, 0.5]);
        assert_eq!([point[0] * 2000.0, point[1] * 249.0], [1000.0, 124.5]);
        edit.begin_stroke(point);
        edit.extend_stroke([0.75, 0.5]);
        edit.end_stroke();

        save(&mut s);
        assert!(s.image_edit.is_none());
        assert_eq!(s.images[0].data_url[..23], url[..23], "same data URL prefix");
        assert_eq!(natural_dimensions(&s.images[0].data_url), Some((2000, 249)), "the saved image keeps its natural size");

        let saved = decode_data_url_bytes(&s.images[0].data_url).unwrap();
        let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        let image = cache.load(&saved[..]);
        assert_eq!(image.wait(), Ok([2000, 249]));
        let (w, h, rgba) = image.pixels().to_rgba().expect("saved image decodes");
        assert_eq!((w, h), (2000, 249));
        let pixel = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2]]
        };
        let drawn = pixel(1000, 124);
        assert!(drawn[0] > 180 && drawn[1] < 120 && drawn[2] < 120, "the stroke lands at the image centre, got {drawn:?}");
        let drawn_right = pixel(1500, 124);
        assert!(drawn_right[0] > 180 && drawn_right[1] < 120, "the stroke end lands at x=0.75, got {drawn_right:?}");
        assert_eq!(pixel(1900, 60), [40, 40, 40], "pixels outside the stroke stay untouched across the full width");
    }

    #[test]
    fn strokes_shape_builds_gpu_paths_for_dots_and_polylines() {
        let strokes = vec![
            nexus_annotate::Stroke { color: INKS[0], points: vec![[0.5, 0.5]] },
            nexus_annotate::Stroke { color: INKS[2], points: vec![[0.1, 0.1], [0.5, 0.5], [0.9, 0.2]] },
        ];
        let shape = strokes_shape(&strokes, [400.0, 200.0]);
        assert!(!shape.is_empty());
    }
}
