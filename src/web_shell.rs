//! Web-only shell glue for the phone PWA: measure the software keyboard from `visualViewport`, keep the document
//! from scrolling, and resync the event stream when the page comes back to the foreground.
//!
//! Rune's web host keeps a full-layout-viewport canvas and shifts it up when a focused field would sit under the
//! keyboard. That shift moves the whole app (the conversation header included), so the phone shell needs the same
//! keyboard height as padding instead: the composer then stays above the keyboard and Rune has nothing to shift.
//! The measured height already includes iOS's form accessory bar, so `phone::keyboard_inset` adds nothing for it.

use rune::AppHandle;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
let installed = false;

export function install(callback, activity, updateReady) {
  if (installed) return;
  installed = true;
  // The PWA's start-up script downloads a new build beside the running one and says when it is complete.
  window.addEventListener('nexus-update', () => updateReady());
  if (window.__nexusUpdate) updateReady();
  let gap = 0;

  for (const type of ['pointerdown', 'wheel', 'keydown', 'input', 'paste']) {
    window.addEventListener(type, event => { if (event.isTrusted) activity(); }, { capture: true, passive: true });
  }
  window.addEventListener('visibilitychange', () => { if (!document.hidden) activity(); }, true);
  window.addEventListener('focus', event => { if (event.target === window) activity(); });

  const editableFocused = () => {
    const el = document.activeElement;
    return !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable === true);
  };

  const read = () => {
    const layoutH = Number.isFinite(window.innerHeight) && window.innerHeight > 0 ? window.innerHeight : 0;
    const v = window.visualViewport;
    let covered = 0;
    if (v && layoutH > 0) {
      const top = Number.isFinite(v.offsetTop) ? Math.max(0, v.offsetTop) : 0;
      const h = Number.isFinite(v.height) && v.height > 0 ? v.height : layoutH;
      covered = Math.max(0, layoutH - Math.min(layoutH, top + h));
    }
    // A standalone black-translucent PWA can report the status-bar gap as a small keyboard height at rest. Record
    // it while no editable is focused and zero only that phantom reading, as NSH's mobile-viewport does.
    if (!editableFocused() && covered >= 0 && covered < 120) gap = covered;
    return { inset: covered <= gap ? 0 : covered, standalone: navigator.standalone === true };
  };

  const emit = (resume) => {
    const { inset, standalone } = read();
    callback(inset, standalone, !!resume);
  };

  const lock = () => {
    if (window.scrollX !== 0 || window.scrollY !== 0) window.scrollTo(0, 0);
    if (document.documentElement.scrollTop !== 0) document.documentElement.scrollTop = 0;
    if (document.body && document.body.scrollTop !== 0) document.body.scrollTop = 0;
  };

  const update = () => { lock(); emit(false); };

  // The app draws its own back swipe and pushes no history entries; keep the browser's overscroll out of it.
  document.documentElement.style.overscrollBehavior = 'none';

  // iOS scrolls a focused (even hidden) field into view; keep the document at the origin so the fixed canvas
  // cannot be pushed up with it.
  document.addEventListener('focusin', update, true);
  document.addEventListener('focusout', update, true);
  window.addEventListener('resize', update, { passive: true });
  window.visualViewport?.addEventListener('resize', update, { passive: true });
  window.visualViewport?.addEventListener('scroll', update, { passive: true });
  window.addEventListener('scroll', lock, { passive: true });
  // A resumed PWA owns a stale stream and may sit in a backoff sleep: ask the supervisor to snapshot at once.
  window.addEventListener('pageshow', () => { lock(); emit(true); });
  window.addEventListener('online', () => { lock(); emit(true); });
  document.addEventListener('visibilitychange', () => { if (!document.hidden) { lock(); emit(true); } });

  update();
}

export function reloadForUpdate() { if (window.__nexusReload) window.__nexusReload(); else location.reload(); }
export function updateNow() { window.__nexusUpdateNow?.(); }
"#)]
extern "C" {
    #[wasm_bindgen(js_name = install)]
    fn js_install(callback: &js_sys::Function, activity: &js_sys::Function, update: &js_sys::Function);
    #[wasm_bindgen(js_name = reloadForUpdate)]
    pub fn reload_for_update();
    #[wasm_bindgen(js_name = updateNow)]
    pub fn update_now();
}

pub fn install(handle: AppHandle<crate::app::State>) {
    let activity_handle = handle.clone();
    let activity = Closure::<dyn FnMut()>::new(move || {
        activity_handle.update_if(|s: &mut crate::app::State, _tx: &mut rune::Tx| {
            crate::presence::active(s);
            false
        });
    });
    let update_handle = handle.clone();
    let update = Closure::<dyn FnMut()>::new(move || {
        update_handle.update_if(|s: &mut crate::app::State, _tx: &mut rune::Tx| !std::mem::replace(&mut s.alerts.update_ready, true));
    });
    let callback = Closure::<dyn FnMut(f32, bool, bool)>::new(move |inset: f32, standalone: bool, resume: bool| {
        if resume { crate::net::resume(); }
        handle.update_if(move |s: &mut crate::app::State, _tx: &mut rune::Tx| {
            if s.phone.web_keyboard == inset && s.phone.ios_standalone == standalone { return false; }
            s.phone.web_keyboard = inset;
            s.phone.ios_standalone = standalone;
            true
        });
    });
    js_install(callback.as_ref().unchecked_ref(), activity.as_ref().unchecked_ref(), update.as_ref().unchecked_ref());
    update.forget();
    callback.forget();
    activity.forget();
}
