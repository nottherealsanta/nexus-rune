//! Selecting an assistant reply and pressing Cmd/Ctrl+C copies the drawn text, as NSH's selectable
//! timeline does.

use rune::{Cx, Env, Key, KeyEvent, Mods, Runtime, col};
use rune_kit::Markdown;

use nexus_rune::theme::{kit, prose};

const SRC: &str = "Hello **world**\n\n```rust\nfn main() {}\n```";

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
