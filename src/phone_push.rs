//! Web Push for the Rune PWA (plans/64 step 8 remainder): the browser subscribes with Core's VAPID key, Core
//! remembers the endpoint and the service worker shows notifications. Ported from nexus-nsh/src/pwa.ts; the
//! phase rules are pure and tested. The JavaScript calls run only in the wasm build and are inert elsewhere.

use rune::{El, TextStyle, col, el, text};

use crate::app::State;
use crate::theme::Tokens;

const TITLE: TextStyle = TextStyle::new(16.0, 500.0).lh(22.0);
const META: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0);
const ROW: f32 = 50.0;

/// What the Settings control offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Control { pub visible: bool, pub hint: Option<&'static str>, pub can_enable: bool }

/// Only the PWA build has a notification control; outside standalone it explains the install step, because
/// iOS refuses Web Push in a Safari tab.
pub fn notification_control(pwa: bool, standalone: bool, supported: bool) -> Control {
    if !pwa { return Control { visible: false, hint: None, can_enable: false }; }
    if !supported { return Control { visible: true, hint: Some("This browser cannot show push notifications."), can_enable: false }; }
    if !standalone { return Control { visible: true, hint: Some("Add to Home Screen first"), can_enable: false }; }
    Control { visible: true, hint: None, can_enable: true }
}

/// The one-line state shown under "Push notifications".
pub fn status_text(phase: &str) -> &'static str {
    match phase {
        "on" => "On for this device",
        "denied" => "Blocked in iOS Settings",
        "working" => "Working…",
        "install" => "Not installed",
        "unsupported" => "Not available in this browser",
        "error" => "Something went wrong",
        _ => "Off",
    }
}

/// `?session=` from a notification deep link, or `None`.
pub fn session_from_search(search: &str) -> Option<String> {
    let query = search.strip_prefix('?').unwrap_or(search);
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        if k == "session" {
            let id = percent_decode(v);
            let id = id.trim();
            if !id.is_empty() { return Some(id.to_owned()); }
        }
    }
    None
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

/// base64url (Core's VAPID public key) as the bytes `pushManager.subscribe` takes.
pub fn url_base64_to_bytes(text: &str) -> Vec<u8> {
    let clean = text.trim_end_matches('=').replace('-', "+").replace('_', "/");
    let mut out = Vec::new();
    let (mut bits, mut value) = (0u32, 0u32);
    for ch in clean.chars() {
        let index = match ch {
            'A'..='Z' => ch as u32 - 'A' as u32,
            'a'..='z' => ch as u32 - 'a' as u32 + 26,
            '0'..='9' => ch as u32 - '0' as u32 + 52,
            '+' => 62,
            '/' => 63,
            _ => continue,
        };
        value = (value << 6) | index;
        bits += 6;
        if bits >= 8 { bits -= 8; out.push((value >> bits) as u8); }
    }
    out
}

/// Whether this page is the Rune PWA build (the generated index sets `window.__NEXUS_PWA__`).
pub fn is_pwa() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsValue;
        let Some(w) = web_sys::window() else { return false };
        js_sys::Reflect::get(&w, &JsValue::from_str("__NEXUS_PWA__")).ok().and_then(|v| v.as_bool()).unwrap_or(false)
    }
    #[cfg(not(target_arch = "wasm32"))]
    { false }
}

/// Whether the app was opened from the home screen (iOS's `navigator.standalone` or `display-mode`).
pub fn is_standalone() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::{JsCast, JsValue};
        let Some(w) = web_sys::window() else { return false };
        let nav = js_sys::Reflect::get(&w, &JsValue::from_str("navigator")).ok();
        let ios = nav.as_ref().and_then(|n| js_sys::Reflect::get(n, &JsValue::from_str("standalone")).ok()).and_then(|v| v.as_bool()).unwrap_or(false);
        let display = js_sys::Reflect::get(&w, &JsValue::from_str("matchMedia")).ok()
            .and_then(|f| f.dyn_ref::<js_sys::Function>().cloned())
            .and_then(|f| f.call1(&w, &JsValue::from_str("(display-mode: standalone)")).ok())
            .and_then(|m| js_sys::Reflect::get(&m, &JsValue::from_str("matches")).ok())
            .and_then(|v| v.as_bool()).unwrap_or(false);
        ios || display
    }
    #[cfg(not(target_arch = "wasm32"))]
    { false }
}

