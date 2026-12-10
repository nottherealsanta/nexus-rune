//! Image attachments in the timeline, loaded through Core's authenticated artifact endpoint.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, atomic::AtomicBool};

use base64::Engine;
use rune::{El, col, el, row, text};
use rune_kit::Kit;

use crate::app::State;
use crate::model::{ImagePart, Part};
use crate::net::{self, StreamMsg};
use crate::theme::Tokens;
use crate::ui::META;

const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub struct Images {
    loaded: HashMap<String, rune::Image>,
    requested: HashSet<String>,
    pending: HashMap<String, Vec<u8>>,
    scanned_version: Option<u64>,
    pub preview: Option<(String, String)>,
}

fn key(image: &ImagePart) -> Option<&str> {
    image.data_url.as_deref().or_else(|| image.artifact.as_deref())
}

fn load(s: &mut State, image: ImagePart) {
    let Some(id) = key(&image).map(str::to_owned) else { return };
    if !s.timeline_images.requested.insert(id.clone()) { return; }
    if let Some(url) = image.data_url {
        if let Some((prefix, data)) = url.split_once(',') {
            if prefix.starts_with("data:image/") && prefix.ends_with(";base64") && data.len() <= LIMIT * 4 / 3 + 4 {
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                    if let Some(cache) = &s.image_cache { s.timeline_images.loaded.insert(id, cache.load(bytes)); s.model.bump(); }
                }
            }
        }
        return;
    }
    let path = format!("/api/artifact/{}", crate::panes::encode(&id));
    s.timeline_images.pending.insert(id.clone(), Vec::new());
    net::open_stream(&s.handle, path, Arc::new(AtomicBool::new(false)), Arc::new(move |s: &mut State, event, _| {
        match event {
            StreamMsg::Data(chunk) => if let Some(buf) = s.timeline_images.pending.get_mut(&id) {
                if buf.len().saturating_add(chunk.len()) <= LIMIT { buf.extend(chunk); } else { s.timeline_images.pending.remove(&id); }
            },
            StreamMsg::End(error) => if let Some(bytes) = s.timeline_images.pending.remove(&id) {
                if error.is_none() && !bytes.is_empty() {
                    if let Some(cache) = &s.image_cache { s.timeline_images.loaded.insert(id.clone(), cache.load(bytes)); s.model.bump(); }
                }
            },
            StreamMsg::Open => {}
        }
    }));
}

pub fn poll(s: &mut State) {
    if s.timeline_images.scanned_version == Some(s.model.version) { return; }
    s.timeline_images.scanned_version = Some(s.model.version);
    let mut images = Vec::new();
    for view in s.model.view.iter().chain(s.peers.values()) {
        for message in &view.messages {
            for part in &message.parts {
                match part {
                    Part::Image { name, data_url, artifact, mime } => images.push(ImagePart { name: name.clone(), data_url: data_url.clone(), artifact: artifact.clone(), mime: mime.clone() }),
                    Part::ToolResult { media, .. } => images.extend(media.iter().cloned()),
                    _ => {}
                }
            }
        }
    }
    // A local pending row shows its attachments before Core confirms them.
    for pending in s.pending_rows.values().flatten() { images.extend(pending.images.iter().cloned()); }
    for image in images { load(s, image); }
}

pub fn thumbnails(s: &State, images: &[ImagePart], t: &Tokens) -> El {
    let mut list = row().gap(8.0).flex_wrap();
    for (n, image) in images.iter().enumerate() {
        let name = if image.name.is_empty() { "image" } else { &image.name };
        let mut box_ = el().size(96.0, 96.0).border(1.0, t.border_strong).fill(t.panel);
        if let Some(id) = key(image) {
            if let Some(pixels) = s.timeline_images.loaded.get(id) { box_ = box_.pixels_fit(pixels.pixels(), rune::SurfaceFit::Fill); }
            let id = id.to_owned();
            let title = name.to_owned();
            box_ = box_.role("button").label(format!("Open {name}")).on_press(move |s: &mut State| s.timeline_images.preview = Some((id.clone(), title.clone())));
        }
        list = list.child(col().key(format!("image-{n}")).w(96.0).gap(4.0).child(text(name.to_owned()).font(META).color(t.muted).truncate()).child(box_));
    }
    list
}

pub fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some((id, name)) = &s.timeline_images.preview else { return };
    let t = crate::theme::tokens(s.dark.unwrap_or(true));
    let mut image = if s.is_phone() { el().size(300.0, 300.0) } else { el().size(560.0, 440.0) };
    if let Some(pixels) = s.timeline_images.loaded.get(id) { image = image.pixels_fit(pixels.pixels(), rune::SurfaceFit::Fit); }
    let footer = crate::dialog_footer::bar(t, Some("esc close"), vec![
        crate::dialog_footer::button("Close", rune_kit::ButtonVariant::Ghost)
            .on_press(|s: &mut State| s.timeline_images.preview = None).build(k).key("image-preview-close"),
    ]);
    rune_kit::Dialog::new("image-preview", name.clone()).open(true).width(if s.is_phone() { 340.0 } else { 620.0 }).fit()
        .on_close(|s: &mut State| s.timeline_images.preview = None)
        .child(col().w_full().items_center().padding(8.0).radius(4.0).fill(t.card).child(image))
        .footer(footer)
        .build(k, layer);
}
