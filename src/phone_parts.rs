//! The phone's shared components (docs/phone-design.md §3): bars, section heads, the waiting-message list
//! and the dot matrix.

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

/// Where a session works, when that is not the main checkout, and its subagents working of all: the second line
/// of a session's row. None leaves the row on one line.
pub fn place_line(s: &State, ses: &crate::model::Session, offline: bool, t: &Tokens) -> Option<El> {
    let place = s.row_place(&ses.project_id, &ses.directory);
    let agents = crate::ui::subagent_count(&s.model, &ses.id, offline);
    if place.is_none() && agents.is_none() { return None; }
    let font = style::note(400.0);
    let mut line = row().w_full().gap(5.0).center_y();
    if let Some((label, linked)) = place {
        if linked { line = line.child(glyph(&ic::WORKTREE, 14.0, t.muted).key(format!("row-worktree-{}", ses.id))); }
        line = line.child(text(if linked { label } else { format!("⌥ {label}") }).font(font).color(t.muted).truncate().shrink().min_w(0.0));
    }
    line = line.child(el().grow(1.0));
    if let Some((working, total)) = agents {
        let ink = if working > 0 { t.text } else { t.muted };
        line = line.child(glyph(&ic::BRANCH, 13.0, ink))
            .child(text(format!("{working}/{total}")).font(style::time()).color(ink).key(format!("row-subagents-{}", ses.id)));
    }
    Some(line)
}

/// An amber diamond, the one mark of "needs you".
pub fn diamond(t: &Tokens, size: f32) -> El {
    el().size(size, size).radius(2.0).fill(t.warning).rotate(std::f32::consts::FRAC_PI_4)
}

/// `child` centred on the column of marks in a box `h` high.
pub fn lead(child: El, top: f32, h: f32) -> El {
    el().absolute(LEAD - 22.0, top).size(44.0, h).center().child(child)
}

// ------------------------------------------------------------------------------------------ bars

/// A root page's fixed bar: 52 high under the inset, its title, a note beside it and its actions.
pub fn root_bar(title: El, t: &Tokens, top: f32, note: Option<El>, actions: Vec<El>) -> El {
    let mut head = row().grow(1.0).shrink().min_w(0.0).gap(10.0).center_y().child(title.shrink().min_w(0.0));
    if let Some(note) = note { head = head.child(note); }
    row().key("root-title").w_full().pt(top).min_h(52.0 + top).pl(EDGE).pr(8.0).center_y().fill(t.canvas)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(head).children(actions)
}

pub fn root_title(title: &str, t: &Tokens) -> El { text(title.to_owned()).font(style::display()).color(t.text).truncate() }

/// A modal sheet's handle.
pub fn grabber(t: &Tokens) -> El {
    row().w_full().justify_center().pt(4.0).pb(6.0).child(el().w(36.0).h(5.0).radius(3.0).fill(t.border_strong))
}

/// The compact bar: 52 high, Back at the left, one-line title and sub line at the text edge.
pub fn compact_bar(t: &Tokens, top: f32, back: Option<El>, title: Option<String>, sub: Option<El>, actions: Vec<El>, line: bool) -> El {
    let mut middle = col().grow(1.0).shrink().min_w(0.0).justify_center();
    if let Some(title) = title {
        let mut words = col().key("bar-words").w_full().gap(1.0).transition(Transition::opacity())
            .child(text(title).font(style::bar()).color(t.text).truncate().key("title"));
        if let Some(sub) = sub { words = words.child(sub); }
        middle = middle.child(words);
    }
    let mut bar = row().w_full().pt(top).min_h(52.0 + top).pr(8.0).center_y().fill(t.canvas)
        .border_sides([0.0, 0.0, 1.0, 0.0], if line { t.border } else { Color::TRANSPARENT });
    bar = match back {
        Some(back) => bar.pl(2.0).gap(0.0).child(back).child(middle.pl(2.0)),
        None => bar.pl(EDGE).child(middle),
    };
    bar.children(actions)
}

/// A 44 pt button holding one icon.
pub fn icon_target(i: &'static Icon, label: &str, size: f32, t: &Tokens) -> El {
    el().size(TARGET, TARGET).radius(style::BUTTON_RADIUS).center().role("button").label(label.to_owned()).hover_fill(t.hover)
        .press_fill(style::pressed(t, t.canvas))
        .child(glyph(i, size, t.text))
}

// ------------------------------------------------------------------------------------------ lists

pub fn section_head(key: String, title: &str, count: usize, pad_top: f32, t: &Tokens) -> El {
    row().key(key).w_full().pl(EDGE).pr(RIGHT).pt(pad_top).pb(4.0).center_y()
        .label(format!("{title}, {count}"))
        .child(text(title.to_owned()).font(style::note(500.0)).color(t.muted).grow(1.0))
        .child(text(count.to_string()).font(style::note(400.0)).color(t.muted))
}

