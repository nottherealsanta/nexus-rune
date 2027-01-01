//! Image attachments in the timeline, loaded through Core's authenticated artifact endpoint.
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, atomic::AtomicBool};

use base64::Engine;
use pulldown_cmark::{Event, Options, Parser, Tag};
use rune::{El, col, el, row, text};
use rune_kit::Kit;

use crate::app::State;
use crate::model::{ImagePart, Part};
use crate::net::{self, StreamMsg};
use crate::theme::Tokens;
use crate::ui::META;

const LIMIT: usize = 16 * 1024 * 1024;
/// Markdown images can be larger than timeline attachments (generated previews); Core serves up to this.
const MARKDOWN_LIMIT: usize = 64 * 1024 * 1024;

/// The pictures a timeline's Markdown builder can draw, by source as written. Lookups during a view
/// use a per-session snapshot ([`MarkdownImages::session_pictures`]); loads fill `loaded` in `poll`.
#[derive(Default)]
pub struct MarkdownImages {
    loaded: HashMap<(String, String), rune::Image>,
    requested: HashSet<(String, String)>,
    failed: HashSet<(String, String)>,
    /// Failed while the reply naming them still streamed; fetched once more when its message is stored.
    early: HashSet<(String, String)>,
    pending: HashMap<(String, String), Vec<u8>>,
    scanned: Option<(u64, u64)>,
    /// Bumped when an image arrives, so memoised client views rebuild with the new snapshot.
    pub version: u64,
}

/// A session's loaded Markdown pictures by source, shared with a Markdown builder's `images` callback.
pub type Pictures = Rc<HashMap<String, rune::Image>>;

