//! NSH's icons (`nexus-nsh/src/icons`), copied with `stroke="currentColor"` so Rune draws them as
//! one-colour masks tinted by `.color()` (a body naming `#000` would paint black).

use rune::{Color, El, Icon, icon};

pub(crate) fn disclosure(open: bool, color: Color) -> El {
    icon(if open { &CHEVRON_DOWN } else { &CHEVRON_RIGHT }, 16.0).color(color)
}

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
    BOARD = "board",
    BRANCH = "branch",
    WORKTREE = "worktree",
    CHEVRON_DOWN = "chevron-down",
    CHEVRON_LEFT = "chevron-left",
    CHEVRON_RIGHT = "chevron-right",
    CLOCK = "clock",
    CODE = "code",
    COPY = "copy",
    CPU = "cpu",
    DIAMOND = "diamond",
    DIFF = "diff",
    EDIT = "edit",
    EXTERNAL_LINK = "external-link",
    FILES = "files",
    GAUGE = "gauge",
    GIT_ADDED = "git-added",
    GIT_DELETED = "git-deleted",
    GIT_MODIFIED = "git-modified",
    INFO = "info",
    KEYBOARD = "keyboard",
    LAYERS = "layers",
    LOCK = "lock",
    MANAGER = "manager",
    MAXIMIZE = "maximize",
    MIC = "mic",
    MOON = "moon",
    MORE = "more",
    PANEL_LEFT = "panel-left",
    PANEL_RIGHT = "panel-right",
    PALETTE = "palette",
    PLUS = "plus",
    PLUG = "plug",
    PROVIDER_ANTHROPIC = "anthropic",
    PROVIDER_GITHUB_COPILOT = "github-copilot",
    PROVIDER_GOOGLE = "google",
    PROVIDER_GROQ = "groq",
    PROVIDER_NVIDIA = "nvidia",
    PROVIDER_OPENAI = "openai",
    PROVIDER_OPENCODE = "opencode",
    PROVIDER_OPENROUTER = "openrouter",
    PROVIDER_XAI = "xai",
    READ = "read",
    REFRESH = "refresh",
    SAVE = "save",
    SEARCH = "search",
    SESSION = "session",
    SESSIONS = "sessions",
    SETTINGS = "settings",
    SHELL = "shell",
    SERVER = "server",
    SPARKLES = "sparkles",
    TYPE = "type",
    UNLOCK = "unlock",
    WARNING = "warning",
    WEB = "web",
    WRENCH = "wrench",
    X = "x",
}

/// A provider's mark: the models.dev logo (MIT, `icons/README.md`) for its Nexus id, else its models.dev
/// catalog id. Tint it with the theme text colour; an unknown provider gets the generic plug.
pub fn provider_mark(provider: &str) -> &'static Icon {
    match provider.trim().to_ascii_lowercase().as_str() {
        "codex" | "openai" => &PROVIDER_OPENAI,
        "claude" | "anthropic" => &PROVIDER_ANTHROPIC,
        "grok" | "xai" => &PROVIDER_XAI,
        "copilot" | "github-copilot" => &PROVIDER_GITHUB_COPILOT,
        "opencode" | "opencode-go" => &PROVIDER_OPENCODE,
        "groq" => &PROVIDER_GROQ,
        "nvidia" => &PROVIDER_NVIDIA,
        "openrouter" => &PROVIDER_OPENROUTER,
        "google" | "gemini" => &PROVIDER_GOOGLE,
        _ => &PLUG,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nexus_providers_map_to_their_models_dev_marks() {
        for (provider, mark) in [
            ("codex", &PROVIDER_OPENAI),
            ("openai", &PROVIDER_OPENAI),
            ("claude", &PROVIDER_ANTHROPIC),
            ("grok", &PROVIDER_XAI),
            ("copilot", &PROVIDER_GITHUB_COPILOT),
            ("opencode", &PROVIDER_OPENCODE),
            ("opencode-go", &PROVIDER_OPENCODE),
            ("groq", &PROVIDER_GROQ),
            ("nvidia", &PROVIDER_NVIDIA),
            ("openrouter", &PROVIDER_OPENROUTER),
            ("google", &PROVIDER_GOOGLE),
        ] {
            assert!(std::ptr::eq(provider_mark(provider), mark), "{provider} mapped to another mark");
        }
        assert!(std::ptr::eq(provider_mark("  GitHub-Copilot "), &PROVIDER_GITHUB_COPILOT), "ids are case-insensitive");
        assert!(std::ptr::eq(provider_mark("a-custom-endpoint"), &PLUG), "an unknown provider falls back");
    }
}
