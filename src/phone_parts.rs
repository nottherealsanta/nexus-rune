//! The phone's shared components (docs/phone-design.md §3): titles and bars, section heads, rows, the voice
//! rule, tool and sub agent rows, the composer surface's parts, the waiting-message list and the dot matrix.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use rune::{Color, Cycle, DotCycle, DotCycleDot, El, Icon, ScrollSpec, Transition, col, el, icon, row, text};

use crate::app::State;
use crate::icons as ic;
use crate::phone_style::{self as style, EDGE, LEAD, RIGHT, TARGET};
use crate::theme::Tokens;

pub fn glyph(i: &'static Icon, size: f32, c: Color) -> El { icon(i, size).color(c) }

/// A 1 px line in the text column.
pub fn hairline(color: Color) -> El { row().w_full().pl(EDGE).pr(RIGHT).child(el().grow(1.0).h(1.0).fill(color)) }

/// An amber diamond, the one mark of "needs you".
pub fn diamond(t: &Tokens, size: f32) -> El {
    el().size(size, size).radius(2.0).fill(t.warning).rotate(std::f32::consts::FRAC_PI_4)
}

/// `child` centred on the leading column in a box `h` high, `left` being the parent box's own x.
pub fn lead(child: El, left: f32, top: f32, h: f32) -> El {
    el().absolute(LEAD - 22.0 - left, top).size(44.0, h).center().child(child)
}

// ------------------------------------------------------------------------------------------ titles and bars

/// A root page's large title with its actions: 64 high under the inset, the icons ending 4 from the edge.
pub fn large_title(title: &str, t: &Tokens, note: Option<El>, actions: Vec<El>) -> El {
    // The title may run into the first button's padding, so it stays whole at the largest text on the narrowest phone.
    let mut head = row().grow(1.0).shrink().min_w(0.0).mr(-11.0).gap(10.0).items_end()
        .child(text(title.to_owned()).font(style::display()).color(t.text).truncate().shrink().min_w(0.0));
    if let Some(note) = note { head = head.child(note); }
    row().key("large-title").w_full().min_h(64.0).pt(4.0).pl(EDGE).pr(4.0).center_y().child(head).children(actions)
}

/// A modal sheet's handle.
pub fn grabber(t: &Tokens) -> El {
    row().w_full().justify_center().pt(4.0).pb(6.0).child(el().w(36.0).h(5.0).radius(3.0).fill(t.border_strong))
}

/// The compact bar: 52 high, Back at the left, one-line title and sub line at the text edge.
pub fn compact_bar(t: &Tokens, top: f32, back: Option<El>, title: Option<String>, sub: Option<El>, actions: Vec<El>, line: bool) -> El {
    let mut middle = col().grow(1.0).shrink().min_w(0.0).justify_center();
    if let Some(title) = title {
        let mut words = col().key("bar-words").w_full().gap(1.0).transition(Transition::opacity())
            .child(text(title).font(style::list(700.0)).color(t.text).truncate().key("title"));
        if let Some(sub) = sub { words = words.child(sub); }
        middle = middle.child(words);
    }
    let mut bar = row().w_full().pt(top).min_h(52.0 + top).pr(4.0).center_y().fill(t.canvas)
        .border_sides([0.0, 0.0, 1.0, 0.0], if line { t.border } else { Color::TRANSPARENT });
    bar = match back {
        Some(back) => bar.pl(2.0).gap(0.0).child(back).child(middle.pl(2.0)),
        None => bar.pl(EDGE).child(middle),
    };
    bar.children(actions)
}

/// A 44 pt button holding one icon.
pub fn icon_target(i: &'static Icon, label: &str, size: f32, t: &Tokens) -> El {
    el().size(TARGET, TARGET).radius(22.0).center().role("button").label(label.to_owned()).hover_fill(t.hover)
        .press_fill(style::pressed(t, t.canvas))
        .child(glyph(i, size, t.text))
}

// ------------------------------------------------------------------------------------------ lists

pub fn section_head(key: String, title: &str, count: usize, pad_top: f32, t: &Tokens) -> El {
    row().key(key).w_full().pl(EDGE).pr(RIGHT).pt(pad_top).pb(2.0).gap(6.0).items_end()
        .label(format!("{title}, {count}"))
        .child(text(title.to_owned()).font(style::meta(700.0)).color(t.secondary))
        .child(text(count.to_string()).font(style::time()).color(t.muted))
}

/// A user message's mark: a 2 px rule in the gutter beside the whole block.
pub fn voice_rule(content: El, color: Color) -> El {
    el().w_full().child(content)
        .child(el().pin(Some(23.0 - EDGE), Some(2.0), None, Some(2.0)).w(2.0).radius(1.0).fill(color).a11y_hidden())
}

// ------------------------------------------------------------------------------------------ pending inputs

/// The messages waiting for the agent, anchored above the composer, with the same actions as the desktop's stack.
pub fn pending(s: &State, t: &Tokens) -> Option<El> {
    let sid = s.model.selected()?;
    let (items, held) = s.inputs.by_session.get(sid).filter(|(v, _)| !v.is_empty())?;
    let action = |key: &'static str, label: &'static str, id: &str, action: &'static str| {
        let id = id.to_owned();
        el().key(key).min_h(TARGET).min_w(TARGET).center().radius(8.0).role("button").label(label)
            .press_fill(style::pressed(t, t.canvas))
            .on_press(move |s: &mut State| crate::compose::input_action(s, &id, action))
    };
    let word = |label: &'static str, id: &str, act: &'static str| {
        action(label, label, id, act).px(12.0).child(text(label).font(style::meta(500.0)).color(t.secondary))
    };
    let mark = |key: &'static str, label: &'static str, i: &'static Icon, id: &str, act: &'static str| {
        action(key, label, id, act).child(glyph(i, 20.0, t.secondary))
    };
    let mut rows = col().w_full();
    for i in items {
        let queue = i.mode == "queue";
        let selected = s.pending_sel.as_deref() == Some(i.id.as_str());
        let editing = s.editing.as_ref().is_some_and(|e| e.id == i.id);
        let mut message = row().key("pending-text").w_full().gap(5.0).items_end()
            .child(text(i.label.clone()).font(style::scaled(rune::TextStyle::new(17.0, 500.0).lh(24.0))).color(t.text).truncate().shrink().min_w(0.0));
        if *held { message = message.child(text("held").font(style::list(400.0)).color(t.muted)); }
        if editing { message = message.child(text("· editing").font(style::list(400.0)).color(t.muted)); }
        let mut actions = row().key("pending-actions").w_full().ml(-12.0).gap(4.0).flex_wrap().center_y().child(word("Edit", &i.id, "edit"));
        if queue {
            actions = actions.child(mark("Move up", "Move up", &ic::ARROW_UP, &i.id, "up"))
                .child(mark("Move down", "Move down", &ic::ARROW_DOWN, &i.id, "down"))
                .child(word("Steer", &i.id, "steer"));
        } else {
            actions = actions.child(word("Interrupt", &i.id, "interrupt"));
        }
        actions = actions.child(mark("Remove", "Remove", &ic::X, &i.id, "remove"));
        let tag = el().absolute(LEAD - EDGE - 9.0, 11.0).w(18.0).h(18.0).center().radius(4.0).border(1.0, t.border_strong)
            .child(text(if queue { "Q" } else { "S" }).font(style::small(500.0).mono()).color(t.muted));
        let inner = col().w_full().pt(8.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border).child(message).child(actions).child(tag);
        let r = row().key(i.id.clone()).w_full().pl(EDGE).pr(RIGHT).child(inner);
        rows = rows.child(if selected { r.fill(t.row_selected) } else { r });
    }
    let mut c = col().key("pending").w_full();
    if *held {
        c = c.child(row().key("held").w_full().justify_end().pr(RIGHT).child(el().key("send-next").min_h(TARGET).pl(12.0).center().role("button").label("Send next")
            .child(text("Send next").font(style::meta(700.0)).color(t.accent))
            .on_press(|s: &mut State| crate::compose::input_action(s, "", "next"))));
    }
    // A long queue scrolls rather than consuming the conversation.
    Some(c.child(col().key("pending-scroll").w_full().max_h(250.0).scroll(ScrollSpec { stick_bottom: true }).child(rows)))
}

