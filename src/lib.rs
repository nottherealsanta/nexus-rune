//! Nexus on Rune: an experimental client (plans/64-rune-client.md). One Rust UI, built for the browser
//! (`nexus rune web`, wasm) and as a native macOS window (`nexus rune macos`).

pub mod app;
pub mod model;
pub mod net;
pub mod theme;

use rune::{App, AppSpec, Chrome};

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    let spec = AppSpec { on_key: Some(app::on_key), min_size: Some((640.0, 420.0)), ..AppSpec::new("Nexus", (1280.0, 820.0), || unreachable!(), app::view) };
    let app = App::new(spec);
    let handle = app.handle();
    let init = handle.clone();
    let app = app.init(move || app::State::new(init)).on_ready(move |_| handle.update(|s, tx| { tx.instant(); app::start(s); }));
    #[cfg(not(target_arch = "wasm32"))]
    let app = app.chrome(Chrome { full_size_content: true, traffic_lights: Some((18.0, 22.0)), drag_regions: true });
    #[cfg(target_arch = "wasm32")]
    let _ = Chrome { full_size_content: false, traffic_lights: None, drag_regions: false };
    app.run();
}