fn supported_now() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsValue;
        let Some(w) = web_sys::window() else { return false };
        let has = |key: &str| js_sys::Reflect::get(&w, &JsValue::from_str(key)).map(|v| !v.is_undefined() && !v.is_null()).unwrap_or(false);
        let nav = js_sys::Reflect::get(&w, &JsValue::from_str("navigator")).ok();
        let sw = nav.and_then(|n| js_sys::Reflect::get(&n, &JsValue::from_str("serviceWorker")).ok()).map(|v| !v.is_undefined() && !v.is_null()).unwrap_or(false);
        sw && has("PushManager") && has("Notification")
    }
    #[cfg(not(target_arch = "wasm32"))]
    { false }
}

/// A notification deep link for the next snapshot (`?session=`), once.
pub fn deep_link_session() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static USED: AtomicBool = AtomicBool::new(false);
        if USED.swap(true, Ordering::SeqCst) { return None; }
        let w = web_sys::window()?;
        let search = w.location().search().ok()?;
        session_from_search(&search)
    }
    #[cfg(not(target_arch = "wasm32"))]
    { None }
}

// --------------------------------------------------------------------------------------------- state

#[derive(Default)]
pub struct Push {
    pub phase: String,
    pub message: Option<String>,
    pub pwa: bool,
    pub standalone: bool,
    pub supported: bool,
}

impl Push {
    pub fn phase(&self) -> &str { if self.phase.is_empty() { "off" } else { &self.phase } }
    pub fn control(&self) -> Control { notification_control(self.pwa, self.standalone, self.supported) }
}

#[cfg(target_arch = "wasm32")]
fn apply(s: &mut State, json: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return };
    let phase = v.get("phase").and_then(|x| x.as_str());
    if let Some(p) = phase { s.phone.push.phase = p.to_owned(); }
    if let Some(m) = v.get("message").and_then(|x| x.as_str()) { s.phone.push.message = Some(m.to_owned()); }
    if let Some(ok) = v.get("supported").and_then(|x| x.as_bool()) { s.phone.push.supported = ok; }
    if let Some(st) = v.get("standalone").and_then(|x| x.as_bool()) { s.phone.push.standalone = st; }
    s.model.bump();
}

fn base_json() -> String {
    let base = crate::net::current_core_url().unwrap_or_default();
    serde_json::to_string(&base).unwrap_or_else(|_| "\"\"".into())
}

/// The JS shared by every action: VAPID key decoding and the current registration.
const JS_HELPERS: &str = r#"
const __nexusBase = BASE;
function __nexusBytes(text){
  const alphabet="ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const clean=text.replace(/=+$/,"").replace(/-/g,"+").replace(/_/g,"/");
  const out=[];let bits=0,value=0;
  for(const ch of clean){const i=alphabet.indexOf(ch);if(i<0)continue;value=(value<<6)|i;bits+=6;if(bits>=8){bits-=8;out.push((value>>bits)&255);}}
  return new Uint8Array(out);
}
function __nexusStandalone(){
  try{return !!(window.matchMedia&&window.matchMedia("(display-mode: standalone)").matches)||navigator.standalone===true;}catch(e){return false;}
}
"#;

fn js(body: &str) -> String { format!("(async()=>{{{}{}}})()", JS_HELPERS.replace("BASE", &base_json()), body) }

