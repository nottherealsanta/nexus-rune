//! The phone's Connect screen (plans/05 5.2/5.5; plans/64 step 8 remainder): enter or paste a Core address,
//! check it, persist it and use it for every request. Ported from nexus-nsh/src/ui/mobile/connect.tsx and
//! nexus-nsh/src/mobile.ts. The rules (pairing links, transports, recent Cores, failure copy) are pure and
//! tested; the view is drawn here and shown by `phone_ui`.

use rune::{El, ScrollSpec, TextEdit, TextStyle, col, el, row, text};
use rune_kit::{Kit, TextInput};
use serde::{Deserialize, Serialize};

use crate::app::State;
use crate::net;
use crate::phone_style as style;
use crate::theme::Tokens;

const DISPLAY: TextStyle = TextStyle::new(28.0, 500.0).lh(34.0);
const BODY: TextStyle = TextStyle::new(16.0, 400.0).lh(22.0);
const BODY_MED: TextStyle = TextStyle::new(16.0, 500.0).lh(22.0);
const SECONDARY: TextStyle = TextStyle::new(14.0, 400.0).lh(19.0);
const META: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0);
const MONO: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0).mono();
const TARGET: f32 = 44.0;

/// What the Connect screen accepts. Also how a `nexus pair` link is read.
#[derive(Clone, Debug, PartialEq)]
pub struct Pairing { pub url: String, pub token: Option<String>, pub name: Option<String> }

/// A remembered Core, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecentCore { pub url: String, #[serde(default)] pub name: Option<String>, #[serde(default)] pub at: f64 }

#[derive(Clone, Debug, PartialEq)]
pub struct Problem { pub title: String, pub body: String }

/// The screen's state, kept on the phone so it survives frames.
pub struct Connect {
    pub open: bool,
    pub cancelable: bool,
    pub link: TextEdit,
    pub manual: TextEdit,
    pub manual_open: bool,
    pub busy: bool,
    pub problem: Option<Problem>,
    pub recent: Vec<RecentCore>,
    pub loaded: bool,
    pub last: String,
}

impl Default for Connect {
    fn default() -> Self {
        Self { open: false, cancelable: false, link: TextEdit::new(""), manual: TextEdit::new(""),
            manual_open: false, busy: false, problem: None, recent: Vec::new(), loaded: false, last: String::new() }
    }
}

/// How a phone reaches Core, from the address alone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Transport { Tailscale, Lan, ThisDevice, Remote }

impl Transport {
    pub fn label(self) -> &'static str {
        match self { Transport::Tailscale => "Tailscale", Transport::Lan => "LAN", Transport::ThisDevice => "This device", Transport::Remote => "Remote" }
    }
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.splitn(2, "://").nth(1)?;
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = host.rsplit_once(':').map_or(host, |(h, p)| if p.chars().all(|c| c.is_ascii_digit()) { h } else { host });
    Some(host.trim_matches(['[', ']']).to_ascii_lowercase())
}

pub fn transport_of(url: &str) -> Transport {
    let Some(host) = host_of(url) else { return Transport::Remote };
    if host == "localhost" || host == "::1" || host.starts_with("127.") { return Transport::ThisDevice; }
    if host.ends_with(".ts.net") { return Transport::Tailscale; }
    let v4: Vec<u8> = host.split('.').filter_map(|x| x.parse::<u8>().ok()).collect();
    if v4.len() == 4 {
        let (a, b) = (v4[0], v4[1]);
        if a == 100 && (64..=127).contains(&b) { return Transport::Tailscale; }
        if a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) || (a == 169 && b == 254) { return Transport::Lan; }
        return Transport::Remote;
    }
    if host.ends_with(".local") || !host.contains('.') { Transport::Lan } else { Transport::Remote }
}

/// A Core address as a short host label for the recent list.
pub fn host_label(url: &str) -> String { host_of(url).unwrap_or_else(|| url.to_owned()) }

