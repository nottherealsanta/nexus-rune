//! Nexus on Rune: an experimental client (plans/64-rune-client.md). One Rust UI, built for the browser
//! (`nexus rune web`, wasm) and as a native macOS window (`nexus rune macos`).

pub mod app;
pub mod commands;
pub mod compose;
pub mod settings;
pub mod fmt;
pub mod icons;
#[cfg(target_os = "ios")]
mod ios_scene;
pub mod layout;
pub mod model;
pub mod net;
pub mod panes;
pub mod phone;
pub mod phone_ui;
pub mod pickers;
pub mod rows;
pub mod terminal;
pub mod terminal_ui;
pub mod theme;
pub mod voice;
pub mod ui;

use rune::{App, AppSpec, Chrome};

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    let spec = AppSpec {
        on_key: Some(app::on_key),
        poll: Some(app::poll),
        min_size: Some((360.0, 480.0)),
        ..AppSpec::new("Nexus", (1440.0, 900.0), || unreachable!(), app::view)
    };
    let app = App::new(spec);
    let handle = app.handle();
    let init = handle.clone();
    let app = app.init(move || app::State::new(init)).on_ready(move |_| handle.update(|s, tx| { tx.instant(); app::start(s); }));
    #[cfg(not(target_arch = "wasm32"))]
    let app = app.chrome(Chrome { full_size_content: true, traffic_lights: Some((16.0, 17.0)), drag_regions: true });
    #[cfg(target_arch = "wasm32")]
    let _ = Chrome { full_size_content: false, traffic_lights: None, drag_regions: false };
    #[cfg(target_os = "ios")]
    ios_scene::register();
    app.run();
}