// ------------------------------------------------------------------------------------------ dot matrix

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Grid {
    /// 5×5 at pitch 5 in 32×32: a running row and the conversation title.
    Row,
    /// The 2×2 under a row whose session has sub agents, in 14×14.
    Below,
    /// 3×3 at pitch 4.5 in 14×14: the bar's sub line.
    Mini,
    /// 3×3 at pitch 3.4 in 18×18: a sub agent row.
    Satellite,
}

impl Grid {
    /// Dots per side, pitch, radius and box.
    pub fn geometry(self) -> (usize, f32, f32, f32) {
        match self { Grid::Row => (5, 5.0, 1.6, 32.0), Grid::Below => (2, 5.0, 1.5, 14.0), Grid::Mini => (3, 4.5, 1.5, 14.0), Grid::Satellite => (3, 3.4, 1.3, 18.0) }
    }
}

const SPEED: f32 = 3.1;
/// The matrix's clock: 125 ms steps.
pub const MATRIX_FPS: f32 = 8.0;
const PHASES: u32 = 8;
const SAMPLES: usize = 24;

fn hash(i: f32, j: f32) -> f32 { let v = (i * 127.1 + j * 311.7).sin() as f64 * 43758.5453; (v - v.floor()) as f32 }

fn alpha(v: f32, light: bool) -> f32 {
    let a = 0.26 + 0.74 * v.max(0.0).powf(1.7);
    if light { a.max(0.45) } else { a }
}