/// `host:port`, with `http://` assumed when no scheme is given; a path prefix is kept.
pub fn normalize_core_url(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() { return None; }
    let with_scheme = if text.contains("://") { text.to_owned() } else { format!("http://{text}") };
    let lower = with_scheme.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) { return None; }
    let rest = &with_scheme[with_scheme.find("://")? + 3..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains(char::is_whitespace) { return None; }
    let scheme = &with_scheme[..with_scheme.find("://")? + 3];
    let path = rest[authority.len()..].trim_end_matches('/');
    Some(format!("{scheme}{authority}{path}"))
}

/// What the Connect screen accepts: a `nexus://pair?url=…&token=…&name=…` link, an http(s) address, or a bare
/// `host[:port]`. Returns `None` for anything else.
pub fn parse_pairing(text: &str) -> Option<Pairing> {
    let t = text.trim();
    if t.is_empty() { return None; }
    if let Some(rest) = t.strip_prefix("nexus://pair?").or_else(|| t.get(..13).filter(|p| p.eq_ignore_ascii_case("nexus://pair?")).map(|_| &t[13..])) {
        let mut url = None;
        let mut token = None;
        let mut name = None;
        for pair in rest.split('&') {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let v = percent_decode(v);
            match k {
                "url" => url = Some(v),
                "token" => token = Some(v).filter(|v| !v.is_empty()),
                "name" => name = Some(v).filter(|v| !v.is_empty()),
                _ => {}
            }
        }
        let url = normalize_core_url(&url?)?;
        return Some(Pairing { url, token, name });
    }
    if t.chars().any(char::is_whitespace) { return None; }
    if t.contains("://") && !t.to_ascii_lowercase().starts_with("http://") && !t.to_ascii_lowercase().starts_with("https://") { return None; }
    normalize_core_url(t).map(|url| Pairing { url, token: None, name: None })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| (b as char).to_digit(16);
                if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) { out.push((a * 16 + b) as u8); i += 3; }
                else { out.push(bytes[i]); i += 1; }
            }
            b'+' => { out.push(b' '); i += 1; }
            b => { out.push(b); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The recent Cores list: newest first, one per address, at most five.
pub fn remember_core(list: &[RecentCore], core: RecentCore, max: usize) -> Vec<RecentCore> {
    std::iter::once(core.clone()).chain(list.iter().filter(|c| c.url != core.url).cloned()).take(max).collect()
}

/// The message for a failed connection; iOS Local Network permission is the usual cause on a LAN.
pub fn connect_problem(message: &str, url: &str) -> Problem {
    let lower = message.to_ascii_lowercase();
    if lower.contains("asks for a token") || lower.contains("401") {
        return Problem { title: "This Core asks for a token".into(),
            body: "Restart it with NEXUS_HOST=0.0.0.0 so a phone can connect, or pair again with `nexus pair`.".into() };
    }
    if lower.contains("transport security") || lower.contains("secure connection") {
        return Problem { title: "iOS blocked plain HTTP".into(), body: "Use an https:// address, or Tailscale.".into() };
    }
    if transport_of(url) == Transport::Lan {
        return Problem { title: "Cannot reach this Core".into(),
            body: "Is Local Network allowed for Nexus? Open iOS Settings, Privacy & Security, Local Network and switch Nexus on. Also check that this phone is on the same Wi-Fi and Core runs with NEXUS_HOST=0.0.0.0.".into() };
    }
    Problem { title: "Cannot reach this Core".into(), body: "Check the address and that Core is running and reachable from this phone (same network or Tailscale).".into() }
}

// ------------------------------------------------------------------------------------------- state

pub fn open(s: &mut State, cancelable: bool) {
    if !s.phone.connect.loaded { s.phone.connect.recent = load_recent(); s.phone.connect.loaded = true; }
    s.phone.connect.cancelable = cancelable;
    s.phone.connect.open = true;
    s.phone.connect.problem = None;
}

pub fn close(s: &mut State) {
    s.phone.connect.open = false;
    s.phone.connect.busy = false;
    s.phone.connect.problem = None;
}

/// Check the address and, when it answers, save it and reconnect to it.
pub fn submit(s: &mut State, raw: &str) {
    if s.phone.connect.busy { return; }
    let Some(pairing) = parse_pairing(raw) else {
        s.phone.connect.problem = Some(Problem {
            title: "That is not an address or a pairing link".into(),
            body: "Paste the nexus://pair link that `nexus pair` prints, or type host:port (for example 192.168.1.20:4747).".into(),
        });
        return;
    };
    let url = pairing.url.clone();
    let name = pairing.name.clone();
    s.phone.connect.last = raw.to_owned();
    s.phone.connect.problem = None;
    s.phone.connect.busy = true;
    let error_url = url.clone();
    let previous = net::current_core_url();
    net::connect_candidate(&s.handle, url.clone(), pairing.token, move |s: &mut State, r, _| {
        s.phone.connect.busy = false;
        match r {
            Ok(_) => {
                let core = RecentCore { url: url.clone(), name: name.clone().or_else(|| Some(host_label(&url))), at: crate::fmt::now() };
                s.phone.connect.recent = remember_core(&s.phone.connect.recent, core, 5);
                save_recent(&s.phone.connect.recent);
                s.phone.connect.link.clear();
                s.phone.connect.manual.clear();
                close(s);
                if previous != net::current_core_url() {
                    crate::phone_usage::forget(s);
                    crate::phone_usage::load(s, false);
                }
                s.conn = crate::model::Conn::Connecting;
                s.resync.store(true, std::sync::atomic::Ordering::SeqCst);
                net::restart_sync();
            }
            Err(e) => s.phone.connect.problem = Some(connect_problem(&e, &error_url)),
        }
        s.model.bump();
    });
}

pub fn paste(_s: &mut State, tx: &mut rune::Tx) {
    tx.read_clipboard(move |s: &mut State, c: &rune::ClipboardContent, _: &mut rune::Tx| {
        let t = c.text().trim().to_owned();
        if !t.is_empty() { s.phone.connect.link = TextEdit::new(t.clone()); submit(s, &t); }
    });
}

// ------------------------------------------------------------------------------------------ storage

#[cfg(not(target_arch = "wasm32"))]
fn recent_path() -> Option<std::path::PathBuf> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    { return std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Documents").join("nexus-connect.json")); }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".nexus")))
            .map(|d| d.join("rune-connect.json"))
    }
}

