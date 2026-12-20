//! Selecting an assistant reply and pressing Cmd/Ctrl+C copies the drawn text, as NSH's selectable
//! timeline does.

use rune::{Cx, Env, Key, KeyEvent, Mods, Runtime, col};
use rune_kit::Markdown;

use nexus_rune::theme::{kit, prose};

const SRC: &str = "Hello **world**\n\n```rust\nfn main() {}\n```";
const LONG_INLINE: &str = "src/{alerts,ask_ui,browser_comment,browser_comment_bar,browser_pane,commands,compose,composer_usage,diagram_view,…}";
const LONG_URL: &str = "https://example.com/releases/2026/12/20/a-very-long-url-without-any-natural-break-opportunity-0123456789abcdefghijklmnopqrstuvwxyz";

#[test]
fn selecting_a_reply_and_pressing_cmd_c_copies_its_text() {
    let mut rt = Runtime::new(
        (),
        |_: &(), _: &mut Cx<()>| {
            col().w(600.0).child(
                Markdown::new(SRC)
                    .style(prose(false).clone())
                    .selectable(true)
                    .build(kit(false))
                    .key("msg"),
            )
        },
        (600.0, 400.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.update(|_, tx| tx.select_all_text("msg"));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent { key: Key::Command('c'), mods: Mods { cmd: true, ..Mods::default() } });
    rt.frame(1.0 / 60.0);

    let text = clipboard.text().map(|t| t.to_string()).unwrap_or_default();
    assert!(text.contains("Hello world"), "selection copy lost the prose: {text:?}");
    assert!(text.contains("fn main"), "selection copy lost the code: {text:?}");
}

#[test]
fn one_long_inline_code_span_wraps_inside_the_column_and_copies_unbroken() {
    let long_path = format!("src/{}", "module".repeat(25));
    let long_ident = "x".repeat(200);
    let src = format!(
        "The reply mentions `{LONG_INLINE}`, `{LONG_URL}`, `{long_path}`, and `{long_ident}`.\n\nThe end."
    );
    struct WrapState { src: String }
    fn wrap_view(s: &WrapState, _: &mut Cx<WrapState>) -> rune::El {
        col().w(360.0).child(
            Markdown::new(s.src.clone())
                .style(prose(false).clone())
                .selectable(true)
                .wrap_code(true)
                .wrap_anywhere(true)
                .build(kit(false))
                .key("msg"),
        )
    }
    let mut rt = Runtime::new(WrapState { src }, wrap_view, (360.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);

    let mut glyphs = 0usize;
    let mut max_x = f32::NEG_INFINITY;
    for inst in &rt.instances {
        if inst.params[1] != rune::render::KIND_GLYPH { continue; }
        glyphs += 1;
        max_x = max_x.max((inst.rect[0] + inst.rect[2]) / 1.0);
    }
    assert!(glyphs > 200, "expected painted glyphs, got {glyphs}");
    assert!(max_x <= 361.0, "glyphs must stay inside the 360 pt column, got max_x={max_x}");

    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.update(|_, tx| tx.select_all_text("msg"));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent { key: Key::Command('c'), mods: Mods { cmd: true, ..Mods::default() } });
    rt.frame(1.0 / 60.0);

    let text = clipboard.text().map(|t| t.to_string()).unwrap_or_default();
    for token in [LONG_INLINE, LONG_URL, long_path.as_str(), long_ident.as_str()] {
        assert!(text.contains(token), "wrapped inline code copied with inserted breaks or lost text: missing {token:?} in {text:?}");
    }
}
