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

export function install(callback, activity, updateReady, dragged) {
  if (installed) return;
  installed = true;
  // The PWA's start-up script downloads a new build beside the running one and says when it is complete.
  window.addEventListener('nexus-update', () => updateReady());
  if (window.__nexusUpdate) updateReady();
  let gap = 0;
  if (new URLSearchParams(location.search).has('perf')) showPerf();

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

  // With the keyboard up, a finger pulled down over the composer's top edge puts it away. Watched passively: the
  // conversation still scrolls under the same finger.
  let from = null;
  window.addEventListener('touchstart', (e) => {
    from = e.touches.length === 1 && read().inset > 0 ? e.touches[0].clientY : null;
  }, { capture: true, passive: true });
  window.addEventListener('touchmove', (e) => {
    if (from !== null && e.touches.length === 1 && dragged(from, e.touches[0].clientY)) from = null;
  }, { capture: true, passive: true });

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

// A corner readout of what the real device draws, only when the page is opened with `?perf=1`:
// frames per second, CPU time per frame (median, p95, worst over the last 5 s), missed 60 Hz frames,
// device pixel ratio, canvas size and build id. A tap copies a short summary. Nothing is installed
// when the parameter is absent: no wrapper, no observer, no element.
function showPerf() {
  if (document.getElementById('nexus-perf')) return;
  const box = document.createElement('div');
  box.id = 'nexus-perf';
  box.style.cssText = 'position:fixed;top:calc(env(safe-area-inset-top,0px) + 4px);right:4px;z-index:2147483647;'
    + 'font:10px/1.35 ui-monospace,SFMono-Regular,Menlo,monospace;color:#fff;background:rgba(0,0,0,.72);'
    + 'padding:4px 6px;border-radius:6px;white-space:pre;pointer-events:auto;user-select:none;-webkit-user-select:none;'
    + 'touch-action:manipulation;max-width:70vw;overflow:hidden;text-align:right';
  box.textContent = 'perf: warm up';
  document.body.appendChild(box);
  let build = 'dev';
  if (window.caches && caches.keys) {
    caches.keys().then((keys) => {
      const shell = keys.find((k) => k.startsWith('nexus-rune-pwa-'));
      build = shell ? shell.slice('nexus-rune-pwa-'.length) : (keys[0] || 'dev');
    }).catch(() => {});
  }
  const WINDOW = 5000, GAP = 1000, FRAME = 1000 / 60;
  let frames = [];
  let windowStart = performance.now();
  let longTasks = [];
  const observer = window.PerformanceObserver ? new PerformanceObserver((list) => {
    for (const e of list.getEntries()) longTasks.push([e.startTime, e.duration]);
  }) : null;
  if (observer) { try { observer.observe({ type: 'longtask' }); } catch (e) {} }
  const stats = () => {
    const now = performance.now();
    frames = frames.filter((f) => f.t >= now - WINDOW && f.t >= windowStart);
    longTasks = longTasks.filter((l) => l[0] + l[1] >= now - WINDOW);
    const n = frames.length;
    const cpus = frames.map((f) => f.cpu).sort((a, b) => a - b);
    const q = (p) => n ? cpus[Math.min(n - 1, Math.floor(p * n))] : 0;
    let dropped = 0, slots = 0;
    for (let i = 1; i < n; i++) {
      const dt = frames[i].t - frames[i - 1].t;
      const s = Math.max(1, Math.round(dt / FRAME));
      dropped += s - 1;
      slots += s;
    }
    const span = n > 1 ? (frames[n - 1].t - frames[0].t) : 0;
    const active = frames.length > 0 && now - frames[n - 1].t < 1000;
    return {
      fps: active && span > 0 ? Math.round((n - 1) * 1000 / span) : 0, active, n,
      med: q(0.5), p95: q(0.95), max: q(1),
      missed: dropped, missedPct: slots ? 100 * dropped / slots : 0,
      longTasks: longTasks.length, longMax: Math.round(Math.max(0, ...longTasks.map((l) => l[1]))),
    };
  };
  const canvasOf = () => {
    const c = document.querySelector('canvas');
    return c ? [c.width, c.height] : [0, 0];
  };
  const text = (s) => {
    const [cw, ch] = canvasOf();
    return (s.active ? `fps ${s.fps}` : 'fps — (resting)')
      + `\ncpu ms  med ${s.med.toFixed(1)}  p95 ${s.p95.toFixed(1)}  max ${s.max.toFixed(1)}`
      + `\nmissed ${s.missed}/${s.n} (${s.missedPct.toFixed(1)}%)  long ${s.longTasks}/${s.longMax}ms`
      + `\ndpr ${window.devicePixelRatio}  canvas ${cw}x${ch}`
      + `\nbuild ${build}`;
  };
  const summary = () => {
    const s = stats();
    const [cw, ch] = canvasOf();
    return `nexus perf build=${build} dpr=${window.devicePixelRatio} canvas=${cw}x${ch} fps=${s.fps} cpu_med=${s.med.toFixed(1)} cpu_p95=${s.p95.toFixed(1)} cpu_max=${s.max.toFixed(1)} missed=${s.missed}/${s.n} (${s.missedPct.toFixed(1)}%) longtask=${s.longTasks}/${s.longMax}ms view=${window.innerWidth}x${window.innerHeight}`;
  };
  let notice = '';
  let noticeUntil = 0;
  const tap = (e) => {
    e.preventDefault(); e.stopPropagation();
    const s = summary();
    const flash = (msg) => { notice = msg; noticeUntil = performance.now() + 2500; box.textContent = msg; setTimeout(() => { noticeUntil = 0; paint(); }, 2550); };
    if (navigator.clipboard && navigator.clipboard.writeText) navigator.clipboard.writeText(s).then(() => flash('copied\n' + s), () => flash(s));
    else flash(s);
  };
  for (const type of ['pointerdown', 'touchstart']) box.addEventListener(type, tap, { passive: false, capture: true });
  let painted = 0;
  const paint = () => {
    if (performance.now() < noticeUntil) { box.textContent = notice; return; }
    const s = stats();
    box.textContent = text(s);
    painted = performance.now();
  };
  paint();
  window.requestAnimationFrame = ((orig) => function (cb) {
    if (typeof cb !== 'function') return orig(cb);
    return orig((t) => {
      const s = performance.now();
      try { cb(t); } finally {
        const now = performance.now();
        if (frames.length && now - frames[frames.length - 1].t > GAP) { frames = []; longTasks = []; windowStart = now; }
        frames.push({ t: now, cpu: now - s });
        if (now - painted >= 250) paint();
      }
    });
  })(window.requestAnimationFrame.bind(window));
}

export function reloadForUpdate() { if (window.__nexusReload) window.__nexusReload(); else location.reload(); }
export function updateNow() { window.__nexusUpdateNow?.(); }
"#)]
extern "C" {
    #[wasm_bindgen(js_name = install)]
    fn js_install(callback: &js_sys::Function, activity: &js_sys::Function, update: &js_sys::Function, dragged: &js_sys::Function);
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
    let drag_handle = handle.clone();
    let dragged = Closure::<dyn FnMut(f32, f32) -> bool>::new(move |from: f32, y: f32| {
        let crossed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let out = crossed.clone();
        drag_handle.update_if(move |s: &mut crate::app::State, tx: &mut rune::Tx| {
            let done = crate::phone_sheet::keyboard_drag(s, from, y, tx);
            out.store(done, std::sync::atomic::Ordering::Relaxed);
            done
        });
        crossed.load(std::sync::atomic::Ordering::Relaxed)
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
    js_install(callback.as_ref().unchecked_ref(), activity.as_ref().unchecked_ref(), update.as_ref().unchecked_ref(), dragged.as_ref().unchecked_ref());
    update.forget();
    callback.forget();
    activity.forget();
    dragged.forget();
}
