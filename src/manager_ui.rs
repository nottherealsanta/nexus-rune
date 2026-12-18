//! The Manager's desktop surface (NSH's `ui/manager/stage.tsx` and `cards.tsx`): the header dropdown with
//! its caption, one card and typed field, plus the privacy notice. No timeline and no voice.

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, Markdown, TextInput};
use serde_json::Value;

use crate::app::State;
use crate::manager;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};


/// Braille dot bits, [row][column].
const BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
/// Vertical centre, amplitude, frequency, drift, phase, line width.
const WAVES: [(f32, f32, f32, f32, f32, f32); 3] = [
    (1.05, 0.95, 0.55, 1.0, 0.0, 1.0),
    (2.35, 0.80, 0.43, -0.8, 1.9, 1.0),
    (1.70, 0.55, 0.80, 1.3, 3.7, 0.5),
];

pub fn wave_speed(mode: manager::WaveMode) -> f32 {
    match mode {
        manager::WaveMode::Speaking => 5.2, manager::WaveMode::Listening => 3.4,
        manager::WaveMode::Thinking => 2.6, manager::WaveMode::Settling => 1.1, _ => 0.0,
    }
}

pub fn wave_brightness(mode: manager::WaveMode) -> f32 {
    match mode {
        manager::WaveMode::Speaking => 1.0, manager::WaveMode::Listening => 0.84,
        manager::WaveMode::Thinking => 0.68, manager::WaveMode::Muted => 0.55,
        manager::WaveMode::Still => 0.4, manager::WaveMode::Settling => 0.55,
    }
}

/// The lowest braille row (dots 7 and 8): the calm baseline the wave rests on when it is not moving.
pub const REST_CELL: char = '\u{28c0}';

pub fn braille_cell(t: f64, mode: manager::WaveMode, level: f32, index: usize) -> char {
    // A still wave has no motion to show; frozen phases would read as random glyphs. Rest on a flat line.
    if mode == manager::WaveMode::Still { return REST_CELL; }
    let time = t as f32 * wave_speed(mode);
    let lv = level.clamp(0.0, 1.0);
    let amp = match mode {
        manager::WaveMode::Listening | manager::WaveMode::Speaking => 0.12 + 0.88 * lv,
        manager::WaveMode::Muted => 0.0,
        _ => 0.78,
    };
    let mut bits = 0u8;
    for col in 0..2 {
        let dx = (index * 2 + col) as f32;
        for row in 0..4 {
            for (centre, a, freq, drift, phase, reach) in WAVES {
                let y = centre + a * amp * (dx * freq - time * drift + phase).sin();
                if (y - row as f32).abs() < 0.42 * reach { bits |= BITS[row][col]; break; }
            }
        }
    }
    char::from_u32(0x2800 + bits as u32).unwrap_or(' ')
}

pub fn braille_field(t: f64, mode: manager::WaveMode, level: f32, width: usize) -> String {
    (0..width).map(|i| braille_cell(t, mode, level, i)).collect()
}

/// The theme's `blue` role (agent.blue).
pub fn blue(t: &Tokens) -> rune::Color { t.agents[1] }

pub fn wave_color(mode: manager::WaveMode, t: &Tokens) -> rune::Color {
    match mode {
        manager::WaveMode::Listening => blue(t),
        manager::WaveMode::Speaking => t.violet,
        _ => t.muted,
    }
}

pub const DOT_COLS: usize = 27;
pub const DOT_ROWS: usize = 5;
pub const IDLE_DOTS: usize = 13;

