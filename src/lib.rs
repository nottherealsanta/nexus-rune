//! Nexus on Rune: an experimental client (plans/64-rune-client.md). One Rust UI, built for the browser
//! (`nexus rune web`, wasm) and as a native macOS window (`nexus rune macos`).

// `clippy.toml` lists the std clock and thread calls that panic in the browser.
#![cfg_attr(target_arch = "wasm32", deny(clippy::disallowed_methods))]
#![cfg_attr(not(target_arch = "wasm32"), allow(clippy::disallowed_methods))]

pub mod accounts;
pub mod activity;
pub mod ask;
pub mod ask_ui;
pub mod alerts;
pub mod app;
pub mod automations;
pub mod schedule;
pub mod scheduled;
#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
pub mod browser_live;
#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
pub mod browser_window;
pub mod browser_comment;
pub mod browser_ui;
pub mod browser_pane;
pub mod board;
pub mod board_panel;
pub mod btw;
pub mod breadcrumbs;
pub mod commands;
pub mod compare;
pub mod compose;
pub mod connect_ui;
pub mod composer_usage;
pub mod context_detail;
pub mod diff;
pub mod diff_edit;
pub mod diff_stage;
pub mod diff_view;
pub mod dialog_footer;
pub mod diagram_view;
pub use nexus_interface::dictation_fx;
pub mod draft_context;
pub mod editor;
pub mod entry_list;
pub mod explorer;
pub mod file_export;
pub mod find_files;
pub mod settings;
pub mod splash;
pub mod saved_list;
pub mod saved_drafts;
pub mod fmt;
pub mod general_agents;
pub mod general_edit;
pub mod general_input;
mod fonts;
pub mod git_actions;
pub mod git_history;
pub mod scm;
pub mod icons;
pub mod image_edit;
pub mod inventory;
pub mod inspector;
pub mod inspector_ui;
#[cfg(target_os = "ios")]
mod ios_scene;
pub mod layout;
pub mod layout_store;
pub mod lsp_settings;
#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
pub mod local_file;
pub mod new_draft;
pub mod learn;
mod line_git;
pub mod manager;
pub mod manager_live;
pub mod manager_ui;
pub mod markdown_links;
pub mod media_view;
pub mod markdown_tables;
mod mermaid_fence;
pub mod metrics;
#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
pub mod mic;
pub mod model;
pub mod needs;
pub mod net;
pub mod onboarding;
pub mod onboarding_ui;
pub mod open_path;
pub mod os_notify;
pub mod quick_open;
pub mod quote_selection;
pub mod panes;
#[cfg(target_arch = "wasm32")]
mod paste_web;
pub mod phone;
pub mod phone_board;
pub mod phone_connect;
pub mod phone_device;
pub mod phone_parts;
pub mod phone_push;
pub mod phone_sheet;
pub mod phone_style;
pub mod phone_ui;
pub mod phone_usage;
mod presence;
pub mod pickers;
pub mod projects_overview;
pub mod rail_hover;
pub mod recorder;
pub mod recorder_player;
pub mod recorder_ui;
pub mod recorder_waveform;
pub mod row_menu;
pub mod rows;
pub mod resources;
pub mod resources_ui;
pub mod retry_notices;
pub mod scroll_follow;
pub mod start_choice;
pub mod starting_context;
pub mod status;
pub mod terminal;
pub mod terminal_grid;
pub mod timeline_rail;
pub mod terminal_ui;
pub mod theme;
pub mod ticket_new;
pub mod timeline_images;
mod timeline_window;
pub mod timeline_menu;
pub mod usage_ui;
pub mod voice;
pub mod wake;
pub mod whatsapp;
#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
mod wake_native;
pub mod option_gesture;
#[cfg(target_arch = "wasm32")]
mod option_web;
#[cfg(target_arch = "wasm32")]
mod web_shell;
pub mod group_motion;
pub mod ui;
pub mod zoom;

use rune::{App, AppSpec, Chrome};

