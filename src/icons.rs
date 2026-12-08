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
    BELL = "bell",
    BRANCH = "branch",
    CHEVRON_DOWN = "chevron-down",
    CHEVRON_LEFT = "chevron-left",
    CHEVRON_RIGHT = "chevron-right",
    CODE = "code",
    COPY = "copy",
    CPU = "cpu",
    DIAMOND = "diamond",
    EDIT = "edit",
    EXTERNAL_LINK = "external-link",
    FILES = "files",
    GAUGE = "gauge",
    INFO = "info",
    KEYBOARD = "keyboard",
    LAYERS = "layers",
    LOCK = "lock",
    MANAGER = "manager",
    MIC = "mic",
    MOON = "moon",
    MORE = "more",
    PANEL_LEFT = "panel-left",
    PANEL_RIGHT = "panel-right",
    PALETTE = "palette",
    PLUS = "plus",
    PLUG = "plug",
    READ = "read",
    REFRESH = "refresh",
    SEARCH = "search",
    SESSION = "session",
    SESSIONS = "sessions",
    SETTINGS = "settings",
    SHELL = "shell",
    SERVER = "server",
    SPARKLES = "sparkles",
    UNLOCK = "unlock",
    WARNING = "warning",
    WEB = "web",
    WRENCH = "wrench",
    X = "x",
}