/// Brightness of one dot in the header pill's LED grid (0 = unlit), symmetric around the centre row.
pub fn dot_brightness(t: f64, mode: manager::WaveMode, level: f32, col: usize, row: usize) -> f32 {
    let centre = (DOT_ROWS - 1) as f32 / 2.0;
    let d = (row as f32 - centre).abs();
    if matches!(mode, manager::WaveMode::Still | manager::WaveMode::Muted) {
        return if row == DOT_ROWS / 2 { 0.35 } else { 0.0 };
    }
    let time = t as f32 * wave_speed(mode);
    let lv = level.clamp(0.0, 1.0);
    let dx = col as f32 - (DOT_COLS - 1) as f32 / 2.0;
    let height = match mode {
        manager::WaveMode::Listening | manager::WaveMode::Speaking => {
            let ripple = 0.55 + 0.45 * (dx * 0.5 - time * 0.8).sin().abs();
            (0.12 + 0.88 * lv) * ripple
        }
        _ => 0.12 + 0.08 * ((time + dx * 0.3).sin() * 0.5 + 0.5),
    };
    if d > height * centre + 0.1 { return 0.0; }
    (0.35 + 0.65 * height) * (1.0 - (d / (centre + 1.0)) * 0.55)
}

/// The static faint wave the idle Manager control shows while the wake word is listening.
pub fn idle_dot_lit(col: usize, row: usize) -> bool {
    let centre = (DOT_ROWS - 1) as f32 / 2.0;
    let dx = col as f32 - (IDLE_DOTS - 1) as f32 / 2.0;
    let height = 0.3 + 0.7 * (dx * 0.55 + 0.4).sin().abs();
    ((row as f32 - centre).abs() <= height * centre + 0.1) && (row != 0 || col.is_multiple_of(2))
}

fn dot(t: &Tokens, color: rune::Color, brightness: f32, key: String) -> El {
    let fill = if brightness > 0.0 { color.alpha(brightness) } else { t.muted.alpha(0.18) };
    el().key(key).size(3.0, 3.0).radius(1.5).fill(fill)
}

/// The active call's pill waveform: a dense dot-grid, lit dots in the current speaker's colour.
pub fn dot_field(t: &Tokens, time: f64, mode: manager::WaveMode, level: f32) -> El {
    let color = wave_color(mode, t);
    let mut grid = row().key("manager-indicator-wave").gap(1.5).center_y();
    for c in 0..DOT_COLS {
        let mut column = col().gap(1.5).items_center();
        for r in 0..DOT_ROWS {
            let b = dot_brightness(time, mode, level, c, r);
            column = column.child(dot(t, color, b, format!("manager-dot-{c}-{r}")));
        }
        grid = grid.child(column);
    }
    grid
}

/// The idle wake-listening mark: a faint static dot wave in the Manager control.
pub fn idle_dot_field(t: &Tokens) -> El {
    let mut grid = row().key("manager-idle-wave").gap(1.5).center_y();
    for c in 0..IDLE_DOTS {
        let mut column = col().gap(1.5).items_center();
        for r in 0..DOT_ROWS {
            let b = if idle_dot_lit(c, r) { 0.42 } else { 0.0 };
            column = column.child(dot(t, t.muted, b, format!("manager-idle-dot-{c}-{r}")));
        }
        grid = grid.child(column);
    }
    grid
}

fn action(label: impl Into<String>, key: impl Into<String>, t: &Tokens) -> El {
    let label = label.into();
    el().key(key).h(28.0).px(10.0).center().radius(3.0).border(1.0, t.border).hover_fill(t.hover)
        .role("button").label(label.clone()).child(text(label).font(BASE).color(t.text))
}

