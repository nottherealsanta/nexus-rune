//! NSH's icons (`nexus-nsh/src/icons`), copied with `stroke="currentColor"` so Rune draws them as
//! one-colour masks tinted by `.color()` (a body naming `#000` would paint black).

use rune::Icon;

macro_rules! icons {
    ($($id:ident = $file:literal),* $(,)?) => {
        $(pub static $id: Icon = Icon::svg($file, include_str!(concat!("../icons/", $file, ".svg")));)*
    };
}

icons! {
    ARCHIVE = "archive",
    ARROW_DOWN = "arrow-down",
    ARROW_LEFT = "arrow-left",
    ARROW_UP = "arrow-up",
    ASK = "ask",
    BRANCH = "branch",
    CHEVRON_DOWN = "chevron-down",
    CHEVRON_LEFT = "chevron-left",
    CHEVRON_RIGHT = "chevron-right",
    CODE = "code",
    COPY = "copy",
    DIAMOND = "diamond",
    EDIT = "edit",
    FILES = "files",
    GAUGE = "gauge",
    LOCK = "lock",
    MANAGER = "manager",
    MIC = "mic",
    MORE = "more",
    PANEL_LEFT = "panel-left",
    PANEL_RIGHT = "panel-right",
    PLUS = "plus",
    READ = "read",
    SEARCH = "search",
    SESSION = "session",
    SESSIONS = "sessions",
    SETTINGS = "settings",
    SHELL = "shell",
    UNLOCK = "unlock",
    WEB = "web",
    X = "x",
}