// ------------------------------------------------------------------------------------------ pending inputs

/// The messages waiting for the agent, anchored above the composer, with the same actions as the desktop's stack.
pub fn pending(s: &State, t: &Tokens) -> Option<El> {
    let sid = s.model.selected()?;
    let (items, held) = s.inputs.by_session.get(sid).filter(|(v, _)| !v.is_empty())?;
    let action = |key: &'static str, label: &'static str, id: &str, action: &'static str| {
        let id = id.to_owned();
        el().key(key).min_h(TARGET).min_w(TARGET).center().radius(style::BUTTON_RADIUS).role("button").label(label)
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
        let tag = el().w(18.0).h(18.0).center().radius(3.0).border(1.0, t.border_strong)
            .child(text(if queue { "Q" } else { "S" }).font(style::small(500.0)).color(t.muted));
        let mut message = row().key("pending-text").w_full().gap(8.0).center_y().child(tag)
            .child(text(i.label.clone()).font(style::list(500.0)).color(t.text).truncate().shrink().min_w(0.0));
        if *held { message = message.child(text("held").font(style::small(400.0)).color(t.muted)); }
        if editing { message = message.child(text("editing").font(style::small(500.0)).color(t.accent)); }
        let mut actions = row().key("pending-actions").w_full().ml(-12.0).gap(4.0).flex_wrap().center_y().child(word("Edit", &i.id, "edit"));
        if queue {
            actions = actions.child(mark("Move up", "Move up", &ic::ARROW_UP, &i.id, "up"))
                .child(mark("Move down", "Move down", &ic::ARROW_DOWN, &i.id, "down"))
                .child(word("Steer", &i.id, "steer"));
        } else {
            actions = actions.child(word("Interrupt", &i.id, "interrupt"));
        }
        actions = actions.child(mark("Remove", "Remove", &ic::X, &i.id, "remove"));
        let inner = col().w_full().pt(8.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border).child(message).child(actions);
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

/// The mark of running work: 3×3 dots at pitch 4.5 in a 14×14 box.
const DOTS: usize = 3;
const PITCH: f32 = 4.5;
const RADIUS: f32 = 1.5;
const SIDE: f32 = 14.0;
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

type Key = (u32, bool, bool);

/// The dot tables are built once per phase, theme floor and motion, and shared by every frame after.
pub fn dots(phase: u32, light: bool, moving: bool) -> &'static [DotCycleDot] {
    static TABLES: LazyLock<Mutex<HashMap<Key, &'static [DotCycleDot]>>> = LazyLock::new(Default::default);
    static CURVE: LazyLock<[&'static [(f32, f32)]; 2]> = LazyLock::new(|| [false, true].map(|light| {
        let stops: Vec<(f32, f32)> = (0..=SAMPLES).map(|k| {
            let u = k as f32 / SAMPLES as f32;
            (u, alpha(((-std::f32::consts::TAU * u).sin() + 1.0) / 2.0, light))
        }).collect();
        &*Box::leak(stops.into_boxed_slice())
    }));
    let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    tables.entry((phase, light, moving)).or_insert_with(|| {
        let phi = phase as f32 / PHASES as f32 * std::f32::consts::TAU;
        let first = SIDE / 2.0 - (DOTS - 1) as f32 * PITCH / 2.0;
        let mut out = Vec::with_capacity(DOTS * DOTS);
        for i in 0..DOTS {
            for j in 0..DOTS {
                let (a, b) = (i as f32, j as f32);
                let theta = 0.72 * a + 0.48 * b + 1.5 * hash(a, b) - SPEED * phi;
                let still = alpha((theta.sin() + 1.0) / 2.0, light);
                let turn = (theta / std::f32::consts::TAU).rem_euclid(1.0);
                out.push(DotCycleDot {
                    x: first + a * PITCH - RADIUS, y: first + b * PITCH - RADIUS, size: RADIUS * 2.0, radius: RADIUS, still,
                    cycle: moving.then(|| Cycle { period: std::f32::consts::TAU / SPEED, phase: turn, stops: CURVE[light as usize], still, fps: MATRIX_FPS }),
                });
            }
        }
        Box::leak(out.into_boxed_slice())
    })
}

/// One dot grid. The renderer animates it: no view rebuild, and none at all when `moving` is off or the
/// system reduces motion.
pub fn matrix(color: Color, id: &str, light: bool, moving: bool) -> El {
    el().size(SIDE, SIDE).pixel_snap(false).a11y_hidden()
        .dot_cycle(DotCycle { view: SIDE, color, fps: MATRIX_FPS, dots: dots(phase_of(id), light, moving), essential: false })
}
