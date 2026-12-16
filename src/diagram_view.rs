//! A Mermaid diagram in a near full-window dialog, laid out for the window's width and drawn on a
//! zoom and pan canvas, so a wide diagram can be read without the timeline column's edges.
//! Opened by the `Full screen` button above every diagram (`theme::flat_diagrams`).

use std::cell::RefCell;

use rune::{El, Tx, col, el, text};
use rune_kit::{ButtonVariant, Canvas, Dialog, Kit, ZoomPan};

use crate::app::State;
use crate::theme::Tokens;
use crate::ui::BASE;

const STEP: f32 = std::f32::consts::SQRT_2;

/// The diagram being viewed, its zoom, and its drawing for the dialog's width.
#[derive(Default)]
pub struct DiagramView {
    open: Option<(String, bool)>,
    pub zoom: ZoomPan,
    drawn: RefCell<Option<Drawn>>,
}

struct Drawn {
    source: String,
    dark: bool,
    width: u32,
    el: Option<(El, [f32; 2], rune::Color)>,
}

impl DiagramView {
    pub fn is_open(&self) -> bool { self.open.is_some() }
}

/// Open `source` (a Mermaid fence's lines) fitted to the dialog.
pub fn open(s: &mut State, source: &str, dark: bool) {
    s.diagram_view.open = Some((source.to_owned(), dark));
    s.diagram_view.zoom = ZoomPan::new();
}

fn close(s: &mut State) { s.diagram_view.open = None; }

/// The dialog's size and its canvas pane inside it, for a window.
fn sizes(window: (f32, f32)) -> ([f32; 2], [f32; 2]) {
    let dialog = [(window.0 - 32.0).max(320.0), (window.1 - 32.0).max(240.0)];
    (dialog, [(dialog[0] - 32.0).max(120.0), (dialog[1] - 128.0).max(120.0)])
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some((source, dark)) = &s.diagram_view.open else { return };
    let (size, pane) = sizes(window);
    let width = pane[0] as u32;
    let mut drawn = s.diagram_view.drawn.borrow_mut();
    if !drawn.as_ref().is_some_and(|d| d.source == *source && d.dark == *dark && d.width == width) {
        let el = rune_kit::mermaid::drawing(source, crate::theme::prose(*dark), pane[0]).map(|d| (d.el, d.size, d.surface));
        *drawn = Some(Drawn { source: source.clone(), dark: *dark, width, el });
    }
    let body = match drawn.as_ref().and_then(|d| d.el.as_ref()) {
        Some((drawing, content, surface)) => col().w(pane[0]).h(pane[1]).radius(4.0).fill(*surface).clip_soft(4.0).child(
            Canvas::new(|s: &mut State| &mut s.diagram_view.zoom, *content, drawing.clone())
                .key("diagram-canvas")
                .label("Diagram")
                .padding(16.0)
                .min_scale(0.1)
                .grows(true)
                .build(&s.diagram_view.zoom, pane)
                .autofocus()),
        None => col().w(pane[0]).h(pane[1]).center().child(text("This diagram cannot be drawn.").font(BASE).color(t.muted)),
    };
    let button = |label: &str, key: &str, f: fn(&mut ZoomPan, &mut Tx)| {
        crate::dialog_footer::button(label, ButtonVariant::Ghost)
            .on_press_tx(move |s: &mut State, tx: &mut Tx| f(&mut s.diagram_view.zoom, tx))
            .build(k)
            .key(key.to_owned())
    };
    let footer = crate::dialog_footer::bar(t, Some("ctrl/⌘ + scroll or pinch zoom · drag pan · double-click fit · esc close"), vec![
        button("Zoom out", "diagram-zoom-out", |z, tx| z.zoom_by(1.0 / STEP, tx)),
        button("Zoom in", "diagram-zoom-in", |z, tx| z.zoom_by(STEP, tx)),
        button("Fit", "diagram-fit", |z, tx| z.fit(tx)),
        crate::dialog_footer::button("Close", ButtonVariant::Ghost).on_press(close).build(k).key("diagram-close"),
    ]);
    Dialog::new("diagram-view", "Diagram").open(true).width(size[0]).height(size[1]).on_close(close)
        .child(el().w_full().grow(1.0).center().child(body))
        .footer(footer)
        .build(k, layer);
}