pub(crate) fn load_recent() -> Vec<RecentCore> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(path) = recent_path() else { return Vec::new() };
        let Ok(raw) = std::fs::read_to_string(path) else { return Vec::new() };
        return serde_json::from_str(&raw).unwrap_or_default();
    }
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::{JsCast, JsValue};
        let Some(w) = web_sys::window() else { return Vec::new() };
        let Ok(storage) = js_sys::Reflect::get(&JsValue::from(w), &JsValue::from_str("localStorage")) else { return Vec::new() };
        let Ok(get) = js_sys::Reflect::get(&storage, &JsValue::from_str("getItem")) else { return Vec::new() };
        let Some(get) = get.dyn_ref::<js_sys::Function>() else { return Vec::new() };
        let Ok(v) = get.call1(&storage, &JsValue::from_str("nexus.recent-cores")) else { return Vec::new() };
        v.as_string().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
}

pub(crate) fn save_recent(list: &[RecentCore]) {
    let Ok(raw) = serde_json::to_string(list) else { return };
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(path) = recent_path() else { return };
        if let Some(parent) = path.parent() { let _ = std::fs::create_dir_all(parent); }
        let _ = std::fs::write(path, raw);
    }
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::{JsCast, JsValue};
        let Some(w) = web_sys::window() else { return };
        let Ok(storage) = js_sys::Reflect::get(&JsValue::from(w), &JsValue::from_str("localStorage")) else { return };
        let Ok(set) = js_sys::Reflect::get(&storage, &JsValue::from_str("setItem")) else { return };
        let Some(set) = set.dyn_ref::<js_sys::Function>() else { return };
        let _ = set.call2(&storage, &JsValue::from_str("nexus.recent-cores"), &JsValue::from_str(&raw));
    }
}

