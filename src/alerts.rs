//! Alerts, ported from `nexus-nsh/src/ui/alerts.tsx` and `nexus-tui/src/ui.rs` (`Alerts`): the
//! transient toast stack (three at a time, `+N more`), the notification history the drawer lists,
//! the full-text detail modal, and the banner strip for connection and Core-state notices.
//!
//! One placeholder string (`State::notice`) remains the error channel older code writes; `poll`
//! flushes it into the stack with a level guessed from its wording, so every notice is a toast.

use std::collections::HashSet;

use rune::{El, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit};
use serde_json::Value;

use crate::app::State;
use crate::model::Conn;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level { Success, Info, Warning, Error, Loading }

impl Level {
    pub fn glyph(self) -> &'static str {
        match self { Level::Success => "✓", Level::Info => "i", Level::Warning => "!", Level::Error => "✕", Level::Loading => "◌" }
    }
    pub fn word(self) -> &'static str {
        match self { Level::Success => "success", Level::Info => "info", Level::Warning => "warning", Level::Error => "error", Level::Loading => "loading" }
    }
    pub fn color(self, t: &Tokens) -> rune::Color {
        match self { Level::Success => t.success, Level::Info => t.info, Level::Warning => t.warning, Level::Error => t.error, Level::Loading => t.muted }
    }
    fn rank(self) -> u8 {
        match self { Level::Error => 3, Level::Warning => 2, Level::Info | Level::Success => 1, Level::Loading => 0 }
    }
}

/// One toast (and the same record in the history).
#[derive(Clone, Debug)]
pub struct Toast {
    pub id: u64,
    pub level: Level,
    pub text: String,
    /// Wall clock (seconds) when Core said it, for the detail modal's timestamp.
    pub at: f64,
    /// The session an automation's notification came from, for "Go to session".
    pub session: Option<String>,
    /// When it first became visible (queued toasts start their timer then).
    pub born: f64,
    /// How many times the same notice arrived (shown as `×N`).
    pub count: u32,
    /// Unread in the drawer; the header badge counts these.
    pub read: bool,
    /// Carries an action or reports a blocked state: stays until handled or dismissed.
    pub sticky: bool,
    /// Came through `State::notice` with wording that is not known good news: the phone shows it, since it may
    /// be a failure (many are Core's raw errors).
    pub doubtful: bool,
}

pub const CORE_UPDATE_TITLE: &str = "Nexus Core update ready";
pub const CORE_UPDATE_BODY: &str = "Nexus Core is running older code than is on disk. Restart Core to load it; running turns are interrupted and are not resumed automatically.";
pub const CORE_UPDATE_ACTION: &str = "Restart Core";
pub const APP_UPDATE_TITLE: &str = "New Rune build ready";
pub const APP_UPDATE_BODY: &str = "This window runs an older build of Rune than is on disk. Quit and reopen Rune to use the new one. Core and running sessions continue.";
const APP_STALE: &str = "app-stale";

#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExeStamp {
    modified: std::time::SystemTime,
    size: u64,
}

#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
fn exe_stamp(path: &std::path::Path) -> Option<ExeStamp> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some(ExeStamp { modified, size: meta.len() })
}

/// The executable on disk changed from the one this window started from (desktop native only).
#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
#[derive(Debug)]
struct AppStale {
    path: Option<std::path::PathBuf>,
    base: Option<ExeStamp>,
    pending: Option<ExeStamp>,
    confirmed: Option<ExeStamp>,
    dismissed: Option<ExeStamp>,
}

#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
impl AppStale {
    fn new() -> Self {
        let path = std::env::current_exe().ok().map(|p| std::fs::canonicalize(&p).unwrap_or(p));
        Self::at(path)
    }

    fn at(path: Option<std::path::PathBuf>) -> Self {
        let base = path.as_deref().and_then(exe_stamp);
        Self { path, base, pending: None, confirmed: None, dismissed: None }
    }

    fn check(&mut self) {
        let seen = self.path.as_deref().and_then(exe_stamp);
        self.observe(seen);
    }

    fn observe(&mut self, seen: Option<ExeStamp>) {
        let Some(base) = self.base else { return };
        let Some(seen) = seen else {
            self.pending = None;
            self.confirmed = None;
            return;
        };
        if seen == base {
            self.pending = None;
            self.confirmed = None;
            return;
        }
        if self.pending == Some(seen) {
            self.confirmed = Some(seen);
        } else {
            self.pending = Some(seen);
        }
    }

    fn stale(&self) -> bool {
        self.confirmed.is_some_and(|stamp| self.dismissed != Some(stamp))
    }

    fn dismiss(&mut self) {
        if let Some(stamp) = self.confirmed {
            self.dismissed = Some(stamp);
        }
    }
}