impl MarkdownImages {
    pub fn session_pictures(&self, session: &str) -> Pictures {
        Rc::new(self.loaded.iter()
            .filter(|((sid, _), _)| sid == session)
            .map(|((_, src), image)| (src.clone(), image.clone()))
            .collect())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source { Data, Remote, Local }

fn has_scheme(src: &str, scheme: &str) -> bool {
    src.len() >= scheme.len() && src.as_bytes()[..scheme.len()].eq_ignore_ascii_case(scheme.as_bytes())
}

fn source(src: &str) -> Source {
    if has_scheme(src, "data:") { Source::Data }
    else if has_scheme(src, "http://") || has_scheme(src, "https://") { Source::Remote }
    else { Source::Local }
}

/// Core's markdown-image route for a source as written (percent-encoded; `../` and spaces included).
fn fetch_path(session: &str, src: &str) -> String {
    format!("/api/session/{}/image?src={}", crate::panes::encode(session), crate::panes::encode(src))
}

/// Every image source in Markdown, using the same parser (and destination string) as Rune's renderer.
fn image_sources(markdown: &str) -> Vec<String> {
    Parser::new_ext(markdown, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS)
        .filter_map(|event| match event {
            Event::Start(Tag::Image { dest_url, .. }) => Some(dest_url.into_string()),
            _ => None,
        })
        .collect()
}

#[derive(Default)]
pub struct Images {
    loaded: HashMap<String, rune::Image>,
    requested: HashSet<String>,
    pending: HashMap<String, Vec<u8>>,
    scanned_version: Option<u64>,
    pub preview: Option<(String, String)>,
    /// Phone: pictures near the screen waiting for a free slot, with their place in the conversation.
    queue: Vec<(i64, Want)>,
}

#[derive(Clone)]
enum Want { Attachment(ImagePart), Markdown(String, String) }

impl Want {
    fn same(&self, other: &Want) -> bool {
        match (self, other) {
            (Want::Attachment(a), Want::Attachment(b)) => key(a) == key(b),
            (Want::Markdown(a, b), Want::Markdown(c, d)) => a == c && b == d,
            _ => false,
        }
    }
}

/// How many pictures the phone fetches at a time.
const AT_ONCE: usize = 4;

impl Images {
    /// Another conversation: its own rows report what is near.
    pub fn leave(&mut self) { self.queue.clear(); }
    /// Tests have no runtime to answer a fetch; this frees the slots as answers would.
    #[cfg(test)]
    pub fn answered(&mut self) { self.pending.clear(); }
}

/// A phone picture is near when within one and a half screens of the timeline.
fn near(s: &State) -> rune::IntersectionSpec {
    let height = s.rail.get("timeline").map_or(0.0, |m| m.view_h);
    let margin = 1.5 * if height > 0.0 { height } else { 800.0 };
    rune::IntersectionSpec::new().root("timeline").root_margin([margin, 0.0, margin, 0.0])
}

fn want(s: &mut State, rank: i64, want: Want, near: bool) {
    s.timeline_images.queue.retain(|(_, w)| !w.same(&want));
    if near { s.timeline_images.queue.push((rank, want)); }
}

/// Start the newest waiting pictures while there is a free slot.
fn start(s: &mut State) {
    while s.timeline_images.pending.len() + s.markdown_images.pending.len() < AT_ONCE {
        let Some(at) = (0..s.timeline_images.queue.len()).max_by_key(|&i| s.timeline_images.queue[i].0) else { return };
        match s.timeline_images.queue.remove(at).1 {
            Want::Attachment(image) => load(s, image),
            Want::Markdown(session, src) => load_markdown(s, session, src),
        }
    }
}

/// The message order of the first message matching `has`; anything not yet in a message is newest.
fn rank(s: &State, has: impl Fn(&Part) -> bool) -> i64 {
    s.model.view.iter().flat_map(|v| &v.messages).find(|m| m.parts.iter().any(&has)).map_or(i64::MAX, |m| m.seq)
}

/// Phone: load a text row's pictures when the row comes near the screen.
pub fn watch_markdown(row: El, s: &State, session: &str, body: &str) -> El {
    if !body.contains("![") { return row; }
    let (session, body) = (session.to_owned(), body.to_owned());
    row.on_intersection(near(s), move |s: &mut State, entry, tx| {
        let order = rank(s, |p| matches!(p, Part::Text { text, .. } if *text == body));
        for src in image_sources(&body) {
            want(s, order, Want::Markdown(session.clone(), src), entry.is_intersecting);
        }
        tx.animated();
    })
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
    net::open_stream(&s.handle, path, Arc::new(AtomicBool::new(false)), Arc::new(move |s: &mut State, event, tx| {
        // A finished fetch frees a slot; the next frame fills it.
        if matches!(event, StreamMsg::End(_)) { tx.animated(); }
        match event {
            StreamMsg::Data(chunk) => if let Some(buf) = s.timeline_images.pending.get_mut(&id) {
                if buf.len().saturating_add(chunk.len()) <= LIMIT { buf.extend(chunk); } else { s.timeline_images.pending.remove(&id); }
            },
            StreamMsg::End(error) => if let Some(bytes) = s.timeline_images.pending.remove(&id) {
                if error.is_none() && !bytes.is_empty() {
                    if let Some(cache) = &s.image_cache { s.timeline_images.loaded.insert(id.clone(), cache.load(bytes)); s.model.bump(); }
                }
            },
            StreamMsg::Open { .. } => {}
        }
    }));
}

pub fn poll(s: &mut State) {
    if !crate::app::conversation_shown(s) { return; }
    if s.is_phone() {
        // Only what `thumbnails` and `watch_markdown` reported near the screen is fetched.
        return start(s);
    }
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

/// Find Markdown image sources in rendered assistant text and load those that are not remote.
pub fn poll_markdown(s: &mut State) {
    if !crate::app::conversation_shown(s) { return; }
    let stamp = (s.model.version, s.model.stream_version);
    if s.markdown_images.scanned == Some(stamp) { return; }
    s.markdown_images.scanned = Some(stamp);
    let settled: Vec<_> = s.markdown_images.early.iter().filter(|key| stored(s, key)).cloned().collect();
    for key in settled {
        s.markdown_images.early.remove(&key);
        load_markdown(s, key.0, key.1);
    }
    if s.is_phone() {
        // A streaming reply grows in a row that was already reported, so its pictures are queued here.
        let found: Vec<_> = s.model.streaming.iter().filter(|(id, _)| s.model.selected() == Some(id.as_str()))
            .flat_map(|(id, x)| image_sources(&x.text).into_iter().map(move |src| Want::Markdown(id.clone(), src))).collect();
        for w in found { want(s, i64::MAX, w, true); }
        return start(s);
    }
    let mut found = Vec::new();
    for view in s.model.view.iter().chain(s.peers.values()) {
        for message in &view.messages {
            // Only assistant text is drawn through the Markdown builder.
            if message.role != "assistant" { continue; }
            for part in &message.parts {
                if let Part::Text { text, .. } = part {
                    for src in image_sources(text) { found.push((view.session_id.clone(), src)); }
                }
            }
        }
    }
    for (session, streaming) in &s.model.streaming {
        for src in image_sources(&streaming.text) { found.push((session.clone(), src)); }
    }
    for (session, src) in found { load_markdown(s, session, src); }
}

/// Whether a stored assistant message on screen names this picture, rather than only a streaming reply.
fn stored(s: &State, (session, src): &(String, String)) -> bool {
    s.model.view.iter().chain(s.peers.values())
        .filter(|view| view.session_id == *session)
        .flat_map(|view| &view.messages)
        .filter(|message| message.role == "assistant")
        .flat_map(|message| &message.parts)
        .any(|part| matches!(part, Part::Text { text, .. } if text.contains("![") && image_sources(text).contains(src)))
}

fn load_markdown(s: &mut State, session: String, src: String) {
    let key = (session, src);
    let images = &s.markdown_images;
    if images.requested.contains(&key) || images.failed.contains(&key) || images.early.contains(&key) { return; }
    match source(&key.1) {
        // Remote images are out of scope here; remember the skip so polling does not repeat it.
        Source::Remote => { s.markdown_images.failed.insert(key); }
        Source::Data => {
            s.markdown_images.requested.insert(key.clone());
            load_data(s, &key.0, &key.1);
        }
        Source::Local => {
            s.markdown_images.requested.insert(key.clone());
            load_core(s, key, MARKDOWN_LIMIT);
        }
    }
}

fn load_data(s: &mut State, session: &str, src: &str) {
    let failed = |s: &mut State| { s.markdown_images.failed.insert((session.to_owned(), src.to_owned())); };
    let Some((prefix, data)) = src.split_once(',') else { return failed(s); };
    if !prefix.starts_with("data:image/") || !prefix.ends_with(";base64") || data.len() > MARKDOWN_LIMIT * 4 / 3 + 4 {
        return failed(s);
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else { return failed(s); };
    let Some(cache) = &s.image_cache else { return failed(s); };
    let image = cache.load(bytes);
    s.markdown_images.loaded.insert((session.to_owned(), src.to_owned()), image);
    s.markdown_images.version = s.markdown_images.version.wrapping_add(1);
    s.model.bump();
}

fn load_core(s: &mut State, key: (String, String), limit: usize) {
    let (session, src) = key.clone();
    let path = fetch_path(&session, &src);
    // Core may refuse a source no stored message names yet, so only a later failure is final.
    let settled = stored(s, &key);
    s.markdown_images.pending.insert(key.clone(), Vec::new());
    net::open_stream(&s.handle, path, Arc::new(AtomicBool::new(false)), Arc::new(move |s: &mut State, event, tx| {
        // A finished fetch frees a slot; the next frame fills it.
        if matches!(event, StreamMsg::End(_)) { tx.animated(); }
        match event {
            StreamMsg::Data(chunk) => {
                if let Some(buf) = s.markdown_images.pending.get_mut(&key) {
                    if buf.len().saturating_add(chunk.len()) <= limit { buf.extend(chunk); }
                    else {
                        s.markdown_images.pending.remove(&key);
                        s.markdown_images.failed.insert(key.clone());
                    }
                }
            }
            StreamMsg::End(error) => {
                let Some(bytes) = s.markdown_images.pending.remove(&key) else { return; };
                if error.is_none() && !bytes.is_empty() {
                    if let Some(cache) = &s.image_cache {
                        let image = cache.load(bytes);
                        s.markdown_images.loaded.insert(key.clone(), image);
                        s.markdown_images.version = s.markdown_images.version.wrapping_add(1);
                        s.model.bump();
                        return;
                    }
                }
                if settled {
                    s.markdown_images.failed.insert(key.clone());
                } else {
                    s.markdown_images.requested.remove(&key);
                    s.markdown_images.early.insert(key.clone());
                    // The message may have been stored meanwhile: look again on the next frame.
                    s.markdown_images.scanned = None;
                }
            }
            StreamMsg::Open { .. } => {}
        }
    }));
}

pub fn thumbnails(s: &State, images: &[ImagePart], t: &Tokens) -> El {
    let mut list = row().gap(8.0).flex_wrap();
    for (n, image) in images.iter().enumerate() {
        let name = if image.name.is_empty() { "image" } else { &image.name };
        let mut box_ = el().size(96.0, 96.0).border(1.0, t.border_strong).fill(t.panel);
        if let Some(id) = key(image) {
            if s.is_phone() && !s.timeline_images.requested.contains(id) {
                let image = image.clone();
                box_ = box_.on_intersection(near(s), move |s: &mut State, entry, tx| {
                    let order = rank(s, |p| match p {
                        Part::Image { data_url, artifact, .. } => data_url.as_deref().or(artifact.as_deref()) == key(&image),
                        Part::ToolResult { media, .. } => media.iter().any(|m| key(m) == key(&image)),
                        _ => false,
                    });
                    want(s, order, Want::Attachment(image.clone()), entry.is_intersecting);
                    tx.animated();
                });
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_markdown_image_sources() {
        assert_eq!(source("data:image/png;base64,AA=="), Source::Data);
        assert_eq!(source("http://example.com/a.png"), Source::Remote);
        assert_eq!(source("HTTPS://example.com/a.png"), Source::Remote);
        assert_eq!(source("../Spiral-v4-images/assets/generated/s00-01/preview.png"), Source::Local);
        assert_eq!(source("/tmp/a.png"), Source::Local);
        assert_eq!(source("~/Pictures/a.png"), Source::Local);
        assert_eq!(source("file:///tmp/a.png"), Source::Local);
    }

    #[test]
    fn core_image_path_percent_encodes_the_source() {
        assert_eq!(
            fetch_path("s1", "../Spiral-v4-images/assets/generated/s00-01/preview.png"),
            "/api/session/s1/image?src=..%2FSpiral-v4-images%2Fassets%2Fgenerated%2Fs00-01%2Fpreview.png",
        );
        assert_eq!(fetch_path("s 1", "a b/c.png"), "/api/session/s%201/image?src=a%20b%2Fc.png");
        assert_eq!(fetch_path("s1", "~/Pictures/a.png?x=1&y=2"), "/api/session/s1/image?src=~%2FPictures%2Fa.png%3Fx%3D1%26y%3D2");
    }

    #[test]
    fn finds_image_sources_as_written_and_ignores_code() {
        let body = "Before ![preview](../a/preview.png \"title\") and ![b](data:image/png;base64,AA==).\n\n```\n![no](inline.png)\n```";
        assert_eq!(image_sources(body), vec!["../a/preview.png".to_owned(), "data:image/png;base64,AA==".to_owned()]);
    }
}
