//! Ctrl+V on web, for browsers where it is not the platform paste chord.
//!
//! Rune's web bridge leaves Ctrl+V inside a text field to the browser's native `paste` event. On
//! macOS that event is Cmd+V's: Ctrl+V fires no paste at all, so the composer never hears it. A
//! capture-phase listener reads the clipboard while the keydown still has user activation and
//! injects the result through Rune's normal paste pipeline. Cmd+V is untouched, and on other
//! platforms Ctrl+V already delivers a native paste event, so the listener stays out of its way.

use rune::ClipboardContent;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
let installed = false;

export function install(callback) {
  if (installed) return;
  installed = true;
  const platform = navigator.userAgentData?.platform || navigator.platform || navigator.userAgent || '';
  if (!/mac|iphone|ipad|ipod/i.test(platform)) return;

  // The composer's hidden textarea (labelled "Message" on desktop and phone), and the automated
  // a11y textbox. Other Rune fields keep their previous behaviour.
  const runeField = (el) => {
    if (!el || (el.tagName !== 'TEXTAREA' && el.tagName !== 'INPUT')) return false;
    if (el.hasAttribute('data-rune-clipboard')) return false;
    return el.getAttribute('aria-label') === 'Message' || !!el._autoTextbox;
  };

  const read = async () => {
    const clipboard = navigator.clipboard;
    if (!clipboard) return { denied: true };
    if (clipboard.read) {
      try {
        const out = { text: undefined, html: undefined, png: undefined };
        for (const item of await clipboard.read()) {
          if (out.text === undefined && item.types.includes('text/plain')) {
            out.text = await (await item.getType('text/plain')).text();
          }
          if (out.html === undefined && item.types.includes('text/html')) {
            out.html = await (await item.getType('text/html')).text();
          }
          if (out.png === undefined && item.types.includes('image/png')) {
            out.png = new Uint8Array(await (await item.getType('image/png')).arrayBuffer());
          }
        }
        return out;
      } catch (e) {
        // read() may be refused or unsupported; readText() still carries the text.
      }
    }
    try {
      return { text: await clipboard.readText() };
    } catch (e) {
      return { denied: true };
    }
  };

  addEventListener('keydown', (event) => {
    if (!event.ctrlKey || event.metaKey || event.altKey) return;
    if ((event.key || '').toLowerCase() !== 'v') return;
    if (!runeField(document.activeElement)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    event.stopPropagation();
    read().then((result) => callback(result), () => callback({ denied: true }));
  }, true);
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = install)]
    fn js_install(callback: &js_sys::Function);
}

trait ReflectGet {
    fn get(&self, name: &str) -> Option<JsValue>;
}

impl ReflectGet for JsValue {
    fn get(&self, name: &str) -> Option<JsValue> {
        js_sys::Reflect::get(self, &JsValue::from_str(name)).ok()
    }
}

/// Reads Ctrl+V in a macOS browser's Rune composer and pastes it into the draft.
pub fn install(handle: rune::AppHandle<crate::app::State>) {
    let callback = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
        if value.get("denied").and_then(|v| v.as_bool()).unwrap_or(false) {
            handle.update(|s: &mut crate::app::State, tx: &mut rune::Tx| {
                if tx.focus_within("composer") {
                    s.notice = Some("Could not read the clipboard; use the platform paste shortcut".into());
                }
            });
            return;
        }
        let text = value.get("text").and_then(|v| v.as_string()).unwrap_or_default();
        let html = value.get("html").and_then(|v| v.as_string()).filter(|h| !h.is_empty());
        let png = value
            .get("png")
            .filter(|v| !v.is_undefined() && !v.is_null())
            .map(|v| js_sys::Uint8Array::new(&v).to_vec())
            .filter(|bytes| !bytes.is_empty());
        let mut content = ClipboardContent::new(text);
        if let Some(html) = html {
            content = content.with_html(html);
        }
        if let Some(image) = png.and_then(rune::ClipboardImage::from_png) {
            content = content.with_image(image);
        }
        // Rune exposes no way to queue an arbitrary `ClipboardContent` through `Tx`, so feed the
        // focused composer the same hook its `composer.paste` command uses, plus the command's
        // plain-text fallback for a short paste.
        handle.update(move |s: &mut crate::app::State, tx: &mut rune::Tx| {
            if !tx.focus_within("composer") {
                return;
            }
            if !crate::compose::on_paste(s, &content, tx) {
                let text = content.text().to_owned();
                if !text.is_empty() {
                    s.draft.insert(&text);
                }
            }
        });
    });
    js_install(callback.as_ref().unchecked_ref());
    callback.forget();
}