#[cfg(target_arch = "wasm32")]
fn run(h: rune::AppHandle<State>, script: String) {
    use wasm_bindgen::JsCast;
    wasm_bindgen_futures::spawn_local(async move {
        let result: Result<String, String> = async {
            let value = js_sys::eval(&script).map_err(|e| format!("{e:?}"))?;
            let promise: js_sys::Promise = value.dyn_into().map_err(|_| "the push script did not return a promise".to_owned())?;
            let value = wasm_bindgen_futures::JsFuture::from(promise).await.map_err(|e| format!("{e:?}"))?;
            value.as_string().ok_or_else(|| "the push script returned no status".to_owned())
        }.await;
        h.update(move |s, _| match result {
            Ok(json) => apply(s, &json),
            Err(e) => { s.phone.push.phase = "error".into(); s.phone.push.message = Some(e); s.model.bump(); }
        });
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn run(_h: rune::AppHandle<State>, _script: String) {}

/// Register the PWA's push state at startup and follow a notification deep link.
pub fn install(s: &mut State) {
    s.phone.push.pwa = is_pwa();
    s.phone.push.standalone = is_standalone();
    s.phone.push.supported = supported_now();
    if s.phone.push.pwa { refresh(s); }
}

pub fn refresh(s: &mut State) {
    s.phone.push.pwa = is_pwa();
    s.phone.push.standalone = is_standalone();
    s.phone.push.supported = supported_now();
    if !s.phone.push.pwa { return; }
    let script = js(r#"
      const supported=!("serviceWorker" in navigator)||typeof PushManager==="undefined"||typeof Notification==="undefined";
      if(supported)return JSON.stringify({phase:"unsupported",supported:false,standalone:__nexusStandalone()});
      const standalone=__nexusStandalone();
      if(!standalone)return JSON.stringify({phase:"install",supported:true,standalone:false});
      if(Notification.permission==="denied")return JSON.stringify({phase:"denied",supported:true,standalone:true});
      try{
        const reg=await navigator.serviceWorker.getRegistration("/");
        const sub=await (reg&&reg.pushManager?reg.pushManager.getSubscription():null);
        return JSON.stringify({phase:sub?"on":"off",supported:true,standalone:true});
      }catch(e){return JSON.stringify({phase:"error",supported:true,standalone:true,message:String(e)});}
    "#);
    run(s.handle.clone(), script);
}

pub fn enable(s: &mut State) {
    s.phone.push.message = None;
    s.phone.push.phase = "working".into();
    let script = js(r#"
      if(!("serviceWorker" in navigator)||typeof PushManager==="undefined"||typeof Notification==="undefined")
        return JSON.stringify({phase:"unsupported",supported:false,standalone:__nexusStandalone()});
      if(!__nexusStandalone())return JSON.stringify({phase:"install",supported:true,standalone:false});
      try{
        const permission=await Notification.requestPermission();
        if(permission!=="granted")return JSON.stringify({phase:permission==="denied"?"denied":"off",supported:true,standalone:true,message:"Notifications were not allowed."});
        const reg=await navigator.serviceWorker.register("/sw.js",{scope:"/"});
        await navigator.serviceWorker.ready;
        const keyRes=await fetch(__nexusBase+"/api/push/vapid",{headers:{accept:"application/json"}});
        if(!keyRes.ok)throw new Error("Core did not return a VAPID key");
        const key=(await keyRes.json()).publicKey;
        const existing=await reg.pushManager.getSubscription();
        const sub=existing||await reg.pushManager.subscribe({userVisibleOnly:true,applicationServerKey:__nexusBytes(key)});
        const res=await fetch(__nexusBase+"/api/push/subscriptions",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify(sub.toJSON())});
        if(!res.ok)throw new Error("Core refused the subscription");
        return JSON.stringify({phase:"on",supported:true,standalone:true,message:"Notifications are on for this device."});
      }catch(e){return JSON.stringify({phase:"error",supported:true,standalone:true,message:String(e&&e.message||e)});}
    "#);
    run(s.handle.clone(), script);
}

pub fn disable(s: &mut State) {
    s.phone.push.message = None;
    s.phone.push.phase = "working".into();
    let script = js(r#"
      try{
        const reg=await navigator.serviceWorker.getRegistration("/");
        const sub=reg&&reg.pushManager?await reg.pushManager.getSubscription():null;
        if(sub){
          await fetch(__nexusBase+"/api/push/subscriptions",{method:"DELETE",headers:{"content-type":"application/json"},body:JSON.stringify({endpoint:sub.endpoint})});
          await sub.unsubscribe();
        }
        return JSON.stringify({phase:"off",supported:true,standalone:__nexusStandalone()});
      }catch(e){return JSON.stringify({phase:"error",supported:true,standalone:__nexusStandalone(),message:String(e&&e.message||e)});}
    "#);
    run(s.handle.clone(), script);
}

pub fn send_test(s: &mut State) {
    s.phone.push.message = None;
    let script = js(r#"
      try{
        const res=await fetch(__nexusBase+"/api/push/test",{method:"POST",headers:{accept:"application/json"}});
        if(!res.ok)throw new Error("Core answered "+res.status);
        const r=await res.json();
        return JSON.stringify({phase:"on",supported:true,standalone:__nexusStandalone(),message:"Test push: "+r.sent+" sent, "+r.failed+" failed."});
      }catch(e){return JSON.stringify({phase:"error",supported:true,standalone:__nexusStandalone(),message:String(e&&e.message||e)});}
    "#);
    run(s.handle.clone(), script);
}

/// The Settings page's push group (only rendered in the PWA build).
pub fn view(s: &State, t: &Tokens) -> El {
    let p = &s.phone.push;
    if !p.pwa { return col().key("phone-push").w_full(); }
    let control = p.control();
    let dark = std::ptr::eq(t, crate::theme::tokens(true));
    let mut card = crate::phone_style::card(t, dark).key("phone-push").px(16.0).py(14.0).gap(3.0)
        .child(text("Push notifications").font(TITLE).color(t.text))
        .child(text(status_text(p.phase())).font(META).color(t.muted).key("phone-push-status"));
    if let Some(hint) = control.hint { card = card.child(text(hint.to_owned()).font(META).color(t.muted).key("phone-push-hint")); }
    if let Some(message) = &p.message { card = card.child(text(message.clone()).font(META).color(t.secondary).wrap().key("phone-push-message")); }
    let on = p.phase() == "on";
    let mut rows = col().w_full();
    if !on && control.can_enable {
        rows = rows.child(push_row("Enable notifications", "phone-push-enable", p.phase() == "working", t)
            .on_press(|s: &mut State| enable(s)));
    }
    if on {
        rows = rows.child(push_row("Send test notification", "phone-push-test", false, t).on_press(|s: &mut State| send_test(s)));
        rows = rows.child(push_row("Turn off notifications", "phone-push-disable", false, t).on_press(|s: &mut State| disable(s)));
    }
    card.child(rows)
}

fn push_row(label: &str, key: &str, disabled: bool, t: &Tokens) -> El {
    let dark = std::ptr::eq(t, crate::theme::tokens(true));
    el().key(key).w_full().min_h(ROW).gap(8.0).center_y().role("button").label(label.to_owned()).disabled(disabled)
        .opacity(if disabled { 0.45 } else { 1.0 })
        .press_fill(crate::phone_style::pressed(t, crate::phone_style::raised(t, dark))).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(text(label.to_owned()).font(TITLE).color(t.text).grow(1.0))
        .child(rune::icon(&crate::icons::CHEVRON_RIGHT, 16.0).color(t.muted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_control_follows_the_pwa_install_and_browser_support() {
        assert_eq!(notification_control(false, true, true), Control { visible: false, hint: None, can_enable: false });
        assert!(!notification_control(true, true, false).can_enable);
        assert_eq!(notification_control(true, true, false).hint, Some("This browser cannot show push notifications."));
        let install = notification_control(true, false, true);
        assert_eq!(install.hint, Some("Add to Home Screen first"));
        assert!(!install.can_enable);
        let ready = notification_control(true, true, true);
        assert!(ready.visible && ready.can_enable && ready.hint.is_none());
    }

    #[test]
    fn phases_have_nsh_status_words() {
        assert_eq!(status_text("on"), "On for this device");
        assert_eq!(status_text("install"), "Not installed");
        assert_eq!(status_text("denied"), "Blocked in iOS Settings");
        assert_eq!(status_text(""), "Off");
    }

    #[test]
    fn a_vapid_key_decodes_from_base64url() {
        // "hello" in base64url, padded and unpadded.
        assert_eq!(url_base64_to_bytes("aGVsbG8"), b"hello");
        assert_eq!(url_base64_to_bytes("aGVsbG8="), b"hello");
        assert!(url_base64_to_bytes("BOr8L-_8qY").len() > 5);
    }

    #[test]
    fn a_notification_deep_link_names_its_session() {
        assert_eq!(session_from_search("?session=s1").as_deref(), Some("s1"));
        assert_eq!(session_from_search("session=s1&x=2").as_deref(), Some("s1"));
        assert_eq!(session_from_search("?session=a%2Fb").as_deref(), Some("a/b"));
        assert_eq!(session_from_search("?other=1"), None);
        assert_eq!(session_from_search(""), None);
    }
}