// --------------------------------------------------------------------------------------------- view

fn step(n: usize, title: &str, hint: Option<&str>, t: &Tokens) -> El {
    let mut body = col().grow(1.0).shrink().min_w(0.0).gap(3.0)
        .child(text(title.to_owned()).font(BODY_MED).color(t.text));
    if let Some(h) = hint { body = body.child(el().self_start().px(10.0).py(4.0).radius(style::INSET).fill(style::inset(t, dark(t))).child(text(h.to_owned()).font(MONO).color(t.text))); }
    row().key(format!("connect-step-{n}")).w_full().gap(12.0)
        .child(el().size(28.0, 28.0).radius(14.0).center().fill(t.panel).child(text(n.to_string()).font(SECONDARY).color(t.text)))
        .child(body)
}

fn dark(t: &Tokens) -> bool { std::ptr::eq(t, crate::theme::tokens(true)) }

fn primary(label: &str, key: &str, enabled: bool, t: &Tokens) -> El {
    let fill = if enabled { t.text } else { style::inset(t, dark(t)) };
    style::press(el().key(key).w_full().h(style::BUTTON).center().radius(style::BUTTON_RADIUS).role("button").label(label.to_owned()).disabled(!enabled).fill(fill), t, fill)
        .child(text(label.to_owned()).font(BODY_MED).color(if enabled { t.canvas } else { t.secondary }))
}

fn quiet(label: &str, key: &str, t: &Tokens) -> El {
    el().key(key).w_full().h(style::BUTTON).center().radius(style::BUTTON_RADIUS).role("button").label(label.to_owned()).hover_fill(t.hover)
        .press_fill(style::inset(t, dark(t)))
        .child(text(label.to_owned()).font(BODY).color(if key == "connect-cancel" { t.secondary } else { t.text }))
}