fn session_row(s: &State, rowv: &Value, t: &Tokens) -> El {
    let n = rowv["n"].as_i64().unwrap_or_default();
    let handle = rowv["handle"].as_str().unwrap_or_default();
    let id = rowv["session_id"].as_str().unwrap_or_default();
    let (title, state) = s.model.sessions.get(id).map(|x| {
        let st = if s.model.attention(id) { "needs_you" } else if s.model.busy(id) { "running" } else { x.status.as_str() };
        (if x.title.trim().is_empty() { x.id.clone() } else { x.title.clone() }, st.to_owned())
    }).unwrap_or_else(|| (rowv["title"].as_str().unwrap_or(handle).to_owned(), rowv["state"].as_str().unwrap_or("idle").to_owned()));
    let glyph = match manager::column_of(&state) { "needs_you" => ("◆", t.warning), "running" => ("●", t.info), _ => ("·", t.muted) };
    el().key(format!("manager-row-{n}")).w_full().min_h(30.0).px(6.0).py(2.0).gap(8.0).items_start().radius(3.0).hover_fill(t.hover)
        .role("button").label(format!("{n} {handle}, {}", manager::state_word(&state)))
        .child(text(glyph.0).font(BASE).color(glyph.1))
        .child(col().grow(1.0).gap(1.0)
            .child(text(format!("{n} {handle}")).font(BASE_MED).color(t.text).truncate())
            .child(text(format!("{title} · {}", manager::state_word(&state))).font(META).color(t.muted).truncate()))
        .on_press(move |s: &mut State| manager::pick_row(s, n))
}

fn board(s: &State, card: &Value, t: &Tokens) -> El {
    let mut c = row().key("manager-board").w_full().gap(12.0).items_start();
    for (key, label) in [("needs_you", "Needs you"), ("running", "Running"), ("finished", "Finished")] {
        let mut colv = col().grow(1.0).min_w(0.0).gap(2.0).child(text(label).font(META).color(t.secondary));
        let rows = card["columns"][key].as_array().cloned().unwrap_or_default();
        if rows.is_empty() { colv = colv.child(text("—").font(META).color(t.muted)); }
        for r in &rows { colv = colv.child(session_row(s, r, t)); }
        if let Some(more) = card["more"][key].as_u64().filter(|n| *n > 0) { colv = colv.child(text(format!("and {more} more")).font(META).color(t.muted)); }
        c = c.child(colv);
    }
    c
}

fn approval(card: &Value, t: &Tokens) -> El {
    let detail = card["detail"].as_str().unwrap_or("");
    let lines = detail.lines().take(24).map(|line| {
        let color = if line.starts_with('+') && !line.starts_with("+++") { t.success }
            else if line.starts_with('-') && !line.starts_with("---") { t.error } else { t.text };
        text(if line.is_empty() { " ".into() } else { line.to_owned() }).font(MONO).color(color)
    });
    let mut c = col().w_full().gap(6.0).key("manager-approval")
        .child(text(card["handle"].as_str().unwrap_or("")).font(BASE_MED).color(t.text));
    let summary = card["summary"].as_str().unwrap_or("");
    if !summary.is_empty() && !detail.contains(summary) { c = c.child(text(summary.to_owned()).font(BASE).color(t.secondary).wrap()); }
    let mut body = col().key("manager-detail").w_full().gap(0.0).radius(3.0).fill(t.panel).px(10.0).py(6.0);
    for line in lines { body = body.child(line); }
    c = c.child(body);
    if card["clipped"] == true { c = c.child(text("… cut").font(META).color(t.muted)); }
    c
}

fn question(card: &Value, t: &Tokens) -> El {
    let mut c = col().w_full().gap(6.0).key("manager-question")
        .child(text(card["handle"].as_str().unwrap_or("")).font(BASE_MED).color(t.text))
        .child(text(card["question"].as_str().unwrap_or("")).font(BASE).color(t.text).wrap());
    for option in card["options"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        c = c.child(row().w_full().gap(6.0).radius(3.0).fill(t.panel).px(10.0).py(4.0)
            .child(text("·").font(BASE).color(t.muted))
            .child(text(option.to_owned()).font(BASE).color(t.text).wrap()));
    }
    c
}

fn markdown(s: &State, md: String, k: &Kit) -> El {
    crate::theme::flat_diagrams(Markdown::new(md), s.dark.unwrap_or(true)).style(crate::theme::prose(s.dark.unwrap_or(true)).clone()).selectable(true).wrap_code(true).build(k).w_full()
}

