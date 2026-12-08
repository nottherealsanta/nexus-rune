//! Observe keyboard events before the browser's text field handles them, without consuming them.
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
export function installOptionGesture(callback) {
  addEventListener('keydown', e => {
    if (e.repeat) return;
    if (e.code === 'AltLeft' || e.code === 'AltRight') {
      callback(e.code === 'AltRight' ? 1 : 0, true, !e.ctrlKey && !e.metaKey && !e.shiftKey, false);
    } else callback(2, true, false, false);
  }, true);
  addEventListener('keyup', e => {
    if (e.code === 'AltLeft' || e.code === 'AltRight')
      callback(e.code === 'AltRight' ? 1 : 0, false, true, false);
  }, true);
  addEventListener('blur', () => callback(3, false, false, true));
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = installOptionGesture)]
    fn install_option_gesture(callback: &js_sys::Function);
}

pub fn install(handle: rune::AppHandle<crate::app::State>) {
    let callback = Closure::<dyn FnMut(u32, bool, bool, bool)>::new(move |side, pressed, alone, inferred| {
        handle.update(move |s: &mut crate::app::State, tx: &mut rune::Tx| {
            match side {
                0 | 1 => crate::app::option_event(s, side == 1, pressed, alone, inferred, tx),
                2 => crate::app::option_other(s),
                _ => {
                    crate::app::option_event(s, false, false, false, true, tx);
                    crate::app::option_event(s, true, false, false, true, tx);
                }
            }
        });
    });
    install_option_gesture(callback.as_ref().unchecked_ref());
    callback.forget();
}