/// Opens the native audio output used by voice cues, speech, wake chime, Manager live audio and
/// the recorder player. Tests use Rune's device-less silent clock so `cargo test` never opens a
/// real output device; production behavior is unchanged.
#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
pub(crate) fn open_audio_output(
    spec: rune_media_av::AudioOutputSpec,
) -> Result<rune_media_av::AudioOutput, rune_media_av::AudioOutputError> {
    #[cfg(test)]
    {
        rune_media_av::AudioOutput::open_silent(spec)
    }
    #[cfg(not(test))]
    {
        rune_media_av::AudioOutput::open(spec)
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    // `--browser-window` is Core's browser-only window (plan 67 §4.4), not Rune's full app.
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if browser_window::wants_window(&args) {
            browser_window::run();
            return;
        }
    }
    // Android sets no usable HOME; saved addresses and layout live in the app's private files directory.
    #[cfg(target_os = "android")]
    if let Some(dir) = rune::android::files_dir() {
        // SAFETY: the entry function runs before the app starts any thread that reads the environment.
        unsafe { std::env::set_var("HOME", dir) };
    }
    let spec = AppSpec {
        on_key: Some(app::on_key),
        poll: Some(poll),
        min_size: Some((360.0, 480.0)),
        fonts: fonts::FONTS,
        families: (fonts::SANS, fonts::MONO),
        setup: Some(|s, waker| {
            #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
            { s.live_browser.waker = Some(waker.clone()); }
            // Web diagrams are laid out off-thread: draw again when one is ready.
            let diagram_ready = waker.clone();
            rune_kit::mermaid::set_web_waker(move || diagram_ready());
            s.image_cache = Some(rune::ImageCache::new(waker));
        }),
        ..AppSpec::new("Nexus", (1440.0, 900.0), || unreachable!(), view)
    };
    let app = App::new(spec);
    let handle = app.handle();
    #[cfg(target_arch = "wasm32")]
    paste_web::install(handle.clone());
    #[cfg(target_arch = "wasm32")]
    option_web::install(handle.clone());
    #[cfg(target_arch = "wasm32")]
    web_shell::install(handle.clone());
    let init = handle.clone();
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    let frame_handle = handle.clone();
    let app = app.modifier_keys().on_key_capture(app::on_key_capture)
        .on_focus(presence::focus)
        .on_modifiers(crate::browser_comment::modifiers)
        .on_quit_request(crate::recorder_ui::quit_request)
        .init(move || {
            let mut state = app::State::new(init);
            #[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
            if let Ok(fixture) = std::env::var("NEXUS_RUNE_COMMENT_BAR_TEST") {
                browser_comment::browser_comment_bar::init_fixture(&mut state, &fixture);
            }
            state
        }).on_ready(move |_| handle.update(|s, tx| {
            tx.instant();
            // On a tablet, focusing the composer at launch would cover half the screen with the keyboard.
            if s.connect.open { tx.focus_when_shown("connect-address", true); }
            else if !cfg!(target_os = "android") { tx.focus_when_shown("composer", true); }
            app::start(s);
        }));
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    let app = app.on_ime(crate::browser_live::surface::ime);
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    let app = app.on_frame_encoded(crate::browser_live::viewer::frame_rate_hook(frame_handle));
    #[cfg(not(target_arch = "wasm32"))]
    let app = app.chrome(Chrome { full_size_content: true, traffic_lights: Some((16.0, 17.0)), drag_regions: true });
    #[cfg(target_arch = "wasm32")]
    let _ = Chrome { full_size_content: false, traffic_lights: None, drag_regions: false };
    #[cfg(target_os = "ios")]
    ios_scene::register();
    app.run();
}

#[cfg(target_os = "ios")]
fn view(s: &app::State, cx: &mut rune::Cx<app::State>) -> rune::El {
    ios_scene::VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    app::view(s, cx)
}
#[cfg(not(target_os = "ios"))]
fn view(s: &app::State, cx: &mut rune::Cx<app::State>) -> rune::El {
    #[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
    if let Ok(fixture) = std::env::var("NEXUS_RUNE_COMMENT_BAR_TEST") {
        return browser_comment::browser_comment_bar::fixture(s, cx, &fixture);
    }
    // Android draws edge to edge: keep the desktop shell clear of the system bars and the keyboard.
    #[cfg(target_os = "android")]
    {
        let [top, right, bottom, left] = cx.safe_area();
        let bottom = bottom.max(cx.keyboard_inset());
        let dark = s.dark.unwrap_or_else(|| cx.system_dark());
        let shell = app::view(s, cx);
        return rune::col().w_full().h_full().fill(theme::tokens(dark).canvas)
            .pt(top).pr(right).pb(bottom).pl(left).child(shell);
    }
    #[cfg(not(target_os = "android"))]
    app::view(s, cx)
}

#[cfg(target_os = "ios")]
fn poll(s: &mut app::State, clock: f64, tx: &mut rune::Tx) -> bool {
    ios_scene::POLLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    app::poll(s, clock, tx)
}
#[cfg(not(target_os = "ios"))]
use app::poll;

#[cfg(target_os = "android")]
rune::android_main!(start);