fn card_body(s: &State, card: &Value, k: &Kit, t: &Tokens) -> El {
    let ty = card["type"].as_str().unwrap_or("");
    let mut c = col().key("manager-card").w_full().gap(6.0)
        .child(text(manager::card_title(card)).font(BASE_MED).color(t.secondary));
    c = c.child(match ty {
        "board" => board(s, card, t),
        "sessions" => {
            let mut list = col().key("manager-sessions").w_full().gap(1.0);
            for r in card["rows"].as_array().into_iter().flatten() { list = list.child(session_row(s, r, t)); }
            if let Some(more) = card["more"].as_u64().filter(|n| *n > 0) { list = list.child(text(format!("and {more} more")).font(META).color(t.muted)); }
            list
        }
        "approval" => approval(card, t),
        "question" => question(card, t),
        "diagram" => {
            let src = card["source"].as_str().unwrap_or("");
            let mut body = col().key("manager-diagram").w_full().gap(4.0).child(markdown(s, format!("```mermaid\n{src}\n```"), k));
            if card["clipped"] == true { body = body.child(text("… cut").font(META).color(t.muted)); }
            body
        }
        "excerpt" => {
            let mut body = col().key("manager-excerpt").w_full().gap(4.0)
                .child(text(format!("From {}", card["handle"].as_str().unwrap_or(""))).font(META).color(t.muted))
                .child(markdown(s, card["markdown"].as_str().unwrap_or("").to_owned(), k));
            if card["clipped"] == true { body = body.child(text("… cut").font(META).color(t.muted)); }
            body
        }
        "note" => {
            let mut body = col().key("manager-note").w_full().gap(4.0).child(markdown(s, card["markdown"].as_str().unwrap_or("").to_owned(), k));
            if card["clipped"] == true { body = body.child(text("… cut").font(META).color(t.muted)); }
            body
        }
        _ => text("Unsupported card.").font(BASE).color(t.muted),
    });
    c
}

pub(crate) fn caption(s: &State) -> (String, bool) {
    if let Some(e) = &s.manager_ui.error { return (e.clone(), false); }
    if s.manager_ui.lfm.loading { return (crate::lfm::LOADING.into(), false); }
    if s.manager_ui.voice_connecting || s.manager_ui.busy { return ("Connecting…".into(), false); }
    if let Some(n) = &s.manager_ui.notice { return (n.clone(), false); }
    if s.manager_ui.sending { return ("Sending…".into(), false); }
    if s.manager_ui.mic == crate::manager::Mic::Transcribing { return ("Transcribing…".into(), false); }
    if manager::voice_live(s) && s.manager_ui.muted { return ("Muted".into(), false); }
    if manager::voice_live(s) && s.manager_ui.speaking { return ("Speaking".into(), false); }
    if s.manager_ui.listening { return ("Listening".into(), false); }
    if !s.manager_ui.caption.is_empty() { return (s.manager_ui.caption.clone(), s.manager_ui.caption_user); }
    match s.manager_ui.phase.as_str() { "thinking" => ("Thinking".into(), false), "replying" => ("Speaking".into(), false), _ => ("Ready".into(), false) }
}