pub fn view(s: &State, t: &Tokens, top: f32, bottom: f32) -> El {
    let k = Kit::neutral(s.dark.unwrap_or(false));
    let c = &s.phone.connect;
    let mut body = col().w_full().px(20.0).gap(22.0).pb(bottom + 24.0).pt(top + 20.0)
        .child(text("nexus").font(TextStyle::new(20.0, 500.0).lh(26.0).mono()).color(t.secondary))
        .child(text("Connect to Nexus").font(DISPLAY).color(t.text))
        .child(text("Nexus runs on your computer. This phone talks to it over Wi-Fi or Tailscale. No account, no relay.").font(BODY).color(t.secondary).wrap());

    if let Some(p) = &c.problem {
        let retry = primary("Retry", "connect-retry", !c.busy, t).on_press(|s: &mut State| {
            let raw = if s.phone.connect.last.is_empty() { s.phone.connect.manual.text.clone() } else { s.phone.connect.last.clone() };
            submit(s, &raw);
        });
        body = body.child(col().key("connect-error").w_full().gap(8.0).px(16.0).py(14.0).radius(style::CARD).fill(t.error.alpha(0.10))
            .child(text(p.title.clone()).font(BODY_MED).color(t.error))
            .child(text(p.body.clone()).font(SECONDARY).color(t.secondary).wrap())
            .child(retry));
    }

    body = body.child(col().key("connect-steps").w_full().gap(16.0)
        .child(step(1, "Start Nexus on your computer", Some("nexus daemon start"), t))
        .child(step(2, "Run the pairing command", Some("nexus pair"), t))
        .child(step(3, "Copy the link it prints", None, t)));

    let paste = primary("Paste pairing link", "connect-paste", !c.busy, t)
        .on_press(|s: &mut State, tx: &mut rune::Tx| paste(s, tx));
    let link_input = TextInput::new(&c.link).plain().placeholder("nexus://pair?url=…").label("Pairing link")
        .text_style(BODY).on_edit(|s: &mut State| &mut s.phone.connect.link)
        .on_submit(|s: &mut State, _| { let raw = s.phone.connect.link.text.clone(); submit(s, &raw); })
        .build(&k).key("connect-link").grow(1.0).shrink().min_w(0.0);
    // A field is a raised box around the plain input.
    let field = |input: El| style::lift(row().w_full().h(style::BUTTON).px(14.0).center_y().radius(style::BUTTON_RADIUS), t, dark(t)).child(input);
    let empty = c.link.text.trim().is_empty();
    let link_fill = if empty { style::inset(t, dark(t)) } else { t.text };
    let link_button = style::press(el().key("connect-submit").w_full().h(style::BUTTON).px(16.0).center().radius(style::BUTTON_RADIUS).role("button").label("Connect").fill(link_fill), t, link_fill)
        .child(text("Connect").font(BODY_MED).color(if empty { t.secondary } else { t.canvas }))
        .on_press(|s: &mut State| { let raw = s.phone.connect.link.text.clone(); submit(s, &raw); });
    body = body.child(col().gap(10.0).child(paste)
        .child(field(link_input)).child(link_button));

    let toggle = row().key("connect-manual-toggle").w_full().h(TARGET).gap(8.0).center_y().role("button")
        .label("Enter a server manually").hover_fill(t.hover)
        .press_fill(style::inset(t, dark(t))).radius(style::INSET)
        .child(rune::icon(if c.manual_open { &crate::icons::CHEVRON_DOWN } else { &crate::icons::CHEVRON_RIGHT }, 16.0).color(t.muted))
        .child(text("Enter a server manually").font(BODY).color(t.secondary))
        .on_press(|s: &mut State| s.phone.connect.manual_open = !s.phone.connect.manual_open);
    body = body.child(toggle);
    if c.manual_open {
        let manual = TextInput::new(&c.manual).plain().placeholder("192.168.1.20:4747").label("Core address")
            .text_style(BODY).on_edit(|s: &mut State| &mut s.phone.connect.manual)
            .on_submit(|s: &mut State, _| { let raw = s.phone.connect.manual.text.clone(); submit(s, &raw); })
            .build(&k).key("connect-address").grow(1.0).shrink().min_w(0.0);
        let go = style::press(el().key("connect-address-submit").w_full().h(style::BUTTON).px(16.0).center().radius(style::BUTTON_RADIUS).role("button").label("Connect")
            .fill(t.text), t, t.text).child(text("Connect").font(BODY_MED).color(t.canvas))
            .on_press(|s: &mut State| { let raw = s.phone.connect.manual.text.clone(); submit(s, &raw); });
        body = body.child(col().gap(10.0).child(field(manual)).child(go));
    }

    if !c.recent.is_empty() {
        let mut list = style::card(t, dark(t)).clip_rounded(style::CARD);
        for (i, core) in c.recent.iter().enumerate() {
            let url = core.url.clone();
            let name = core.name.clone().unwrap_or_else(|| host_label(&core.url));
            list = list.child(row().key(format!("recent-{}", core.url)).w_full().min_h(56.0).px(16.0).gap(12.0).center_y().role("button")
                .label(format!("Connect to {name}")).press_fill(style::pressed(t, style::raised(t, dark(t))))
                .border_sides([0.0, 0.0, if i + 1 < c.recent.len() { 1.0 } else { 0.0 }, 0.0], t.border)
                .child(col().grow(1.0).shrink().min_w(0.0)
                    .child(text(name).font(BODY).color(t.text).truncate())
                    .child(text(core.url.clone()).font(META).color(t.muted).truncate()))
                .child(el().px(10.0).py(2.0).radius(4.0).fill(t.panel).child(text(transport_of(&core.url).label()).font(META).color(t.muted)))
                .on_press(move |s: &mut State| submit(s, &url)));
        }
        body = body.child(col().gap(8.0)
            .child(text("Recent").font(TextStyle::new(15.0, 600.0).lh(21.0)).color(t.text))
            .child(list));
    }

    if c.cancelable { body = body.child(quiet("Cancel", "connect-cancel", t).on_press(|s: &mut State| close(s))); }

    let scroll = col().w_full().h_full().scroll(ScrollSpec::default()).child(body);
    col().key("phone-connect").w_full().h_full().fill(style::page(t, dark(t))).child(scroll)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_links_addresses_and_bare_hosts_parse() {
        let p = parse_pairing("nexus://pair?url=http%3A%2F%2F192.168.1.20%3A4747&token=t1&name=Desk").unwrap();
        assert_eq!(p.url, "http://192.168.1.20:4747");
        assert_eq!(p.token.as_deref(), Some("t1"));
        assert_eq!(p.name.as_deref(), Some("Desk"));
        assert_eq!(parse_pairing("192.168.1.20:4747").unwrap().url, "http://192.168.1.20:4747");
        assert_eq!(parse_pairing("https://core.example/").unwrap().url, "https://core.example");
        assert!(parse_pairing("not an address").is_none());
        assert!(parse_pairing("ssh://host").is_none());
        assert!(parse_pairing("nexus://pair?url=ftp%3A%2F%2Fx").is_none());
    }

    #[test]
    fn transports_follow_the_address() {
        assert_eq!(transport_of("http://127.0.0.1:4747"), Transport::ThisDevice);
        assert_eq!(transport_of("http://192.168.1.20:4747"), Transport::Lan);
        assert_eq!(transport_of("http://10.0.0.4:4747"), Transport::Lan);
        assert_eq!(transport_of("http://100.101.102.103:4747"), Transport::Tailscale);
        assert_eq!(transport_of("https://box.tail1234.ts.net"), Transport::Tailscale);
        assert_eq!(transport_of("https://core.example"), Transport::Remote);
        assert_eq!(transport_of("http://mac.local:4747"), Transport::Lan);
    }

    #[test]
    fn recent_cores_are_newest_first_and_unique() {
        let a = RecentCore { url: "http://a".into(), name: None, at: 1.0 };
        let b = RecentCore { url: "http://b".into(), name: None, at: 2.0 };
        let list = remember_core(&[a.clone()], b.clone(), 5);
        assert_eq!(list.iter().map(|c| c.url.as_str()).collect::<Vec<_>>(), ["http://b", "http://a"]);
        let list = remember_core(&list, RecentCore { at: 3.0, ..a }, 5);
        assert_eq!(list.iter().map(|c| c.url.as_str()).collect::<Vec<_>>(), ["http://a", "http://b"]);
        let many: Vec<RecentCore> = (0..8).map(|i| RecentCore { url: format!("http://{i}"), name: None, at: i as f64 }).collect();
        assert_eq!(remember_core(&many, RecentCore { url: "http://x".into(), name: None, at: 9.0 }, 5).len(), 5);
    }

    #[test]
    fn a_failed_lan_connection_points_at_the_local_network_permission() {
        let p = connect_problem("Core unreachable: timeout", "http://192.168.1.20:4747");
        assert_eq!(p.title, "Cannot reach this Core");
        assert!(p.body.contains("Local Network"));
        assert_eq!(connect_problem("Core asks for a token", "http://x:1").title, "This Core asks for a token");
        assert_eq!(connect_problem("transport security blocked", "https://x").title, "iOS blocked plain HTTP");
    }
}