/// A banner: connection state, API compatibility, a resync, stale Core code, or other waits.
#[derive(Clone, Debug)]
pub struct Banner {
    pub key: String,
    pub level: Level,
    pub loading: bool,
    pub text: String,
    pub sub: String,
    pub actions: Vec<(&'static str, &'static str, &'static str)>,
    pub dismissible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compat { Compatible, Unreported, NewerMinor { major: u64, minor: u64 }, Incompatible { major: u64, minor: u64, client_older: bool } }

/// A `/continue` or prompt start waiting for Core's acknowledgement (NSH's `pendingTurns`).
#[derive(Clone, Debug)]
pub struct PendingTurn {
    pub started: f64,
    /// Waiting for a connection; Esc cancels it.
    pub queued: bool,
    /// Core answered 202.
    pub accepted: bool,
    /// `session.status busy` arrived.
    pub busy_seen: bool,
}

/// Toasts drawn at once; the rest queue behind `+N more`.
pub const SHOWN: usize = 3;
const QUEUE: usize = 20;
/// NSH keeps the newest hundred.
const HISTORY: usize = 100;
/// An identical notice within this many seconds refreshes the earlier one.
const DEDUP_SECS: f64 = 10.0;

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

pub struct Alerts {
    pub toasts: Vec<Toast>,
    /// Newest first; the notifications drawer lists these.
    pub history: Vec<Toast>,
    pub detail: Option<Toast>,
    pub dismissed: HashSet<String>,
    /// Core's `/api/info` says the code on disk differs from the running daemon.
    pub stale: bool,
    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    app_stale: AppStale,
    pub pid: Option<i64>,
    pub compat: Compat,
    /// The last failure was because no daemon was found (not merely unreachable).
    pub no_daemon: bool,
    /// The last failure was a 401/token failure.
    pub auth_failed: bool,
    /// Banners derived from Core state (`daemon_restarted`, `resynced`), by key.
    pub state_banners: Vec<Banner>,
    /// Core's low or critical disk space.
    pub disk: Option<crate::status::Disk>,
    pub folders: Option<crate::status::Folders>,
    /// The web client has a newer build downloaded and ready for a reload.
    pub update_ready: bool,
    pub info_at: f64,
    next: u64,
}

impl Default for Alerts {
    fn default() -> Self {
        Self {
            toasts: Vec::new(), history: Vec::new(), detail: None, dismissed: HashSet::new(),
            stale: false,
            #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
            app_stale: AppStale::new(),
            pid: None, compat: Compat::Unreported, no_daemon: false, auth_failed: false,
            state_banners: Vec::new(), disk: None, folders: None, update_ready: false, info_at: 0.0, next: 0,
        }
    }
}

impl Alerts {
    pub fn push(&mut self, level: Level, text: impl Into<String>, session: Option<String>, now: f64) -> u64 {
        self.push_with(level, text, session, now, false)
    }

    /// A notice that blocks something or carries an action: no timed expiry.
    pub fn push_sticky(&mut self, level: Level, text: impl Into<String>, now: f64) -> u64 {
        self.push_with(level, text, None, now, true)
    }

    fn push_with(&mut self, level: Level, text: impl Into<String>, session: Option<String>, now: f64, sticky: bool) -> u64 {
        let text = text.into();
        let norm = normalize(&text);
        let same = |t: &Toast| t.level == level && t.session == session && normalize(&t.text) == norm;
        let visible = self.toasts.iter().position(|t| same(t));
        let recent = self.history.iter().position(|t| same(t) && (now - t.at < DEDUP_SECS || self.toasts.iter().any(|v| v.id == t.id)));
        if let Some(h) = recent.or_else(|| visible.and_then(|v| self.history.iter().position(|t| t.id == self.toasts[v].id))) {
            let mut entry = self.history.remove(h);
            entry.count += 1;
            entry.at = now;
            entry.read = false;
            entry.sticky |= sticky;
            let id = entry.id;
            if let Some(t) = self.toasts.iter_mut().find(|t| t.id == id) {
                t.count = entry.count; t.at = now; t.born = now; t.sticky |= sticky;
            }
            self.history.insert(0, entry);
            return id;
        }
        self.next += 1;
        let id = self.next;
        let toast = Toast { id, level, text, at: now, session, born: now, count: 1, read: false, sticky, doubtful: false };
        self.history.insert(0, toast.clone());
        self.history.truncate(HISTORY);
        self.toasts.push(toast);
        while self.toasts.len() > QUEUE { self.toasts.remove(0); }
        id
    }

    pub fn toast(&mut self, level: Level, text: impl Into<String>, now: f64) -> u64 { self.push(level, text, None, now) }

    pub fn dismiss(&mut self, id: u64) { self.toasts.retain(|t| t.id != id); }

    pub fn open(&mut self, id: u64) {
        let toast = self.history.iter().find(|t| t.id == id).or_else(|| self.toasts.iter().find(|t| t.id == id)).cloned();
        if let Some(t) = toast { self.detail = Some(t); self.dismiss(id); }
    }

    pub fn mark_all_read(&mut self) { self.history.iter_mut().for_each(|n| n.read = true); }

    pub fn unread(&self) -> usize { self.history.iter().filter(|n| !n.read).count() }

    /// Drop toasts whose text is (or starts with) `text`, for a state that was cleared elsewhere.
    pub fn clear_text(&mut self, text: &str) {
        self.toasts.retain(|t| !t.text.starts_with(text));
        self.history.retain(|t| !t.text.starts_with(text));
    }

    pub fn lifetime(level: Level) -> f64 { if level == Level::Error { 8.0 } else { 4.0 } }

    /// Drop expired toasts, except one the pointer holds; queued toasts start their timer when drawn.
    pub fn expire(&mut self, now: f64, held: Option<u64>) {
        for t in self.toasts.iter_mut().skip(SHOWN) { t.born = now; }
        let keep = |t: &Toast| t.sticky || held == Some(t.id) || now - t.born < Self::lifetime(t.level);
        self.toasts.retain(|t| keep(t));
    }

    fn state_banner(&mut self, banner: Banner) {
        self.state_banners.retain(|b| b.key != banner.key);
        self.state_banners.push(banner);
    }

    pub fn daemon_restarted(&mut self) {
        self.state_banner(Banner {
            key: "b-daemon_restarted".into(), level: Level::Warning, loading: false,
            text: "Core restarted: state was resynced".into(),
            sub: "Turns that were running show as interrupted.".into(), actions: Vec::new(), dismissible: true,
        });
    }

    pub fn resynced(&mut self, why: &str) {
        self.state_banner(Banner {
            key: "b-resynced".into(), level: Level::Info, loading: false,
            text: "Resynced with Core".into(), sub: why.to_owned(), actions: Vec::new(), dismissible: true,
        });
    }

    pub fn hide_banner(&mut self, key: &str) {
        #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
        if key == APP_STALE {
            self.app_stale.dismiss();
            return;
        }
        self.dismissed.insert(key.to_owned());
    }

    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    fn app_stale_banner(&self, phone: bool) -> bool {
        self.app_stale.stale() && !phone
    }
}

/// Route the legacy single `notice` string into the stack (its level read from the wording).
pub fn flush_notice(s: &mut State) {
    let Some(msg) = s.notice.take() else { return };
    let lower = msg.to_ascii_lowercase();
    let level = if lower.contains("refreshed") { Level::Success }
        else if lower.contains("failed") || lower.contains("could not") || lower.contains("not sent")
            || lower.contains("error") || lower.contains("unreachable") || lower.contains("microphone")
            || lower.starts_with("usage:") { Level::Error }
        else { Level::Info };
    let doubtful = level == Level::Info && !good_news(&lower);
    let id = s.alerts.toast(level, msg, crate::fmt::now());
    if let Some(t) = s.alerts.toasts.iter_mut().find(|t| t.id == id) { t.doubtful = doubtful; }
}

/// Notices that only confirm what the user just did or say how to go on. Anything else may be a failure.
fn good_news(lower: &str) -> bool {
    const STARTS: [&str; 18] = ["copied", "saved", "opened", "revealed", "showed", "duplicated", "moved", "added", "removed", "renamed",
        "archived", "unarchived", "deleted", "connected", "scheduled", "restarting", "starting", "editing a pending input"];
    STARTS.iter().any(|s| lower.starts_with(s))
}

// ---------------------------------------------------------------------------------------- banners

/// `Disconnected from Core · reconnecting in N s` data from the sync reason string.
fn reconnecting(reason: &str) -> Option<(usize, f64, String)> {
    let rest = reason.strip_prefix("reconnecting:")?;
    let attempt = rest.split("attempt ").nth(1)?.split_whitespace().next()?.parse().ok()?;
    let seconds = rest.split(" in ").nth(1)?.split('s').next()?.parse().ok()?;
    let why = rest.split_once('(').map(|(_, w)| w.trim_end_matches(')').to_owned()).unwrap_or_default();
    Some((attempt, seconds, why))
}

/// Other sessions with a waiting approval or question outside the selected tree.
fn waiting_elsewhere(s: &State) -> Vec<String> {
    let m = &s.model;
    let selected = m.selected();
    let mut ids: Vec<String> = m.approvals.values().map(|a| a.session_id.clone())
        .chain(m.questions.values().map(|q| q.session_id.clone()))
        .filter(|id| selected.is_none_or(|sel| !m.in_tree(id, sel)))
        .collect();
    ids.sort();
    ids.dedup();
    ids.sort_by(|a, b| {
        let at = |id: &str| s.model.sessions.get(id).map_or(0.0, |x| x.updated);
        at(b).total_cmp(&at(a)).then(a.cmp(b))
    });
    ids
}



/// Every banner that applies now, most severe first (NSH's `currentAlerts`).
pub fn banners(s: &State) -> Vec<Banner> {
    let mut out = Vec::new();
    match &s.conn {
        Conn::Connecting => out.push(Banner {
            key: "conn".into(), level: Level::Loading, loading: true, text: if s.saved_list.showing { "Updating…" } else { "Connecting to Nexus Core…" }.into(),
            sub: String::new(), actions: Vec::new(), dismissible: false,
        }),
        Conn::Offline(reason) if reason.starts_with("reconnecting:") => {
            if let Some((_, secs, why)) = reconnecting(reason) {
                let wait = if secs >= 1.0 { format!(" in {} s", secs.ceil() as u64) } else { "…".into() };
                out.push(Banner {
                    key: "conn".into(), level: Level::Warning, loading: false,
                    text: format!("Disconnected from Core · reconnecting{wait}"),
                    sub: format!("{why}. The view is read-only until Core is back."),
                    actions: vec![("Retry now", "app.reconnect", "banner-retry")], dismissible: false,
                });
            }
        }
        Conn::Offline(reason) => {
            let (text, sub, actions) = if s.alerts.no_daemon {
                ("Nexus Core is not running".to_owned(),
                 "Start it with `nexus daemon start` (or the button), then this view resyncs by itself.".to_owned(),
                 vec![("Start Core", "app.start_daemon", "banner-start-core"), ("Retry now", "app.reconnect", "banner-retry")])
            } else if s.alerts.auth_failed {
                #[cfg(target_arch = "wasm32")]
                let sub = format!("{reason}. The host re-reads daemon.json on every request; check NEXUS10_HOME of the host process.");
                #[cfg(not(target_arch = "wasm32"))]
                let sub = format!("{reason}. This Core requires a token: start it with NEXUS_HOST=0.0.0.0 so a native app connects without one, or check the address on the Core button.");
                ("Authentication with Core failed".to_owned(), sub,
                 vec![("Retry now", "app.reconnect", "banner-retry")])
            } else {
                ("Nexus Core is not reachable".to_owned(), format!("{reason}. Still retrying; the view is read-only."),
                 vec![("Retry now", "app.reconnect", "banner-retry")])
            };
            out.push(Banner { key: "conn".into(), level: Level::Error, loading: false, text, sub, actions, dismissible: false });
        }
        Conn::Live | Conn::Incompatible { .. } => {}
    }
    match s.alerts.compat {
        Compat::Unreported => out.push(Banner {
            key: "b-api_unreported".into(), level: Level::Info, loading: false,
            text: "Core does not report an API version".into(), sub: "Compatibility cannot be checked.".into(),
            actions: Vec::new(), dismissible: true,
        }),
        Compat::NewerMinor { major, minor } => out.push(Banner {
            key: "b-newer_core".into(), level: Level::Warning, loading: false,
            text: format!("Core has a newer API ({major}.{minor}) than this client"),
            sub: "Some features may be missing. Update the client.".into(), actions: Vec::new(), dismissible: true,
        }),
        Compat::Compatible | Compat::Incompatible { .. } => {}
    }
    out.extend(crate::status::disk_banner(s));
    out.extend(s.alerts.state_banners.iter().cloned());
    if s.alerts.stale && s.conn == Conn::Live && !s.is_phone() {
        out.push(Banner {
            key: "core-stale".into(), level: Level::Warning, loading: false,
            text: CORE_UPDATE_TITLE.into(), sub: CORE_UPDATE_BODY.into(),
            actions: vec![(CORE_UPDATE_ACTION, "app.restart_core", "banner-restart")], dismissible: false,
        });
    }
    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    if s.alerts.app_stale_banner(s.is_phone()) {
        out.push(Banner {
            key: APP_STALE.into(), level: Level::Warning, loading: false,
            text: APP_UPDATE_TITLE.into(), sub: APP_UPDATE_BODY.into(),
            actions: Vec::new(), dismissible: true,
        });
    }
    let others = waiting_elsewhere(s);
    if !others.is_empty() {
        out.push(Banner {
            key: "other-waits".into(), level: Level::Info, loading: false,
            text: format!("{} other session{} waiting for input", others.len(), if others.len() == 1 { "" } else { "s" }),
            sub: String::new(), actions: vec![("go", "waiting.go_to", "banner-waits")], dismissible: false,
        });
    }
    if s.alerts.update_ready {
        // The phone shows no notices for a refused Reload, so the line itself says what holds it.
        let text = if s.is_phone() && unsent(s) { "Update ready · send drafts first" } else { "Update ready" };
        out.push(Banner {
            key: UPDATE_READY.into(), level: Level::Info, loading: false, text: text.into(),
            sub: String::new(), actions: vec![("Reload", RELOAD, "banner-reload")], dismissible: false,
        });
    }
    out.retain(|b| !s.alerts.dismissed.contains(&b.key));
    out.sort_by_key(|b| std::cmp::Reverse(b.level.rank()));
    out
}

/// Whether the first banner is the connection one (the header hides its own mark then, as NSH does).
pub fn connection_banner_shown(s: &State) -> bool { banners(s).first().is_some_and(|b| b.key == "conn") }

/// The phone's only banner: a downloaded update waiting for a reload.
pub fn phone_update_line(s: &State, t: &Tokens) -> Option<El> {
    let b = banners(s).into_iter().find(|b| b.key == UPDATE_READY)?;
    let font = crate::phone_style::meta(500.0);
    let (text_edge, lead) = (crate::phone_style::TEXT, crate::phone_style::LEAD);
    let (_, command, key) = b.actions[0];
    debug_assert_eq!(command, RELOAD);
    Some(row().key("banner").w_full().min_h(48.0).pl(text_edge).pr(crate::phone_style::RIGHT - 8.0).gap(8.0).center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border).role("alert").label(b.text.clone())
        .child(col().py(12.0).grow(1.0).shrink().min_w(0.0)
            .child(text(b.text.clone()).font(font).color(t.text).wrap().key("banner-text")))
        .child(el().key(key).min_h(crate::phone_style::TARGET).min_w(64.0).px(8.0).center().role("button").label("Reload")
            .child(text("Reload").font(crate::phone_style::meta(700.0)).color(t.accent))
            .on_press(reload_for_update))
        .child(el().absolute(lead - 9.0, 15.0).child(crate::phone_parts::glyph(&crate::icons::REFRESH, 18.0, t.muted))))
}

pub fn banner_view(s: &State, t: &Tokens) -> Option<El> {
    let list = banners(s);
    let b = list.first()?;
    if b.key == "other-waits" || b.key == UPDATE_READY { return Some(waits_line(b, list.len() - 1, s.is_phone(), t)); }
    let word = b.level.word();
    let mut right = row().gap(8.0).center_y();
    if list.len() > 1 { right = right.child(text(format!("+{}", list.len() - 1)).font(META).color(t.muted)); }
    for (label, cmd, key) in &b.actions {
        let cmd = *cmd;
        let label = *label;
        right = right.child(el().key(*key).h(26.0).px(10.0).center().radius(3.0).hover_fill(t.hover).role("button").label(label)
            .child(text(label).font(BASE_MED).color(t.secondary))
            .on_press(move |s: &mut State, tx: &mut Tx| crate::commands::run(s, cmd, tx)));
    }
    if b.key.starts_with("disk-") {
        right = right.child(el().key("banner-folders").h(26.0).px(10.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Show large build folders")
            .child(text("Show large build folders").font(BASE_MED).color(t.secondary))
            .on_press(crate::status::show_folders));
    }
    if b.dismissible {
        let key = b.key.clone();
        right = right.child(el().key("banner-hide").size(24.0, 24.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Hide")
            .child(text("×").font(BASE).color(t.muted))
            .on_press(move |s: &mut State| s.alerts.hide_banner(&key)));
    }
    let mut body = row().w_full().min_h(40.0).px(16.0).gap(10.0).center_y();
    if b.loading {
        body = body.child(text("◌").font(BASE).color(t.muted));
    } else {
        body = body.child(text(b.level.glyph()).font(BASE).color(b.level.color(t)));
    }
    body = body.child(text(b.text.clone()).font(BASE_MED).color(t.text).key("banner-text").shrink().min_w(0.0));
    if !b.sub.is_empty() { body = body.child(text(b.sub.clone()).font(BASE).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0).key("banner-detail")); }
    else { body = body.child(el().grow(1.0)); }
    Some(row().key("banner").w_full().fill(t.card).border_sides([0.0, 0.0, 1.0, 0.0], t.border).role("alert")
        .label(format!("{word}: {}{}", b.text, if b.sub.is_empty() { String::new() } else { format!(". {}", b.sub) }))
        .child(body.child(right)))
}

const UPDATE_READY: &str = "update-ready";
/// The banner's own action, not a command: only the web client ever shows it.
const RELOAD: &str = "web.reload";

/// What the user has not sent and a reload would lose: it lives in memory, except drafts the phone has stored.
fn unsent(s: &State) -> bool {
    let stored = crate::saved_drafts::holds(s);
    let answering = s.asks.normal_draft.is_some();
    ((!stored || answering) && !s.draft.text.is_empty()) || !s.pastes.is_empty() || !s.images.is_empty()
        || (!stored && s.drafts.values().any(|d| !d.text.is_empty()))
        || s.new_drafts.values().any(|d| !d.text.is_empty() || d.images > 0)
        || s.draft_attach.values().any(|(p, i)| !p.is_empty() || !i.is_empty())
        // A question card makes an empty answer just by being shown.
        || s.asks.drafts.values().any(|d| d.picks.iter().any(|p| !p.input.text.is_empty() || !p.chosen.is_empty()))
        || s.asks.normal_draft.as_ref().is_some_and(|n| (!stored && !n.draft.text.is_empty()) || !n.pastes.is_empty() || !n.images.is_empty())
        || s.editor.bufs.values().any(|b| b.dirty())
}

fn reload_for_update(s: &mut State) {
    if unsent(s) {
        s.notice = Some("You have unsent text. The update is used the next time you open Nexus.".into());
        return;
    }
    #[cfg(target_arch = "wasm32")]
    crate::web_shell::reload_for_update();
}

/// Waiting elsewhere (and a downloaded update) is one quiet line on the conversation column, its action beside the words.
fn waits_line(b: &Banner, more: usize, phone: bool, t: &Tokens) -> El {
    let mut line = row().w_full().max_w(crate::ui::COLUMN).pl(16.0).gap(8.0).center_y()
        .child(text("◆").font(BASE).color(t.accent))
        .child(text(b.text.clone()).font(BASE).color(t.secondary).key("banner-text").truncate().shrink().min_w(0.0));
    for &(label, cmd, key) in &b.actions {
        let (label, shown) = if label == "go" { ("Go", "Go →") } else { (label, label) };
        line = line.child(crate::ui::keyed(el().key(key).h(24.0).px(8.0).ml(4.0).center().radius(3.0).hover_fill(t.hover).role("button").label(label), phone)
            .child(text(shown).font(BASE_MED).color(t.text))
            .on_press(move |s: &mut State, tx: &mut Tx| if cmd == RELOAD { reload_for_update(s) } else { crate::commands::run(s, cmd, tx) }));
    }
    if more > 0 { line = line.child(text(format!("+{more}")).font(META).color(t.muted)); }
    row().key("banner").w_full().h(36.0).px(32.0).pt(12.0).center().role("alert").label(b.text.clone()).child(line)
}

// ----------------------------------------------------------------------------------------- toasts

/// The title and body of a toast: first line, or an early `: ` lead-in (NSH's `splitAlert`).
pub fn split_alert(text: &str) -> (String, String, bool) {
    if let Some((head, rest)) = text.split_once('\n') {
        return (head.trim().to_owned(), rest.trim().to_owned(), false);
    }
    if let Some((head, rest)) = text.split_once(": ") {
        let n = head.chars().count();
        if n > 0 && n <= 40 && !rest.is_empty() { return (head.to_owned(), format!(": {rest}"), true); }
    }
    (text.to_owned(), String::new(), false)
}

fn toast_card(_s: &State, toast: &Toast, t: &Tokens, _now: f64) -> El {
    let (mut title, body, mut inline) = split_alert(&toast.text);
    let mut body = body;
    if toast.count > 1 {
        if inline { body = format!("{body} ×{}", toast.count); } else { title = format!("{title} ×{}", toast.count); }
    }
    let _ = &mut inline;
    let id = toast.id;
    let open = el().key(format!("toast-open-{id}")).grow(1.0).min_w(0.0).py(9.0).pr(2.0).gap(10.0).items_start().role("button").focusable(true)
        .label(format!("{}: {}", toast.level.word(), toast.text))
        .on_press(move |s: &mut State| s.alerts.open(id));
    let mut card = open.child(text(toast.level.glyph()).font(BASE).color(toast.level.color(t)).key(format!("toast-glyph-{id}")));
    if inline {
        card = card.child(text(format!("{title}{body}")).font(BASE).color(t.secondary).wrap().shrink().min_w(0.0));
    } else {
        card = card.child(col().grow(1.0).shrink().min_w(0.0)
            .child(text(title).font(BASE_MED).color(t.text).wrap())
            .child(if body.is_empty() { el() } else { text(body).font(BASE).color(t.secondary).wrap() }));
    }
    let dismiss = el().key(format!("toast-dismiss-{id}")).size(26.0, 26.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Dismiss")
        .child(text("×").font(BASE).color(t.muted))
        .on_press(move |s: &mut State| s.alerts.dismiss(id));
    row().key(format!("toast-{id}")).w_full().gap(0.0).radius(4.0).fill(t.raised)
        .shadow(8.0, 24.0, rune::Color::BLACK.alpha(0.3))
        .child(el().w(3.0).self_stretch().fill(toast.level.color(t)))
        .child(card)
        .child(row().pt(4.0).pr(4.0).child(dismiss))
}

/// The stack, top-right under the top bar (and a banner), oldest first, three and then `+N more`.
pub fn toasts_view(s: &State, t: &Tokens, w: f32, layer: &mut Vec<El>) {
    // Under the top bar, and below the banner strip when one is showing.
    let top = if banners(s).is_empty() { 56.0 } else { 152.0 };
    toasts_view_at(s, t, w, top, layer);
}

/// The same stack at a chosen top (callers place it under their own chrome).
pub fn toasts_view_at(s: &State, t: &Tokens, w: f32, top: f32, layer: &mut Vec<El>) {
    let shown: Vec<&Toast> = s.alerts.toasts.iter().take(SHOWN).collect();
    let more = s.alerts.toasts.len().saturating_sub(SHOWN);
    if shown.is_empty() && more == 0 { return; }
    let mut stack = col().key("toasts").absolute((w - 372.0).max(12.0), top).w(360.0).gap(8.0).items_end()
        .role("group").label("Notifications");
    for toast in shown {
        stack = stack.child(toast_card(s, toast, t, s.now));
    }
    if more > 0 {
        stack = stack.child(text(format!("+{more} more")).font(META).color(t.secondary).key("toasts-more")
            .px(8.0).py(2.0).radius(3.0).fill(t.raised));
    }
    layer.push(stack);
}

/// The full text of an alert: the toast's whole message, Copy, Go to session and its timestamp.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(a) = &s.alerts.detail else { return };
    let session = a.session.clone().filter(|id| s.model.sessions.contains_key(id));
    let mut body = col().key("alert-detail").w_full().gap(10.0).px(16.0).pb(4.0);
    body = body.child(row().w_full().gap(10.0).center_y()
        .child(text(a.level.glyph()).font(BASE).color(a.level.color(t)))
        .child(text(split_alert(&a.text).0).font(BASE_MED).color(t.text).truncate().grow(1.0).shrink().min_w(0.0)));
    body = body.child(col().key("alert-detail-text").w_full().max_h(320.0).scroll(rune::ScrollSpec::default())
        .child(text(a.text.clone()).font(BASE).color(t.text).wrap().selectable(true)));
    let body_text = a.text.clone();
    let go_id = session.clone();
    let copy = crate::dialog_footer::button("Copy", ButtonVariant::Ghost)
        .on_press(move |_: &mut State, tx: &mut Tx| tx.copy(body_text.clone()))
        .build(k).key("alert-detail-copy");
    let mut actions = Vec::new();
    if let Some(id) = go_id {
        actions.push(crate::dialog_footer::button("Go to session", ButtonVariant::Neutral)
            .on_press(move |s: &mut State| { s.alerts.detail = None; crate::app::open_session(s, id.clone()); })
            .build(k).key("alert-detail-session"));
    }
    actions.push(copy);
    let time = text(crate::fmt::clock_with(a.at, s.time_format())).font(META).color(t.muted).key("alert-detail-time");
    let footer = crate::dialog_footer::with_left(time, actions);
    Dialog::new("alert-detail", "Notification").open(true).width(460.0).fit()
        .on_close(|s: &mut State| s.alerts.detail = None)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// An incompatible Core blocks the whole app (NSH's `Blocking`): it cannot be dismissed and
/// clears itself when Core reports a matching API major.
pub fn blocking(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    crate::status::folders_dialog(s, k, t, layer);
    let Conn::Incompatible { core, client_older } = &s.conn else { return };
    let who = if *client_older { "Update this app." } else { "Update Nexus Core." };
    let body = col().key("blocking-dialog").w_full().gap(12.0).px(16.0).pb(8.0)
        .child(row().gap(8.0).center_y()
            .child(text("✕").font(BASE).color(t.error))
            .child(text("Incompatible Nexus Core").font(BASE_MED).color(t.text)))
        .child(text(format!("Core reports API {core}; this client speaks 1.x. {who} No requests are sent until this is fixed."))
            .font(BASE).color(t.secondary).wrap())
        .child(text("This dialog cannot be dismissed; it clears itself when Core changes.")
            .font(META).color(t.muted).wrap());
    Dialog::new("blocking", "Incompatible Core").open(true).width(480.0).fit()
        .close_button(false).click_outside(false)
        .on_close(|_: &mut State| {})
        .child(body)
        .build(k, layer);
}

/// Dismiss the topmost alert (the manifest's `alert.dismiss`): detail, then toast, then a banner.
pub fn dismiss_top(s: &mut State) {
    if s.alerts.detail.take().is_some() { return; }
    if let Some(id) = s.alerts.toasts.first().map(|t| t.id) { s.alerts.dismiss(id); return; }
    if let Some(b) = banners(s).first().filter(|b| b.dismissible) { let key = b.key.clone(); s.alerts.hide_banner(&key); }
}

// ----------------------------------------------------------------------------------- status strip

/// NSH's `PENDING_SLOW_MS`, overridable for headless timing tests.
pub fn slow_ms() -> f64 {
    #[cfg(debug_assertions)]
    if let Some(v) = std::env::var("NEXUS_RUNE_PENDING_SLOW_MS").ok().and_then(|v| v.parse().ok()) { return v; }
    10_000.0
}

/// "Continue refused" / "No answer from Core yet", above the timeline (NSH's `session-status`).
pub fn session_status(s: &State, t: &Tokens) -> Option<El> {
    let id = s.model.selected()?;
    if s.model.busy(id) { return None; }
    if let Some(reason) = s.pending_failed.get(id) {
        return Some(row().key("session-status").w_full().min_h(28.0).px(20.0).gap(12.0).center_y().role("status")
            .child(text(format!("× Continue refused · {reason}")).font(BASE).color(t.error).truncate().grow(1.0).shrink().min_w(0.0)));
    }
    let p = s.pending.get(id)?;
    if p.queued || p.accepted { return None; }
    if s.frame_clock - p.started < slow_ms() / 1000.0 { return None; }
    Some(row().key("session-status").w_full().min_h(28.0).px(20.0).gap(12.0).center_y().role("status")
        .child(text("! No answer from Core yet").font(BASE).color(t.warning).truncate().grow(1.0).shrink().min_w(0.0))
        .child(el().key("pending-retry").h(24.0).px(8.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Retry")
            .child(text("Retry").font(BASE).color(t.warning))
            .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "session.continue", tx))))
}

/// Move a pending start along from a real event (NSH's `settlePending`).
pub fn settle_pending(s: &mut State, ty: &str, sid: Option<&str>, d: &Value) {
    let Some(sid) = sid else { return };
    if ty == "session.status" && d.get("status").and_then(Value::as_str) == Some("busy") {
        s.pending_failed.remove(sid);
        if let Some(p) = s.pending.get_mut(sid) { p.busy_seen = true; }
    }
    let Some(p) = s.pending.get(sid).cloned() else { return };
    if matches!(ty, "text_delta" | "reasoning_delta" | "tool_call_started" | "tool_args_delta" | "part_done") {
        s.pending.remove(sid);
    } else if ty == "turn.summary" || ty == "session.error" {
        s.pending.remove(sid);
    } else if ty == "session.status" && p.busy_seen {
        s.pending.remove(sid);
    }
}

/// `/continue`: a pending row at once; a refusal says why in the strip, not only in a toast.
pub fn continue_session(s: &mut State, clock: f64) {
    let Some(id) = s.model.selected().map(str::to_owned) else { return };
    s.pending_failed.remove(&id);
    s.pending.insert(id.clone(), PendingTurn { started: clock, queued: false, accepted: false, busy_seen: false });
    s.model.bump();
    let sid = id.clone();
    net_continue(s, sid);
}

fn net_continue(s: &mut State, id: String) {
    crate::net::send(&s.handle, "POST", format!("/api/session/{id}/continue"), Some(serde_json::json!({})), move |s: &mut State, r, _| {
        match r {
            Ok(_) => { if let Some(p) = s.pending.get_mut(&id) { p.accepted = true; } }
            Err(e) => {
                s.pending.remove(&id);
                s.pending_failed.insert(id.clone(), e.clone());
                s.alerts.push_sticky(Level::Error, format!("Continue refused: {e}"), crate::fmt::now());
            }
        }
        s.model.bump();
    });
}

// ------------------------------------------------------------------------------ banners to Core

/// `app.start_daemon`: on the web the host starts Core (`POST /__nexus/start`); natively the CLI
/// does (`nexus daemon start`, like the TUI's bootstrap), then the sync loop retries.
pub fn start_daemon(s: &mut State) {
    #[cfg(target_arch = "wasm32")]
    {
        crate::net::send(&s.handle, "POST", "/__nexus/start", None, |s: &mut State, _, _| {
            s.alerts.toast(Level::Info, "Starting Nexus Core…", crate::fmt::now());
            s.resync.store(true, std::sync::atomic::Ordering::SeqCst);
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let command = std::env::var("NEXUS_RUNE_CORE_CMD").unwrap_or_else(|_| "nexus".into());
        let home = std::env::var("NEXUS10_HOME").unwrap_or_default();
        std::thread::spawn(move || {
            let mut parts = command.split_whitespace();
            let Some(program) = parts.next() else { return };
            let mut cmd = std::process::Command::new(program);
            cmd.args(parts).args(["daemon", "start"]).stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            if !home.is_empty() { cmd.env("NEXUS10_HOME", home); }
            let _ = cmd.spawn();
        });
        s.alerts.toast(Level::Info, "Starting Nexus Core…", crate::fmt::now());
        crate::net::after(&s.handle, 1.0, |s: &mut State, _| s.resync.store(true, std::sync::atomic::Ordering::SeqCst));
    }
    s.model.bump();
}

/// `app.restart_core`: Core refuses while turns run (409 `turns_running`); ask before forcing.
pub fn restart_core(s: &mut State) {
    let running = s.model.running.len();
    if running > 0 {
        s.confirm = Some(crate::commands::Confirm::new("Restart Core",
            format!("Core is running old code.\nRestarting interrupts {running} running turn{}. They will not resume automatically.",
                if running == 1 { "" } else { "s" }), "Restart",
            crate::commands::ConfirmRun::RestartCore(true)));
        return;
    }
    post_restart(s, false, None);
}

pub fn post_restart(s: &mut State, force: bool, token: Option<u64>) {
    crate::net::send(&s.handle, "POST", "/api/restart", Some(serde_json::json!({"force": force})), move |s: &mut State, r, _| {
        match &r {
            Ok(_) => { s.alerts.toast(Level::Info, if force { "Restarting Core; running turns are interrupted" } else { "Restarting Core" }, crate::fmt::now()); }
            Err(e) if e.to_ascii_lowercase().contains("running") => {
                s.confirm = Some(crate::commands::Confirm::new("Restart Core",
                    format!("{e}\nRestart anyway? They will not resume automatically."), "Restart",
                    crate::commands::ConfirmRun::RestartCore(true)));
                s.model.bump();
                return;
            }
            Err(e) => {
                if token.is_some() { } else { s.alerts.push_sticky(Level::Error, format!("Core restart failed: {e}"), crate::fmt::now()); }
            }
        }
        if let Some(t) = token { crate::commands::confirm_done(s, t, r.map(|_| ())); }
        s.model.bump();
    });
}

/// Read `/api/info` (stale code, API version, a restarted daemon). Called on connect and every 10 s.
pub fn poll_info(s: &mut State, force: bool) {
    let now = crate::fmt::now();
    // The connection handshake reads it first.
    if !force && (now - s.alerts.info_at < 10.0 || s.alerts.info_at == 0.0) { return; }
    s.alerts.info_at = now;
    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    poll_app_stale(s);
    crate::net::send(&s.handle, "GET", "/api/info", None, |s: &mut State, r, _| {
        if let Ok(info) = r { apply_info(s, &info); }
    });
}

#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
pub fn poll_app_stale(s: &mut State) {
    let Some(path) = s.alerts.app_stale.path.clone() else { return };
    let h = s.handle.clone();
    std::thread::spawn(move || {
        let seen = exe_stamp(&path);
        h.update(move |s: &mut State, _| {
            let before = s.alerts.app_stale.stale();
            s.alerts.app_stale.observe(seen);
            if before != s.alerts.app_stale.stale() { s.model.bump(); }
        });
    });
}

pub fn apply_info(s: &mut State, info: &Value) {
    let pid = info.get("pid").and_then(Value::as_i64);
    if let (Some(old), Some(new)) = (s.alerts.pid, pid) {
        if old != new && s.conn == Conn::Live { s.alerts.daemon_restarted(); }
    }
    s.alerts.pid = pid;
    s.alerts.stale = info.get("stale").and_then(Value::as_bool).unwrap_or(false);
    s.alerts.compat = compat_of(info.get("api_version"));
    crate::status::set_disk(s, &info["disk"]);
    // A cached web build that Core has outgrown cannot wait for the next start.
    #[cfg(target_arch = "wasm32")]
    if matches!(s.alerts.compat, Compat::Incompatible { client_older: true, .. }) { crate::web_shell::update_now(); }
    s.model.bump();
}

const CLIENT_API: (u64, u64) = (1, 8);

pub fn compat_of(v: Option<&Value>) -> Compat {
    let (major, minor) = match v {
        None | Some(Value::Null) => return Compat::Unreported,
        Some(Value::Object(o)) => (o.get("major").and_then(Value::as_u64).unwrap_or(0), o.get("minor").and_then(Value::as_u64).unwrap_or(0)),
        Some(Value::String(s)) => {
            let mut parts = s.split('.');
            let a = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
            let b = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
            (a, b)
        }
        Some(Value::Number(n)) => (n.as_u64().unwrap_or(0), 0),
        _ => return Compat::Unreported,
    };
    let (cmajor, cminor) = CLIENT_API;
    if major != cmajor { Compat::Incompatible { major, minor, client_older: major > cmajor } }
    else if minor > cminor { Compat::NewerMinor { major, minor } }
    else { Compat::Compatible }
}

/// Classify a sync failure for the banner's wording.
pub fn classify_offline(s: &mut State, reason: &str) {
    s.alerts.no_daemon = reason.contains("Core is not running") || reason.contains("daemon.json");
    s.alerts.auth_failed = reason.contains("401") || reason.to_ascii_lowercase().contains("token")
        || reason.to_ascii_lowercase().contains("auth");
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    #[test]
    fn repeated_identical_notice_is_one_entry_with_a_count() {
        let mut a = Alerts::default();
        a.toast(Level::Info, "Saved  file", 1.0);
        a.toast(Level::Info, "saved file", 5.0);
        a.toast(Level::Info, "Saved file", 9.0);
        assert_eq!((a.toasts.len(), a.history.len(), a.history[0].count), (1, 1, 3));
        a.expire(130.0, None);
        a.toast(Level::Info, "Saved file", 130.0);
        assert_eq!(a.history.len(), 2, "outside the window and no longer visible");
    }

    #[test]
    fn resync_banner_is_replaced_not_repeated() {
        let mut a = Alerts::default();
        a.resynced("cursor"); a.resynced("cursor"); a.daemon_restarted(); a.daemon_restarted();
        assert_eq!(a.state_banners.len(), 2);
    }

    #[test]
    fn actionable_notice_outlives_the_toast_expiry() {
        let mut a = Alerts::default();
        a.push_sticky(Level::Error, "Core restart failed: x", 0.0);
        a.toast(Level::Info, "quiet", 0.0);
        a.expire(60.0, None);
        assert_eq!(a.toasts.len(), 1);
        assert!(a.toasts[0].sticky);
        let id = a.toasts[0].id;
        a.dismiss(id);
        assert!(a.toasts.is_empty());
    }

    #[test]
    fn badge_counts_unread_and_mark_all_read_keeps_history() {
        let mut a = Alerts::default();
        a.toast(Level::Info, "one", 0.0);
        a.toast(Level::Info, "two", 0.0);
        assert_eq!(a.unread(), 2);
        a.mark_all_read();
        assert_eq!((a.unread(), a.history.len()), (0, 2));
        a.toast(Level::Info, "one", 1.0);
        assert_eq!(a.unread(), 1);
    }

    #[test]
    fn a_downloaded_update_is_one_line_and_an_unsent_draft_holds_its_reload() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.alerts.update_ready = true;
        assert!(banners(&s).iter().any(|b| b.key == UPDATE_READY && b.actions[0].1 == RELOAD));
        s.draft = rune::TextEdit::new("half a thought");
        reload_for_update(&mut s);
        assert!(s.notice.take().unwrap().starts_with("You have unsent text"));
        assert_eq!(s.draft.text, "half a thought");
        // The phone shows no notices, so its line carries the reason.
        s.phone_layout.set(true);
        assert!(banners(&s).iter().any(|b| b.text == "Update ready · send drafts first"));
        s.draft.clear();
        s.asks.drafts.insert("q".into(), crate::ask::Draft { picks: vec![Default::default()], page: 0 });
        assert!(!unsent(&s), "a question only shown holds nothing");
        s.asks.drafts.get_mut("q").unwrap().picks[0].chosen = vec![0];
        assert!(unsent(&s));
    }

    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    fn temp_exe(name: &str, content: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("rune-app-stale-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, content).unwrap();
        path
    }

    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    fn state_with_stale(path: &std::path::Path) -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.alerts.app_stale = AppStale::at(Some(path.to_owned()));
        s
    }

    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn app_stale_unchanged_shows_no_banner() {
        let path = temp_exe("unchanged", b"old");
        let mut s = state_with_stale(&path);
        s.alerts.app_stale.check();
        s.alerts.app_stale.check();
        assert!(!banners(&s).iter().any(|b| b.key == APP_STALE));
        let _ = std::fs::remove_file(path);
    }

    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn app_stale_changed_once_is_not_confirmed() {
        let path = temp_exe("once", b"old");
        let mut s = state_with_stale(&path);
        std::fs::write(&path, b"new-one").unwrap();
        s.alerts.app_stale.check();
        assert!(!banners(&s).iter().any(|b| b.key == APP_STALE));
        let _ = std::fs::remove_file(path);
    }

    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn app_stale_changed_and_stable_shows_banner() {
        let path = temp_exe("stable", b"old");
        let mut s = state_with_stale(&path);
        std::fs::write(&path, b"new-one").unwrap();
        s.alerts.app_stale.check();
        s.alerts.app_stale.check();
        let list = banners(&s);
        let b = list.iter().find(|b| b.key == APP_STALE).expect("app-stale banner");
        assert_eq!(b.text, APP_UPDATE_TITLE);
        assert_eq!(b.sub, APP_UPDATE_BODY);
        assert!(b.actions.is_empty());
        assert!(b.dismissible);
        let _ = std::fs::remove_file(path);
    }

    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn app_stale_missing_file_shows_no_banner() {
        let path = temp_exe("missing", b"old");
        let mut s = state_with_stale(&path);
        std::fs::remove_file(&path).unwrap();
        s.alerts.app_stale.check();
        s.alerts.app_stale.check();
        assert!(!banners(&s).iter().any(|b| b.key == APP_STALE));
    }

    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn app_stale_dismiss_hides_until_next_change() {
        let path = temp_exe("dismiss", b"old");
        let mut s = state_with_stale(&path);
        std::fs::write(&path, b"new-one").unwrap();
        s.alerts.app_stale.check();
        s.alerts.app_stale.check();
        assert!(banners(&s).iter().any(|b| b.key == APP_STALE));
        s.alerts.hide_banner(APP_STALE);
        assert!(!banners(&s).iter().any(|b| b.key == APP_STALE));
        s.alerts.app_stale.check();
        assert!(!banners(&s).iter().any(|b| b.key == APP_STALE));
        std::fs::write(&path, b"new-two-longer").unwrap();
        s.alerts.app_stale.check();
        assert!(!banners(&s).iter().any(|b| b.key == APP_STALE), "waits for the second check");
        s.alerts.app_stale.check();
        assert!(banners(&s).iter().any(|b| b.key == APP_STALE), "shown again after another change");
        let _ = std::fs::remove_file(path);
    }
}