pub fn stage(s: &State, k: &Kit, t: &Tokens, win: (f32, f32), layer: &mut Vec<El>) {
    if let Some(consent) = &s.manager_ui.consent {
        let buttons = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", rune_kit::ButtonVariant::Ghost)
                .on_press(|s: &mut State| manager::consent_answer(s, false)).build(k).key("manager-consent-cancel"),
            crate::dialog_footer::button("Accept", rune_kit::ButtonVariant::Contrast)
                .on_press(|s: &mut State| manager::consent_answer(s, true)).build(k).key("manager-consent-accept"),
        ]);
        Dialog::new("manager-consent", "Privacy").open(true).width(560.0).fit()
            .on_close(|s: &mut State| manager::consent_answer(s, false))
            .child(col().w_full().px(16.0).gap(10.0)
                .child(text(consent["notice"].as_str().unwrap_or("").to_owned()).font(BASE).color(t.secondary).wrap().selectable(true))
                .child(text("enter accept · esc cancel").font(META).color(t.muted)))
            .footer(buttons)
            .build(k, layer);
    }
    menu(s, t, win, layer);
    if !s.manager_ui.open { return; }
    let width = 560.0_f32.min(win.0 - 24.0);
    let top = 52.0_f32;
    let max_h = (win.1 - top - 16.0).max(200.0);
    // NSH's backdrop leaves the measured header indicator undimmed; the indicator's right-hand slot is
    // 100 px before the 32 px sidebar toggle (the header's right group ends at the window edge).
    let hole_x = (win.0 - 190.0).max(0.0);
    let (top, header) = (52.0_f32, 48.0_f32);
    layer.push(el().key("manager-backdrop").pin(Some(0.0), Some(header), Some(0.0), Some(0.0))
        .fill(rune::Color::BLACK.alpha(0.4)).on_press(|s: &mut State| manager::close(s)));
    layer.push(el().key("manager-backdrop-header").pin(Some(0.0), Some(0.0), None, Some(win.1 - header))
        .w(hole_x).fill(rune::Color::BLACK.alpha(0.4)).on_press(|s: &mut State| manager::close(s)));
    layer.push(el().key("manager-backdrop-header-right").pin(Some(hole_x + 142.0), Some(0.0), Some(0.0), Some(win.1 - header))
        .fill(rune::Color::BLACK.alpha(0.4)).on_press(|s: &mut State| manager::close(s)));
    let (cap, dim) = caption(s);
    // The header indicator stays above the scrim (NSH cuts the backdrop around it), so its wave is
    // full strength: a left click ends the call, as on the header control itself.
    let mode = manager::current_wave(s);
    let indicator = el().key("manager-indicator-overlay").absolute(hole_x, 10.0).w(142.0).h(28.0).radius(14.0)
        .center().role("button").label(if manager::call_active(s) { "End Manager call".to_owned() } else { "Manager".to_owned() })
        .on_press(|s: &mut State| manager::header_press(s))
        .child(dot_field(t, s.manager_ui.wave_t, mode, manager::wave_level(s)));
    layer.push(indicator);

    let mut body = col().w_full().gap(8.0)
        .child(text("Manager").font(BASE_MED).color(t.text).key("manager-title"))
        .child(text(cap).font(BASE).color(if dim { t.secondary } else { t.text }).wrap().selectable(true).key("manager-caption"));
    if let Some(card) = &s.manager_ui.card {
        body = body.child(card_body(s, card, k, t));
    }
    body = body.child(text(if s.manager_ui.call.is_some() || manager::voice_live(s) { "enter send · esc close" } else { "enter starts the call · esc close" })
        .font(META).color(t.muted).key("manager-hints"));
    let field = TextInput::new(&s.manager_ui.field).plain().placeholder("Tell the Manager…").label("Tell the Manager").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.manager_ui.field)
        .on_focus_change(|s: &mut State, focused, _| s.manager_ui.field_focused = focused)
        .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            if s.manager_ui.listening && ev.key == rune::Key::Text(" ".into()) {
                crate::manager::send_listening(s);
                return true;
            }
            crate::commands::dispatch_context_key(s, "manager.field", ev, tx)
        })
        .build(k).key("manager-field").autofocus().w_full();
    let connected = manager::voice_connected(s) || s.manager_ui.voice_connecting;
    let mut voice = row().w_full().gap(6.0).center_y()
        .child(action(if connected { "Disconnect" } else { "Connect" }, "manager-voice-connect", t)
            .on_press(|s: &mut State| manager::toggle_audio(s)))
        .child(action(if s.manager_ui.muted { "Unmute" } else { "Mute" }, "manager-voice-mute", t)
            .opacity(if manager::voice_live(s) { 1.0 } else { 0.45 })
            .on_press(|s: &mut State| manager::toggle_mute(s)));
    if manager::voice_live(s) {
        voice = voice.child(text(if s.manager_ui.muted { "Microphone muted" } else { "Voice connected" }).font(META).color(t.muted).key("manager-voice-state"));
    } else if s.manager_ui.mic != crate::manager::Mic::Off {
        let state = if s.manager_ui.mic == crate::manager::Mic::Transcribing { "Transcribing…" }
            else if s.manager_ui.sending { "Sending…" } else { "Listening" };
        voice = voice.child(text(state).font(META).color(t.muted).key("manager-voice-state"));
    }
    let mut buttons = row().w_full().gap(6.0).center_y();
    if s.manager_ui.card.is_some() {
        buttons = buttons.child(action("Dismiss card", "manager-card-dismiss", t).on_press(|s: &mut State| manager::dismiss_card(s)));
    }
    buttons = buttons.child(el().grow(1.0))
        .child(action("Open Manager session", "manager-open-session", t).on_press_tx(|s: &mut State, tx: &mut Tx| { crate::manager::command(s, "manager.open_session", tx); }));
    let all_sessions = row().w_full().center_y().child(el().grow(1.0))
        .child(action("View all sessions", "manager-all-sessions", t).on_press_tx(|s: &mut State, tx: &mut Tx| { crate::manager::command(s, "manager.all_sessions", tx); }));
    let scroll = s.manager_ui.details_scroll.clone();
    let panel = col().key("manager-dropdown").w(width).absolute(win.0 - width - 12.0, top).max_h(max_h)
        .padding(14.0).gap(8.0).radius(6.0).fill(t.raised).border(1.0, t.border_strong)
        .focusable(true).on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            // Space is the listening context's other send key (the manifest keeps Enter; clients add Space).
            if s.manager_ui.listening && ev.key == rune::Key::Text(" ".into()) {
                crate::manager::send_listening(s);
                return true;
            }
            crate::commands::dispatch_context_key(s, "manager.focused", ev, tx)
                || crate::commands::dispatch_context_key(s, "manager.card", ev, tx)
                || crate::commands::dispatch_context_key(s, "manager.listening", ev, tx)
        })
        .child(col().key("manager-details").w_full().max_h((max_h - 190.0).max(80.0)).scroll(ScrollSpec::default())
            .on_scroll_offset(move |p| scroll.set((p.offset[1], p.max[1]))).child(body))
        .child(field)
        .child(voice)
        .child(buttons)
        .child(all_sessions);
    layer.push(panel);
}

