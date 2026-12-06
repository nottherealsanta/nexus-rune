//! The launch splash (`nexus-nsh/src/ui/splash.tsx`, the TUI's `splash.rs`): the `_/` mark and,
//! after five quiet seconds, one "Starting Nexus Core…" line. It clears at the first snapshot or
//! when Core is known to be unreachable, so it never covers an error banner or the Connect screen.

use rune::{El, TextStyle, col, text};

use crate::app::State;
use crate::model::Conn;
use crate::theme::Tokens;

const LOGO: [&str; 5] = [
    "    _/      _/",
    "   _/_/    _/",
    "  _/  _/  _/",
    " _/    _/_/",
    "_/      _/",
];
const MONO: TextStyle = TextStyle::new(15.0, 500.0).lh(20.0).mono();
const LINE: TextStyle = TextStyle::new(13.0, 400.0).lh(20.0).mono();
const SLOW_SECS: f64 = 5.0;

pub struct Splash {
    pub started: f64,
    pub done: bool,
}

impl Default for Splash {
    fn default() -> Self { Self { started: crate::fmt::now(), done: false } }
}

/// Track readiness: the first snapshot, a live stream or a known failure ends the splash.
pub fn poll(s: &mut State) -> bool {
    if s.splash.done { return false; }
    let done = s.model.generation.is_some() || s.conn != Conn::Connecting;
    if done { s.splash.done = true; }
    done
}

pub fn view(s: &State, t: &Tokens, w: f32, h: f32) -> Option<El> {
    if s.splash.done { return None; }
    let waited = crate::fmt::now() - s.splash.started;
    let line = if waited >= SLOW_SECS { "Starting Nexus Core…" } else { "" };
    let mut logo = col().items_center();
    for row in LOGO { logo = logo.child(text(row).font(MONO).color(t.muted)); }
    Some(col().key("splash").absolute(0.0, 0.0).w(w).h(h).fill(t.canvas).items_center().justify_center()
        .gap(24.0)
        .child(col().items_center().role("img").label("Starting Nexus Core").child(logo))
        .child(text(line).font(LINE).color(t.muted).key("splash-slow")))
}

// Keep the view helper exercised on every target (the module is compiled for wasm too).
#[allow(dead_code)]
fn _keep(_: &El) {}
