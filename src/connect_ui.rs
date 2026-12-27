//! The native Core connection screen (`nexus-nsh/src/ui/connect.tsx`): the saved address, a field,
//! Connect and Cancel, the error guidance, and the recent Cores. Reuses `phone_connect`'s parsing,
//! problem wording and storage; the header's "Core connection" button opens it.

use rune::{El, TextEdit, TextStyle, col, el, row, text};
use rune_kit::{Kit, TextInput};

use crate::app::State;
use crate::net;
use crate::phone_connect::{self, Problem, RecentCore};
use crate::theme::Tokens;

const DISPLAY: TextStyle = TextStyle::new(22.0, 500.0).lh(28.0);
const BODY: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
const META: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
const MONO: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0).mono();

pub struct Connect {
    pub open: bool,
    pub address: TextEdit,
    pub busy: bool,
    pub problem: Option<Problem>,
    pub recent: Vec<RecentCore>,
    pub loaded: bool,
}

impl Default for Connect {
    fn default() -> Self {
        Self { open: false, address: TextEdit::new(""), busy: false, problem: None, recent: Vec::new(), loaded: false }
    }
}

pub fn open(s: &mut State) {
    if !s.connect.loaded { s.connect.recent = phone_connect::load_recent(); s.connect.loaded = true; }
    // A Mac's Core is usually this machine; a saved address wins over the default.
    let fallback = if cfg!(target_os = "android") { "http://" } else { "http://127.0.0.1:4747" };
    let address = net::current_core_url().unwrap_or_else(|| fallback.into());
    s.connect.address = TextEdit::new(address);
    s.connect.problem = None;
    s.connect.busy = false;
    s.connect.open = true;
}

pub fn close(s: &mut State) { s.connect.open = false; s.connect.busy = false; s.connect.problem = None; }

/// Check the address and, when it answers, save it and reconnect.
pub fn submit(s: &mut State, raw: &str) {
    if s.connect.busy { return; }
    let Some(url) = phone_connect::parse_pairing(raw).map(|p| p.url) else {
        s.connect.problem = Some(Problem {
            title: "That is not an address".into(),
            body: "Type the Core's address, for example http://192.168.1.20:4747.".into(),
        });
        return;
    };
    s.connect.problem = None;
    s.connect.busy = true;
    let error_url = url.clone();
    net::connect_candidate(&s.handle, url.clone(), None, move |s: &mut State, r, _| {
        s.connect.busy = false;
        match r {
            Ok(_) => {
                let core = RecentCore { url: url.clone(), name: Some(phone_connect::host_label(&url)), at: crate::fmt::now() };
                s.connect.recent = phone_connect::remember_core(&s.connect.recent, core, 5);
                phone_connect::save_recent(&s.connect.recent);
                close(s);
                s.conn = crate::model::Conn::Connecting;
                s.resync.store(true, std::sync::atomic::Ordering::SeqCst);
                net::restart_sync();
                s.alerts.toast(crate::alerts::Level::Info, format!("Connected to {url}"), crate::fmt::now());
            }
            Err(e) => s.connect.problem = Some(Problem {
                title: "Cannot reach this Core".into(),
                body: format!("{e}. Check the address and that Core is running, then try again."),
            }),
        }
        s.model.bump();
    });
    let _ = error_url;
}

/// The full-screen Control screen drawn over the app.
pub fn stage(s: &State, t: &Tokens, w: f32, h: f32) -> Option<El> {
    if !s.connect.open { return None; }
    let k = Kit::neutral(s.dark.unwrap_or(false));
    let c = &s.connect;
    let mut form = col().w(420.0).gap(14.0);
    form = form.child(text("Connect to Core").font(DISPLAY).color(t.text));
    let help = if cfg!(target_os = "android") {
        "Turn on Tailscale, then enter the address of the computer running Core, for example http://my-mac.tail1234.ts.net:4747."
    } else {
        "A local Core is found automatically from ~/.nexus/daemon.json. To use a Core on another machine, enter its address — for example http://192.168.1.20:4747 — started with NEXUS_HOST=0.0.0.0 nexus serve."
    };
    form = form.child(text(help).font(BODY).color(t.secondary).wrap());
    let input = TextInput::new(&c.address).plain().placeholder("http://192.168.1.20:4747").label("Core address")
        .text_style(BODY).on_edit(|s: &mut State| &mut s.connect.address)
        .on_submit(|s: &mut State, _| { let raw = s.connect.address.text.clone(); submit(s, &raw); })
        .build(&k).key("connect-address").w_full();
    form = form.child(col().gap(6.0)
        .child(text("Core address").font(META).color(t.muted))
        .child(input));
    if let Some(p) = &c.problem {
        form = form.child(col().key("connect-error").w_full().gap(3.0).px(12.0).py(10.0).radius(4.0).fill(t.error.alpha(0.10))
            .child(text(p.title.clone()).font(BODY).color(t.error))
            .child(text(p.body.clone()).font(META).color(t.secondary).wrap()));
    }
    let connect = el().key("connect-submit").h(36.0).px(16.0).center().radius(4.0).role("button").label("Connect")
        .fill(if c.busy { t.raised } else { t.text })
        .child(text(if c.busy { "Connecting…" } else { "Connect" }).font(BODY).color(if c.busy { t.secondary } else { t.canvas }))
        .on_press(|s: &mut State| { let raw = s.connect.address.text.clone(); submit(s, &raw); });
    let cancel = el().key("connect-cancel").h(36.0).px(12.0).center().radius(4.0).role("button").label("Cancel")
        .hover_fill(t.hover).child(text("Cancel").font(BODY).color(t.secondary)).on_press(|s: &mut State| close(s));
    form = form.child(row().w_full().gap(8.0).center_y().child(connect).child(cancel)
        .child(el().grow(1.0)).child(text("No token or pairing code").font(META).color(t.muted)));
    if !c.recent.is_empty() {
        let mut list = col().w_full().gap(0.0).radius(4.0).fill(t.card).border(1.0, t.border);
        for core in c.recent.iter().take(5) {
            let url = core.url.clone();
            let name = core.name.clone().unwrap_or_else(|| phone_connect::host_label(&core.url));
            list = list.child(row().key(format!("connect-recent-{}", core.url)).w_full().min_h(44.0).px(12.0).gap(10.0).center_y()
                .hover_fill(t.hover).role("button").label(format!("Connect to {name}"))
                .child(col().grow(1.0).shrink().min_w(0.0)
                    .child(text(name).font(BODY).color(t.text).truncate())
                    .child(text(core.url.clone()).font(META).color(t.muted).truncate()))
                .on_press(move |s: &mut State| submit(s, &url)));
        }
        form = form.child(col().gap(6.0).child(text("RECENT").font(META).color(t.muted)).child(list));
    }
    let mut logo = col().items_center();
    for row in ["    _/      _/", "   _/_/    _/", "  _/  _/  _/", " _/    _/_/", "_/      _/"] {
        logo = logo.child(text(row).font(MONO).color(t.muted));
    }
    Some(col().key("connect").absolute(0.0, 0.0).w(w).h(h).fill(t.canvas)
        .child(col().w_full().h_full().justify_center().items_center().gap(28.0).child(logo).child(form)))
}