/// The header Manager control's small menu: Wake word on/off, the full dropdown, and all sessions.
pub fn menu(s: &State, t: &Tokens, win: (f32, f32), layer: &mut Vec<El>) {
    if !s.manager_ui.menu_open { return; }
    let width = 220.0_f32;
    let height = 3.0 * 29.0 + 16.0;
    let (x, y) = match s.manager_ui.menu_at {
        Some((px, py)) => (px.min(win.0 - width - 8.0).max(8.0), py.min(win.1 - height - 8.0).max(8.0)),
        None => ((win.0 - width - 56.0).max(8.0), 44.0_f32),
    };
    let wake = if s.wake.settings.enabled() { "Wake word: On" } else { "Wake word: Off" };
    let item = |key: &'static str, label: String| {
        el().key(key).w_full().h(28.0).px(8.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
            .label(label.clone()).child(text(label).font(BASE).color(t.text))
    };
    let list = col().key("manager-menu").padding(8.0).gap(1.0).radius(6.0).fill(t.raised).border(1.0, t.border)
        .child(item("manager-menu-wake", wake.to_owned()).on_press(|s: &mut State| manager::toggle_wake(s)))
        .child(item("manager-menu-open", "Open Manager panel".to_owned()).on_press(|s: &mut State| manager::toggle(s)))
        .child(item("manager-menu-all-sessions", "View all sessions".to_owned())
            .on_press_tx(|s: &mut State, tx: &mut Tx| { manager::close_menu(s); manager::command(s, "manager.all_sessions", tx); }));
    layer.push(el().key("manager-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| manager::close_menu(s))
        .on_secondary_press(|s: &mut State, _, _| manager::close_menu(s))
        .child(list.w(width).absolute(x, y)));
}

/// `manager.context`: NSH's read-only, scrollable debug modal above the call stage.
pub fn context_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(context) = &s.manager_ui.context else { return };
    let footer = crate::dialog_footer::hint(t, "esc close");
    Dialog::new("manager-context", context.title.clone()).open(true).width(720.0).height(600.0)
        .on_close(|s: &mut State| s.manager_ui.context = None)
        .child(col().w_full().px(16.0).pb(8.0).gap(8.0)
            .child(col().key("manager-context-scroll").w_full().max_h(500.0).scroll(ScrollSpec::default())
                .child(text(context.text.clone()).font(MONO).color(t.secondary).wrap().selectable(true).key("manager-context-text"))))
        .footer(footer)
        .build(k, layer);
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_braille_field_has_ten_cells_and_changes_with_the_mode() {
        let field = braille_field(1.2, manager::WaveMode::Thinking, 0.5, 10);
        assert_eq!(field.chars().count(), 10);
        assert!(field.chars().all(|c| ('\u{2800}'..='\u{28ff}').contains(&c)));
        assert_ne!(field, braille_field(1.2, manager::WaveMode::Muted, 0.5, 10));
        assert_eq!(wave_speed(manager::WaveMode::Still), 0.0);
        assert_eq!(wave_brightness(manager::WaveMode::Speaking), 1.0);
        assert_eq!(wave_brightness(manager::WaveMode::Still), 0.4);
    }

    #[test]
    fn the_wave_is_blue_for_the_user_and_violet_for_the_manager() {
        let t = crate::theme::tokens(false);
        assert_eq!(wave_color(manager::WaveMode::Listening, t), blue(t));
        assert_eq!(wave_color(manager::WaveMode::Speaking, t), t.violet);
        assert_ne!(wave_color(manager::WaveMode::Listening, t), wave_color(manager::WaveMode::Speaking, t));
        assert_eq!(wave_color(manager::WaveMode::Thinking, t), t.muted);
    }

    #[test]
    fn the_dot_field_is_symmetric_around_the_centre_and_breathes_when_quiet() {
        for col in 0..DOT_COLS {
            for row in 0..DOT_ROWS {
                let mirror = DOT_ROWS - 1 - row;
                for mode in [manager::WaveMode::Listening, manager::WaveMode::Speaking, manager::WaveMode::Thinking] {
                    let a = dot_brightness(1.5, mode, 0.8, col, row);
                    let b = dot_brightness(1.5, mode, 0.8, col, mirror);
                    assert!((a - b).abs() < 1e-6, "row {row} mirrors {mirror} in {mode:?}");
                }
            }
        }
        let centre = dot_brightness(1.5, manager::WaveMode::Listening, 0.8, 13, DOT_ROWS / 2);
        assert!(centre > 0.0 && centre <= 1.0);
        assert!(dot_brightness(1.5, manager::WaveMode::Listening, 0.8, 13, 0) <= centre, "brightest at the centre");
        assert!((dot_brightness(0.0, manager::WaveMode::Thinking, 0.0, 13, DOT_ROWS / 2)
            - dot_brightness(2.0, manager::WaveMode::Thinking, 0.0, 13, DOT_ROWS / 2)).abs() > 1e-4, "quiet wave breathes");
        assert!(idle_dot_lit(6, DOT_ROWS / 2));
    }

    #[test]
    fn a_still_wave_rests_on_the_flat_baseline() {
        let rest: String = std::iter::repeat_n(REST_CELL, 10).collect();
        assert_eq!(braille_field(0.0, manager::WaveMode::Still, 0.5, 10), rest);
        assert_eq!(braille_field(12.7, manager::WaveMode::Still, 1.0, 10), rest);
        assert!(rest.chars().all(|c| ('\u{2800}'..='\u{28ff}').contains(&c)));
    }
}