/// Which of the eight fixed phases a session's matrix runs at.
pub fn phase_of(id: &str) -> u32 { id.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619)) % PHASES }

type Key = (Grid, u32, bool, bool);

/// The dot tables are built once per grid, phase, theme floor and motion, and shared by every frame after.
pub fn dots(grid: Grid, phase: u32, light: bool, moving: bool) -> &'static [DotCycleDot] {
    static TABLES: LazyLock<Mutex<HashMap<Key, &'static [DotCycleDot]>>> = LazyLock::new(Default::default);
    static CURVE: LazyLock<[&'static [(f32, f32)]; 2]> = LazyLock::new(|| [false, true].map(|light| {
        let stops: Vec<(f32, f32)> = (0..=SAMPLES).map(|k| {
            let u = k as f32 / SAMPLES as f32;
            (u, alpha(((-std::f32::consts::TAU * u).sin() + 1.0) / 2.0, light))
        }).collect();
        &*Box::leak(stops.into_boxed_slice())
    }));
    let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    tables.entry((grid, phase, light, moving)).or_insert_with(|| {
        let (n, pitch, r, side) = grid.geometry();
        let phi = phase as f32 / PHASES as f32 * std::f32::consts::TAU;
        let first = side / 2.0 - (n - 1) as f32 * pitch / 2.0;
        let mut out = Vec::with_capacity(n * n);
        for i in 0..n {
            for j in 0..n {
                let (a, b) = match grid { Grid::Row | Grid::Mini => (i as f32, j as f32), Grid::Below => (i as f32 * 2.3 + 5.0, j as f32 * 2.3 + 5.0), Grid::Satellite => (i as f32 * 2.3 + 6.0, j as f32 * 2.3 + 6.0) };
                let theta = 0.72 * a + 0.48 * b + 1.5 * hash(a, b) - SPEED * phi;
                let still = alpha((theta.sin() + 1.0) / 2.0, light);
                let turn = (theta / std::f32::consts::TAU).rem_euclid(1.0);
                out.push(DotCycleDot {
                    x: first + i as f32 * pitch - r, y: first + j as f32 * pitch - r, size: r * 2.0, radius: r, still,
                    cycle: moving.then(|| Cycle { period: std::f32::consts::TAU / SPEED, phase: turn, stops: CURVE[light as usize], still, fps: MATRIX_FPS }),
                });
            }
        }
        Box::leak(out.into_boxed_slice())
    })
}

/// One dot grid. The renderer animates it: no view rebuild, and none at all when `moving` is off or the
/// system reduces motion.
pub fn matrix(grid: Grid, color: Color, id: &str, light: bool, moving: bool) -> El {
    let side = grid.geometry().3;
    el().size(side, side).pixel_snap(false).a11y_hidden()
        .dot_cycle(DotCycle { view: side, color, fps: MATRIX_FPS, dots: dots(grid, phase_of(id), light, moving), essential: false })
}
