//! Nexus on Rune: the app state, Core sync glue and the actions. The view is in `ui.rs`.
//!
//! The layout reproduces NSH's desktop shell: a top bar, the project rail, the current project's
//! sessions, session tabs over the timeline, and the composer.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::{AppHandle, Key, KeyEvent, TextEdit, Tx};
use serde_json::{Value, json};

use crate::fmt;
use crate::model::{Applied, Approval, Conn, Model};
use crate::net::{self, SyncMsg};

pub use crate::ui::view;

/// The whole root tree went idle: its own turn ended and no descendant still runs. A root turn that ends while a
/// child runs (`turn_finished`, status `busy`) is not yet done; the later idle without a turn id is, if it was busy.
fn root_turn_finished(event: &Value, owner: Option<&str>, root: Option<&str>, was_busy: bool) -> bool {
    event.get("type").and_then(Value::as_str) == Some("session.status")
        && owner.is_some() && owner == root
        && event.pointer("/data/status").and_then(Value::as_str) == Some("idle")
        && (was_busy || event.pointer("/data/turn_id").and_then(Value::as_str).is_some())
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum LeftTab { Sessions, Files, Git, Search }

/// What the centre column shows.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Centre { Session, Settings }

#[derive(Clone, Debug)]
pub struct Worktree {
    pub path: String,
    pub branch: Option<String>,
    pub main: bool,
}

/// The `Context` / `Pasted text` / `Background shell` detail modal (NSH's `contextDetail` text view).
#[derive(Clone, Debug, PartialEq)]
pub struct TextDetail {
    pub markdown: bool,
    pub title: String,
    pub detail: String,
}

/// The `Subagent done` modal (NSH's `subagentDone`).
#[derive(Clone, Debug, PartialEq)]
pub struct SubagentDoneModal {
    pub text: String,
    pub notice: crate::rows::SubagentNotice,
}

/// The worktree details modal (`session.worktree_info`): the linked checkout, its branch and the main checkout.
#[derive(Clone, Debug)]
pub struct WorktreeInfo {
    pub path: String,
    pub branch: String,
    pub main: String,
}

#[derive(Clone, Debug)]
pub struct CatalogModel {
    pub name: String,
    pub provider: String,
    /// Context window in tokens (0 unknown) and the reasoning efforts it takes.
    pub context: u64,
    pub efforts: Vec<String>,
    /// An external worker's model: subagents only.
    pub zmx: bool,
    pub input_cost: Option<f64>,
    pub output_cost: Option<f64>,
    pub cache_read_cost: Option<f64>,
    /// Prompt sizes where the input price rises (models.dev `tiers`).
    pub tiers: Vec<u64>,
}

/// A prompt pinned to the top of its session's timeline, with room below for the reply.
#[derive(Clone, Debug, Default)]
pub struct PromptAnchor {
    /// The user row key anchored at the top; empty means the session's first user row.
    pub key: String,
    /// Whether the eased opening has finished and the viewport is holding its offset.
    pub eased: bool,
    /// The offset held once eased, recomputed from the session's layout.
    pub hold: Option<f32>,
    /// The reader hand-scrolled away: the anchor stays, the view keeps their offset until they
    /// return to the end and the gesture settles.
    pub suspended: bool,
}

impl PromptAnchor {
    pub fn new(key: impl Into<String>) -> Self { Self { key: key.into(), eased: false, hold: None, suspended: false } }
}

/// The shell visibility zen mode replaces, restored exactly when it ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zen {
    pub left_open: bool,
    pub right_open: bool,
}

pub struct State {
    pub model: Model,
    pub conn: Conn,
    pub handle: AppHandle<State>,
    pub(crate) presence: crate::presence::Throttle,
    pub resync: Arc<AtomicBool>,
    /// The project the rail and the sessions sidebar show.
    pub project: Option<String>,
    /// The rail's General entry is selected: the sessions list shows Manager episodes (it is not a project).
    pub general: bool,
    pub left_open: bool,
    /// Remembered widths of the left and right sidebars, global and stored locally.
    pub left_w: f32,
    pub right_w: f32,
    pub left_tab: LeftTab,
    /// Find in files (the left sidebar Search view), kept when switching sidebar tabs.
    pub find: crate::find_files::FindFiles,
    /// Whole-UI zoom (`Cx::zoom`), browser-like steps; persisted in client preferences.
    pub zoom: f32,
    pub composer_focus_pending: bool,
    /// Until this time (`fmt::now`) a launch that opened the new-session view keeps asking for the composer's focus.
    pub launch_focus_until: Option<f64>,
    pub session_list_focused: bool,
    pub project_rail_focused: bool,
    pub focused_session_row: Option<String>,
    pub focused_rail_project: Option<String>,
    pub answer_focused: bool,
    /// Tab groups (session, file and diff tabs), the focused one owning the composer.
    pub layout: crate::layout::Layout,
    pub layout_store: crate::layout_store::LayoutStore,
    /// Preview tabs, closed-tab stack, MRU order, tab menu and auto-save scheduling.
    pub file_tabs: crate::editor::tabs::TabState,
    /// Files and diffs the tabs show; sessions shown in groups that are not focused.
    pub docs: crate::layout::Docs,
    /// Diff view state: remembered layout, tool-edit docs, collapsed regions and change index.
    pub diff: crate::diff_view::DiffState,
    /// Inline editing of a diff's working-copy right side.
    pub diff_edit: crate::diff_edit::EditState,
    /// Compare pickers and compare tabs.
    pub compare: crate::compare::CompareState,
    pub peers: HashMap<String, crate::model::View>,
    /// Terminal tabs' attachments and screens (docs/terminals.md).
    pub terms: crate::terminal::Terms,
    /// Kernels, background shells and browser tabs (the resources view) and browser screenshots.
    pub resources: crate::resources::Resources,
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    pub live_browser: crate::browser_live::viewer::Viewer,
    /// The `--browser-window` mode's selected tab and newly-seen tabs (`browser_window`).
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    pub browser_window: crate::browser_window::WindowState,
    /// Per-session browser usage/Chrome grant and the Nexus browser window state (`browser_ui`).
    pub browser: crate::browser_ui::BrowserUi,
    /// Native point-and-comment state for live browser panes and the browser window.
    pub browser_comment: crate::browser_comment::Comments,
    /// Project rail hover card state and 120 ms / 3 s timers (`rail_hover`).
    pub rail_hover: crate::rail_hover::RailHover,
    /// Rail `Provider usage` button hover preview (`rail_hover::UsageHover`).
    pub usage_hover: crate::rail_hover::UsageHover,
    /// The turn-details popover opened from a timeline turn footer.
    pub turn_details: crate::ui::TurnDetails,
    /// Desktop sessions sidebar inline filter and Core message matches.
    pub sidebar_query: TextEdit,
    pub sidebar_hits: Option<(String, Vec<(String, String)>)>,
    pub sidebar_search_seq: u64,
    /// The read-only session inspector and its inline search and event-type filters.
    pub inspector: Option<crate::inspector::Inspector>,
    pub projects_overview: Option<crate::projects_overview::Overview>,
    /// The first-run tour.
    pub onboarding: crate::onboarding::Onboarding,
    /// The Manager's desktop dropdown, its typed call and card.
    pub manager_ui: crate::manager::ManagerUi,
    /// The standalone recorder's modal, capture and spool state.
    pub recorder: crate::recorder::Recorder,
    pub inspector_q: TextEdit,
    pub inspector_types: TextEdit,
    /// The right sidebar (session info), the notifications list and the group menu.
    pub right_open: bool,
    /// Zen mode hides the rail, sidebars and top bar and shows only the focused group; the shell
    /// state it replaced is restored when it ends. Never persisted.
    pub zen: Option<Zen>,
    /// The right sidebar shows its Inspector section (`inspector.toggle_panel`), and that section's Steps page.
    pub right_inspector: bool,
    pub inspector_panel: Option<(String, Value)>,
    pub notifications_open: bool,
    /// The "Needs me" list, and the results already reported seen (root to `attention.since`).
    pub needs: Option<crate::needs::NeedsList>,
    pub needs_reported: std::collections::HashMap<String, f64>,
    pub group_menu: Option<u32>,
    /// The Manager's state (`GET /api/manager`).
    pub manager: Option<Value>,
    /// Provider usage (`GET /api/usage`) while the popup is open, and dictation's microphone.
    pub usage: Option<Value>,
    pub usage_open: bool,
    /// The first read is in flight; a later failure leaves the last snapshot in `usage`.
    pub usage_loading: bool,
    pub usage_error: Option<String>,
    /// The `/btw` side question, while its live modal is open.
    pub btw: Option<crate::btw::Btw>,
    /// The Automations list (`automations.open`): its data, selection and delete confirmation.
    pub automations: crate::automations::Automations,
    /// The ticket board (`board.open`), its scope, list, selection and rail count.
    pub board: crate::board::Board,
    /// The measured width of the Board tab's pane (for its ticket panel layout).
    pub board_width: f32,
    /// The New ticket dialog (`ticket.new`).
    pub ticket_new: crate::ticket_new::TicketNew,
    /// The new-session composer's schedule mode (`schedule.open`).
    pub schedule: crate::schedule::Schedule,
    /// The Scheduled messages dialog (`scheduled.open`): pending and failed sends of all projects.
    pub scheduled: crate::scheduled::Scheduled,
    /// The sidebar's Scheduled group: the current project's pending sends.
    pub scheduled_sidebar: crate::scheduled::Sidebar,
    /// Ids of every pending or failed scheduled send, and how many automations exist; the rail shows its Scheduled
    /// and Automations buttons only when these are non-empty.
    pub rail_scheduled: HashSet<String>,
    pub rail_automations: usize,
    /// Failed scheduled sends already announced, by id.
    pub scheduled_failed_notified: HashSet<String>,
    /// Sessions whose current failed turn was already announced (so its idle does not also say finished).
    pub failed_notified: HashSet<String>,
    pub voice: crate::voice::Voice,
    /// Offline wake word (plan 83): settings, Core lease and native listener.
    pub wake: crate::wake::Wake,
    pub dictation_fx: crate::compose::DictationFx,
    pub system_reduced_motion: std::cell::Cell<bool>,
    pub show_archived: bool,
    pub show_automation_runs: bool,
    pub draft: TextEdit,
    /// Drafts saved when focus leaves a session, so a peer composer shows that session's own text.
    pub drafts: HashMap<String, TextEdit>,
    /// New-session composer text per layout scope, the scopes whose draft tab exists, and the one whose
    /// text the live composer holds (see `new_draft.rs`).
    pub new_drafts: HashMap<String, crate::new_draft::SavedDraft>,
    /// The collapsed pastes and images that belong with each saved draft: a session id, or `new:<scope>`.
    pub draft_attach: HashMap<String, (Vec<crate::compose::Paste>, Vec<crate::compose::Image>)>,
    pub draft_tabs: std::collections::HashSet<String>,
    pub draft_active: std::collections::HashSet<String>,
    pub new_draft_scope: Option<String>,
    /// Images of a restored draft that were not kept across a restart.
    pub new_draft_lost: usize,
    /// The measured width of each group's peer composer (the provider joins the row at 560 px).
    pub peer_widths: HashMap<u32, f32>,
    pub sending: bool,
    /// A send waiting for dictation's final transcript: the composer mode to send once it commits.
    pub send_after_dictation: Option<String>,
    pub notice: Option<String>,
    /// Toasts, notification history, banners and the last `/api/info` state (see `alerts.rs`).
    pub alerts: crate::alerts::Alerts,
    /// Starts waiting for Core's acknowledgement, and the last refusal, by session id.
    pub pending: HashMap<String, crate::alerts::PendingTurn>,
    pub pending_failed: HashMap<String, String>,
    /// Locally sent messages Core has not confirmed yet, FIFO per session.
    pub pending_rows: HashMap<String, Vec<crate::compose::PendingMessage>>,
    pub pending_row_seq: u64,
    /// Message and input ids already matched to a local row by identity.
    pub pending_confirmed: std::collections::HashSet<String>,
    /// Recent `(turn_id or input_id, confirming id)` pairs, and each session's last busy turn.
    pub pending_seen: std::collections::VecDeque<(String, String)>,
    pub pending_turn_ids: HashMap<String, String>,
    /// The provider retry history dialog's text, while open.
    pub retry_detail: Option<String>,
    /// The native Core connection screen (see `connect_ui.rs`).
    pub connect: crate::connect_ui::Connect,
    /// The launch splash's start time and readiness.
    pub splash: crate::splash::Splash,
    /// Tool rows the user opened, by row key.
    pub open_tools: HashSet<String>,
    /// Activity groups and thoughts the user opened or closed against their default, by row key.
    pub toggled: HashSet<String>,
    /// Bumped by every open/close, so memoised rows rebuild.
    pub ui_version: u64,
    /// Expand/collapse animation of activity groups: see `crate::group_motion`.
    pub groups: crate::group_motion::Groups,
    /// Question cards: each request's picks, free text and page (`crate::ask`).
    pub asks: crate::ask::Asks,
    /// Requests whose reply is in flight.
    pub answering: HashSet<String>,
    pub dark: Option<bool>,
    /// Effective dark-mode flag last observed by `ui::view` (used when `dark` is `None` / system).
    pub resolved_dark: std::cell::Cell<bool>,
    /// Core's worktree listing per project, for the sessions' `⌥ branch`.
    pub worktrees: HashMap<String, Vec<Worktree>>,
    /// A session opened while its project's worktrees were unknown: it is opened again once the saved
    /// layout can be installed, which would otherwise replace its tab.
    pending_open: Option<String>,
    /// Model catalog: ref (`provider/id`) to display name and provider.
    pub catalog: HashMap<String, CatalogModel>,
    /// Catalog refs in Core's order (the model picker's order).
    pub catalog_order: Vec<String>,
    /// Where `GET /api/model` says the catalog came from (the Providers page's label).
    pub catalog_source: String,
    /// The new-session view's choices, sent with the session it creates.
    pub draft_choice: crate::pickers::DraftChoice,
    /// The composer's inline picker (model, agent or effort), while open.
    pub picker: Option<crate::pickers::Picker>,
    /// The picker a click outside just closed, and when: the same click on its chip must not reopen it.
    pub picker_dismissed: Option<(crate::pickers::Kind, f64)>,
    /// Stands in for the picker's filter while the picker is closed but its input is still being torn down.
    pub picker_idle_query: TextEdit,
    /// Context use per session: (used, window).
    pub context: HashMap<String, (u64, u64)>,
    /// Whether each context reading is Core's measured request (`exact`) or an estimate.
    pub context_exact: HashMap<String, bool>,
    pub context_usage: HashMap<String, crate::composer_usage::UsageSummary>,
    pub context_popover: bool,
    pub context_breakdown: Option<Value>,
    pub context_popover_session: Option<String>,
    pub context_breakdown_seq: u64,
    pub context_breakdown_failed: bool,
    /// Bumped when events of the open conversation may have been missed; see [`load_shown`].
    pub history_epoch: u64,
    /// The handshake's `/api/info`, applied when its stream goes live.
    sync_info: Option<Value>,
    pub saved_list: crate::saved_list::SavedList,
    pub saved_drafts: crate::saved_drafts::SavedDrafts,
    /// A trigger asked for the selected session's conversation and nothing has answered it yet.
    pub load_wanted: bool,
    /// Live deltas were applied without a rebuild; the next poll draws them.
    pub deltas_undrawn: bool,
    pub home: String,
    /// Wall clock, refreshed every second by `poll` (relative times, the Working timer).
    pub now: f64,
    /// The session switcher (⌘K), while open.
    pub switcher: Option<crate::panes::Switcher>,
    pub files: crate::panes::Files,
    pub scm: crate::scm::Scm,
    pub git_log: crate::git_history::Histories,
    pub centre: Centre,
    pub settings_section: String,
    /// `GET /api/config` (values, revision), and what Settings reads besides it.
    pub config: Option<Value>,
    pub settings_data: HashMap<&'static str, Value>,
    pub lsp: crate::lsp_settings::Lsp,
    pub settings_text: HashMap<String, TextEdit>,
    /// Settings' search field and the picker row whose menu is open.
    pub settings_search: TextEdit,
    pub settings_select: Option<String>,
    pub settings_confirm: Option<String>,
    pub provider_detail: Option<String>,
    pub provider_connect_picker: bool,
    pub provider_key: TextEdit,
    pub provider_keying: bool,
    pub provider_logins: HashMap<String, Value>,
    pub account_ui: crate::accounts::Ui,
    pub saved_prefs: String,
    pub palette: Option<crate::commands::Palette>,
    /// A finished timeline text selection and its session/group (`quote_selection`).
    pub quote: crate::quote_selection::QuoteSelection,
    /// Quick Open (`files.quick_open`), while open.
    pub quick_open: Option<crate::quick_open::QuickOpen>,
    pub rename: Option<(String, TextEdit)>,
    /// The typed-path fallback for `project.add`: the picker's error (empty when the picker was
    /// never tried) and the path being typed.
    pub project_add: Option<(String, TextEdit)>,
    pub confirm: Option<crate::commands::Confirm>,
    /// Timeline detail (`ui.detail`): low, medium or high.
    pub detail: String,
    /// The draft's collapsed pastes and images, the pending inputs, and the slash list's row.
    pub pastes: Vec<crate::compose::Paste>,
    pub images: Vec<crate::compose::Image>,
    pub image_edit: Option<crate::image_edit::ImageEdit>,
    pub inputs: crate::compose::Inputs,
    pub slash_idx: usize,
    /// This project's prompt history, ↑ recall, the `@` completion, the selected pending row and
    /// the Ctrl+R search dialog.
    pub history: crate::compose::History,
    pub recall: Option<crate::compose::Recall>,
    pub mention: Option<crate::compose::Mention>,
    pub mention_dismissed: Option<String>,
    pub pending_sel: Option<String>,
    pub editing: Option<crate::compose::Editing>,
    pub focus_composer_pending: bool,
    pub history_search: Option<crate::compose::HistorySearch>,
    /// Decodes image attachments for the composer's previews (installed in `AppSpec::setup`).
    pub image_cache: Option<rune::ImageCache>,
    pub timeline_images: crate::timeline_images::Images,
    /// The Mermaid diagram open full screen, with its zoom.
    pub diagram_view: crate::diagram_view::DiagramView,
    /// Markdown images in timeline text (`![alt](src)`), loaded per session and source.
    pub markdown_images: crate::timeline_images::MarkdownImages,
    /// Inline-code path existence answers, cached per app session (`markdown_links`).
    pub path_links: crate::markdown_links::PathCache,
    /// Folded turns of the open session (`turn:<n>`).
    pub folded: HashSet<String>,
    /// The user row `turn.prev`/`turn.next` step from, by session id.
    pub turn_cursor: HashMap<String, String>,
    /// The fold key (`turn:<n>`) of the focused user row, by session id.
    pub fold_cursor: HashMap<String, String>,
    /// The waiting card's selected approval/question (`waiting.next`/`prev`).
    pub wait_idx: usize,
    /// A deny-with-note prompt: the approval id and its note.
    pub wait_note: Option<(String, TextEdit)>,
    /// The `turn.go_to` picker, while open.
    pub turn_picker: Option<crate::commands::TurnPicker>,
    /// The General New conversation picker, while open.
    pub general_picker: Option<crate::general_agents::PickerState>,
    pub general_edit: crate::general_edit::Editor,
    /// Each timeline's measured layout for the message rail and scroll bar, by scroll key.
    pub rail: HashMap<String, crate::timeline_rail::Measure>,
    pub timeline_scrolls: std::rc::Rc<std::cell::RefCell<crate::scroll_follow::Memory>>,
    /// Sessions whose timeline is anchored on a sent prompt (first or later) until released.
    pub first_prompt_sessions: HashSet<String>,
    /// The anchored user message and easing/hold state for each anchored session.
    pub prompt_anchors: HashMap<String, PromptAnchor>,
    pub first_prompt_animated: HashSet<String>,
    /// The message whose sticky header is currently held, by timeline and message key.
    pub sticky_pinned: HashSet<String>,
    /// Timelines with a scroll gesture in progress; their accessible sticky bars wait for the settle.
    pub scroll_active: HashSet<String>,
    /// When each scrolling timeline next needs a view rebuild for its rail marks, by scroll key.
    pub scroll_settle: HashMap<String, f64>,
    /// After a scroll, when the quiet scroll bar starts fading and when it goes, by scroll key.
    pub scroll_fade: HashMap<String, [f64; 2]>,
    /// `appearance.turn_rail`, `appearance.scrollbar` and `appearance.anchor_prompt` (client preferences, on by default).
    pub rail_on: bool,
    pub anchor_prompt_on: bool,
    /// The sidebar row menu (right-click), while open.
    pub row_menu: Option<crate::row_menu::RowMenu>,
    /// The timeline row menu (right-click) and the last focused row's copy actions.
    pub timeline_menu: Option<crate::timeline_menu::Menu>,
    /// The link context menu (right-click on a timeline or tool-output link).
    pub link_menu: Option<crate::markdown_links::LinkMenu>,
    pub row_focus: Option<crate::timeline_menu::Focus>,
    /// Persistent timeline copy controls confirmed by the clipboard backend, keyed per control.
    pub copy_feedback: HashMap<String, u64>,
    pub copy_feedback_seq: u64,
    /// The worktree details modal, while open.
    pub worktree_info: Option<WorktreeInfo>,
    /// The notice/pasted-text/chip detail dialog, while open.
    pub text_detail: Option<TextDetail>,
    /// The `Subagent done` notice dialog, while open.
    pub subagent_done: Option<SubagentDoneModal>,
    /// The new-session view's starting-context preview and its switches.
    pub draft_ctx: crate::draft_context::DraftCtx,
    pub context_widths: std::collections::HashMap<String, f32>,
    /// Open entry details (starting-context cards and the Tools/Skills/MCP detail modal).
    pub entry_ui: crate::entry_list::EntryUi,
    /// The Tools/Skills/MCP detail modal, while open.
    pub context_detail: Option<crate::context_detail::ContextDetail>,
    /// `/learn`'s scope picker, fetch or checklist.
    pub learn: Option<crate::learn::Learn>,
    /// Open files' editable buffers and the find bar.
    pub editor: crate::editor::Editor,
    /// Breadcrumb path dropdowns for source and media tabs.
    pub breadcrumbs: crate::breadcrumbs::Breadcrumbs,
    /// Per-tab media viewer state (image zoom/pan and stage size).
    pub media: crate::media_view::MediaState,
    /// Local files opened through the native picker; only these paths are readable or writable.
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    pub local_files: crate::local_file::LocalFiles,
    pub git_ui: crate::git_actions::GitUi,
    pub(crate) line_git: crate::line_git::LineGit,
    /// Where a dragged tab would drop on a group's body (group id, zone), while it hovers.
    pub drop_hint: Option<(u32, crate::layout::Zone)>,
    /// Where a dragged tab would be inserted in a group's strip (group id, index), while it hovers.
    pub strip_hint: Option<(u32, usize)>,
    /// The tab whose strip cell is under the pointer, keyed `{group}:{tab}`; its close button shows.
    pub tab_hover: Option<String>,
    /// A tab activation whose strip cell should be scrolled into view.
    pub tab_reveal: Option<(u32, usize)>,
    pub scrollbar_on: bool,
    /// For each open root session tab (by root session id), the currently viewed session in that tab
    /// (either the root itself or a descendant subagent).
    /// The phone client's state, and whether the last frame was phone-width (set by the view).
    pub phone: crate::phone::Phone,
    pub phone_layout: std::cell::Cell<bool>,
    /// How many split groups the centre is hiding because the window is below the layout's minimum size.
    pub hidden_groups: std::cell::Cell<usize>,
    /// The id Core issued the open event stream; the Manager's call is held by it.
    pub stream_id: Option<String>,
    /// The composer activity rule's frame clock.
    pub activity: crate::activity::Activity,
    /// The runtime frame clock (seconds), so UI timeouts follow the frame clock in headless runs.
    pub frame_clock: f64,
    /// The web Mermaid readiness the view was last built for.
    pub diagram_generation: u64,
    /// When the Ctrl+X leader expires (frame clock seconds), while armed.
    pub leader_until: Option<f64>,
    /// The focused field to hand focus back to after a leader sequence (the web blurs it).
    pub leader_focus: Option<String>,
}

impl State {
    pub fn new(handle: AppHandle<State>) -> State {
        let sidebars = crate::layout_store::load_sidebars();
        let mut state = State {
            model: Model::default(),
            conn: Conn::Connecting,
            handle,
            presence: Default::default(),
            resync: Arc::new(AtomicBool::new(false)),
            project: None,
            general: false,
            left_open: true,
            left_w: sidebars.left,
            right_w: sidebars.right,
            zoom: 1.0,
            composer_focus_pending: false,
            launch_focus_until: None,
            session_list_focused: false,
            project_rail_focused: false,
            focused_session_row: None,
            focused_rail_project: None,
            answer_focused: false,
            left_tab: LeftTab::Sessions,
            find: Default::default(),
            layout: Default::default(),
            layout_store: Default::default(),
            file_tabs: Default::default(),
            docs: Default::default(),
            diff: Default::default(),
            peers: HashMap::new(),
            terms: crate::terminal::Terms::new(),
            right_open: false,
            zen: None,
            right_inspector: false,
            inspector_panel: None,
            notifications_open: false,
            needs: None,
            needs_reported: Default::default(),
            group_menu: None,
            manager: None,
            resources: Default::default(),
            #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
            live_browser: Default::default(),
            #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
            browser_window: Default::default(),
            browser: Default::default(),
            browser_comment: Default::default(),
            rail_hover: Default::default(),
            usage_hover: Default::default(),
            turn_details: Default::default(),
            sidebar_query: TextEdit::new(""),
            sidebar_hits: None,
            sidebar_search_seq: 0,
            inspector: None,
            projects_overview: None,
            onboarding: Default::default(),
            manager_ui: Default::default(),
            recorder: Default::default(),
            inspector_q: TextEdit::new(""),
            inspector_types: TextEdit::new(""),
            usage: None,
            usage_open: false,
            usage_loading: false,
            usage_error: None,
            btw: None,
            automations: Default::default(),
            board: Default::default(),
            board_width: 0.0,
            ticket_new: Default::default(),
            schedule: Default::default(),
            scheduled: Default::default(),
            scheduled_sidebar: Default::default(),
            rail_scheduled: HashSet::new(),
            rail_automations: 0,
            scheduled_failed_notified: HashSet::new(),
            failed_notified: HashSet::new(),
            voice: Default::default(),
            wake: Default::default(),
            dictation_fx: Default::default(),
            system_reduced_motion: std::cell::Cell::new(false),
            show_archived: false,
            show_automation_runs: false,
            draft: TextEdit::new(""),
            drafts: HashMap::new(),
            new_drafts: HashMap::new(),
            draft_attach: HashMap::new(),
            draft_tabs: Default::default(),
            draft_active: Default::default(),
            new_draft_scope: None,
            new_draft_lost: 0,
            peer_widths: HashMap::new(),
            sending: false,
            send_after_dictation: None,
            notice: None,
            alerts: Default::default(),
            pending: HashMap::new(),
            pending_failed: HashMap::new(),
            pending_rows: HashMap::new(),
            pending_row_seq: 0,
            pending_confirmed: Default::default(),
            pending_seen: Default::default(),
            pending_turn_ids: Default::default(),
            retry_detail: None,
            connect: Default::default(),
            splash: Default::default(),
            open_tools: HashSet::new(),
            toggled: HashSet::new(),
            ui_version: 0,
            groups: Default::default(),
            asks: Default::default(),
            answering: HashSet::new(),
            dark: None,
            resolved_dark: std::cell::Cell::new(true),
            worktrees: HashMap::new(),
            pending_open: None,
            catalog: HashMap::new(),
            catalog_order: Vec::new(),
            catalog_source: String::new(),
            draft_choice: Default::default(),
            picker: None,
            picker_dismissed: None,
            picker_idle_query: TextEdit::new(""),
            context: HashMap::new(),
            context_exact: HashMap::new(),
            context_usage: HashMap::new(),
            context_popover: false,
            context_breakdown: None,
            context_popover_session: None,
            context_breakdown_seq: 0,
            context_breakdown_failed: false,
            history_epoch: 0,
            sync_info: None,
            saved_list: Default::default(),
            saved_drafts: Default::default(),
            load_wanted: false,
            deltas_undrawn: false,
            #[cfg(not(target_arch = "wasm32"))]
            home: std::env::var("HOME").unwrap_or_default(),
            #[cfg(target_arch = "wasm32")]
            home: String::new(),
            now: fmt::now(),
            switcher: None,
            files: Default::default(),
            scm: Default::default(),
            git_log: Default::default(),
            centre: Centre::Session,
            settings_section: "appearance".into(),
            config: None,
            settings_data: HashMap::new(),
            lsp: Default::default(),
            settings_text: HashMap::new(),
            settings_search: TextEdit::new(""),
            settings_select: None,
            settings_confirm: None,
            provider_detail: None,
            provider_connect_picker: false,
            provider_key: TextEdit::new(""),
            provider_keying: false,
            provider_logins: HashMap::new(),
            account_ui: Default::default(),
            saved_prefs: String::new(),
            palette: None,
            quote: crate::quote_selection::QuoteSelection::default(),
            quick_open: None,
            rename: None,
            project_add: None,
            confirm: None,
            detail: "medium".into(),
            pastes: Vec::new(),
            images: Vec::new(),
            image_edit: None,
            inputs: Default::default(),
            slash_idx: 0,
            history: Default::default(),
            recall: None,
            mention: None,
            mention_dismissed: None,
            pending_sel: None,
            editing: None,
            focus_composer_pending: false,
            history_search: None,
            image_cache: None,
            timeline_images: Default::default(),
            diagram_view: Default::default(),
            markdown_images: Default::default(),
            path_links: Default::default(),
            folded: HashSet::new(),
            turn_cursor: HashMap::new(),
            fold_cursor: HashMap::new(),
            wait_idx: 0,
            wait_note: None,
            turn_picker: None,
            general_picker: None,
            general_edit: Default::default(),
            rail: HashMap::new(),
            timeline_scrolls: Default::default(),
            first_prompt_sessions: HashSet::new(),
            prompt_anchors: HashMap::new(),
            first_prompt_animated: HashSet::new(),
            sticky_pinned: HashSet::new(),
            scroll_active: HashSet::new(),
            scroll_settle: HashMap::new(),
            scroll_fade: HashMap::new(),
            rail_on: true,
            anchor_prompt_on: true,
            row_menu: None,
            timeline_menu: None,
            link_menu: None,
            row_focus: None,
            copy_feedback: HashMap::new(),
            copy_feedback_seq: 0,
            worktree_info: None,
            text_detail: None,
            subagent_done: None,
            draft_ctx: Default::default(),
            context_widths: Default::default(),
            entry_ui: Default::default(),
            context_detail: None,
            learn: None,
            editor: Default::default(),
            breadcrumbs: Default::default(),
            media: Default::default(),
            diff_edit: Default::default(),
            compare: Default::default(),
            #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
            local_files: Default::default(),
            git_ui: Default::default(),
            line_git: Default::default(),
            drop_hint: None,
            strip_hint: None,
            tab_hover: None,
            tab_reveal: None,
            scrollbar_on: true,
            phone: Default::default(),
            phone_layout: std::cell::Cell::new(false),
            hidden_groups: std::cell::Cell::new(0),
            stream_id: None,
            activity: Default::default(),
            frame_clock: 0.0,
            diagram_generation: 0,
            leader_until: None,
            leader_focus: None,
        };
        crate::settings::restore_prefs(&mut state);
        state.layout.ensure_board(state.board.open);
        #[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
        crate::compose::dictation_test_fixture(&mut state);
        // Mobile with no saved address opens Connect first: the phone's screen, or the desktop one on a tablet.
        if crate::net::needs_connect() {
            state.phone.connect.open = true;
            crate::connect_ui::open(&mut state);
        }
        state
    }

    /// The phone client is showing (the window is phone-width): commands and keys stay off desktop surfaces.
    pub fn is_phone(&self) -> bool { self.phone_layout.get() }

    /// A model ref's display name from the catalog, else its bare id.
    pub fn model_name(&self, r: &str) -> String {
        let name = self.plain_model_name(r);
        match crate::accounts::ref_account(self, r) {
            Some(account) => format!("{name} · {account}"),
            None => name,
        }
    }

    /// The model's name alone, for places that show its provider beside it.
    pub fn plain_model_name(&self, r: &str) -> String {
        let bare = r.rsplit('/').next().unwrap_or(r);
        self.catalog.get(r).or_else(|| self.catalog.values().find(|m| m.name == bare))
            .map(|m| m.name.clone()).unwrap_or_else(|| bare.to_owned())
    }

    /// `ui.time_format`: `24h` (the default) unless Core says `12h` or `system`.
    pub fn time_format(&self) -> &str {
        self.config.as_ref().and_then(|c| c.pointer("/values/ui/time_format")).and_then(Value::as_str)
            .filter(|v| matches!(*v, "12h" | "system")).unwrap_or("24h")
    }

    /// The branch (or linked checkout folder) a session works in.
    pub fn branch_of(&self, project: &str, directory: &str) -> Option<String> {
        let trees = self.worktrees.get(project)?;
        let dir = directory.trim_end_matches('/');
        let tree = trees.iter().filter(|t| dir == t.path.trim_end_matches('/') || dir.starts_with(&format!("{}/", t.path.trim_end_matches('/'))))
            .max_by_key(|t| t.path.len())?;
        tree.branch.clone().or_else(|| (!tree.main).then(|| tree.path.trim_end_matches('/').rsplit('/').next().unwrap_or("worktree").to_owned()))
    }

    /// A session row's checkout: its label and whether it is a linked worktree. A directory in none of the
    /// project's listed checkouts (a worktree of a submodule or of another repository) goes by its folder name.
    pub fn row_checkout(&self, project: &str, directory: &str) -> Option<(String, bool)> {
        let trim = |p: &str| p.trim_end_matches('/').to_owned();
        let within = |dir: &str, root: &str| dir == root || dir.starts_with(&format!("{root}/"));
        let dir = trim(directory);
        let trees = self.worktrees.get(project).filter(|trees| !trees.is_empty())?;
        if let Some(tree) = trees.iter().filter(|t| within(&dir, &trim(&t.path))).max_by_key(|t| t.path.len()) {
            return self.branch_of(project, directory).map(|label| (label, !tree.main));
        }
        let root = trim(&self.model.projects.get(project)?.path);
        if within(&dir, &root) { return None; }
        dir.rsplit('/').next().filter(|name| !name.is_empty()).map(|name| (name.to_owned(), true))
    }

    /// [`Self::row_checkout`] where a row says so: not for the project's own checkout on its main branch.
    pub fn row_place(&self, project: &str, directory: &str) -> Option<(String, bool)> {
        self.row_checkout(project, directory).filter(|(label, linked)| *linked || !main_branch(label))
    }

    pub fn toggle(&mut self, key: &str) {
        if !self.toggled.remove(key) { self.toggled.insert(key.to_owned()); }
        self.ui_version += 1;
    }

    pub fn is_open(&self, key: &str, default: bool) -> bool { default != self.toggled.contains(key) }

    /// Current Core connection state for UI and composer gating.
    pub fn connection(&self) -> &Conn { &self.conn }

    /// True while Core's event stream is live and mutations can be sent.
    pub fn is_live(&self) -> bool { self.conn == Conn::Live }

    /// Short status word and read-only composer notice while disconnected.
    pub fn connection_status(&self) -> Option<(&'static str, &'static str)> {
        match &self.conn {
            Conn::Live => None,
            Conn::Connecting if self.saved_list.showing => Some(("connecting", "Updating…")),
            Conn::Connecting => Some(("connecting", "Connecting to Core…")),
            Conn::Offline(why) if why.starts_with("reconnecting:") => {
                Some(("reconnecting", "Offline — reconnecting…"))
            }
            Conn::Offline(_) => Some(("offline", "Core is offline: read-only")),
            Conn::Incompatible { .. } => Some(("incompatible", "Core speaks a different API major; nothing is sent until it changes")),
        }
    }
}

// --------------------------------------------------------------------------------------- sync glue

pub fn start(s: &mut State) {
    net::init_target();
    crate::saved_list::load(s);
    crate::phone_push::install(s);
    crate::os_notify::install(&s.handle);
    #[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
    if let Ok(demo) = std::env::var("NEXUS_RUNE_TOASTS_TEST") {
        let now = s.now;
        s.alerts.push(crate::alerts::Level::Success, "Model catalog refreshed", None, now);
        if demo == "dedup" {
            s.alerts.push(crate::alerts::Level::Success, "Model catalog refreshed", None, now);
        }
        s.alerts.push(crate::alerts::Level::Info, "Resynced with Core: cursor rejected", Some("s1".into()), now);
        s.alerts.push(crate::alerts::Level::Warning, "The file changed on disk: reload before saving", None, now);
        s.alerts.push(crate::alerts::Level::Error, "Answer failed: Core refused the reply", Some("s1".into()), now);
        s.alerts.push(crate::alerts::Level::Info, "Project smoke added", None, now);
    }
    net::start_sync(s.handle.clone(), s.resync.clone(), on_sync, |s: &mut State| {
        s.deltas_undrawn |= s.is_phone();
        s.is_phone()
    });
    crate::recorder::recover_at_launch(s);
}

/// Called every frame: keeps `now` current to the second.
pub fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    // A pending-turn or pull-to-refresh timeout that flips this frame must rebuild the view even
    // when the wall-clock second did not tick (headless catch-up steps the frame clock faster).
    let timers = timer_visible(s, s.frame_clock) != timer_visible(s, clock);
    s.frame_clock = clock;
    let deltas = std::mem::take(&mut s.deltas_undrawn);
    // A diagram laid out off-thread only wakes the app: rebuild, so it is drawn (and within its deadline).
    let generation = rune_kit::mermaid::web_ready_generation();
    let diagrams = std::mem::replace(&mut s.diagram_generation, generation) != generation;
    let reduced = s.system_reduced_motion.get() || crate::activity::config_reduced_motion(s.config.as_ref());
    let selected = s.model.selected();
    let groups_moving = crate::group_motion::step(s, clock, tx);
    let animating = s.rail.get("timeline").is_some_and(|m| (m.first_spacer > 0.0 || m.content_h > m.view_h)
        && m.first_animation.as_ref().is_some_and(|(id, done)| !done && selected == Some(id.as_str()) && s.first_prompt_sessions.contains(id)));
    if animating {
        let manual_scroll = s.timeline_scrolls.borrow_mut().take_manual("timeline");
        let m = s.rail.get_mut("timeline").expect("checked above");
        if manual_scroll {
            // A hand scroll during the eased opening suspends the anchor where it is.
            if let Some((id, _)) = &m.first_animation {
                let anchor = (m.content_h - m.view_h).max(0.0);
                let a = s.prompt_anchors.entry(id.clone()).or_default();
                a.eased = true;
                a.suspended = true;
                a.hold = Some(anchor);
            }
            m.first_animation = None;
            m.first_motion = None;
            m.first_hold = None;
        } else {
            let offset = m.offset();
            let (start, from) = *m.first_motion.get_or_insert((clock, offset));
            let t = if reduced { 1.0 } else { ((clock - start) / 0.3).clamp(0.0, 1.0) };
            if t >= 1.0 {
                if let Some((_, done)) = &mut m.first_animation { *done = true; }
                m.first_motion = None;
                // Short reply: hold this offset from now on instead of following the bottom.
                // Longer already: the first message cannot stay at the top, so follow normally.
                if m.first_spacer > 0.5 {
                    let anchor = (m.content_h - m.view_h).max(0.0);
                    if let Some((id, _)) = &m.first_animation {
                        m.first_hold = Some((id.clone(), anchor));
                        let a = s.prompt_anchors.entry(id.clone()).or_default();
                        a.eased = true;
                        a.hold = Some(anchor);
                    }
                    tx.scroll_to_y("timeline", anchor);
                } else if let Some((id, _)) = &m.first_animation {
                    s.first_prompt_sessions.remove(id);
                    s.prompt_anchors.remove(id);
                    tx.scroll_to_bottom_instant("timeline");
                }
            } else {
                let progress = 1.0 - (1.0 - t).powi(3);
                let target = (m.content_h - m.view_h).max(0.0);
                tx.scroll_to_y("timeline", from + (target - from) * progress as f32);
                tx.wake_after(std::time::Duration::from_millis(16));
            }
            return true;
        }
    }
    if std::mem::take(&mut s.focus_composer_pending) { tx.focus("composer", true); }
    // Android never focuses the composer by itself: the on-screen keyboard would cover half the tablet.
    if std::mem::take(&mut s.composer_focus_pending) && !s.is_phone() && !cfg!(target_os = "android") {
        tx.focus_when_shown("composer", true);
    }
    // Launch settles over a few frames (the catalog, config and draft answers rebuild the view), which can
    // drop the focus the composer was given: ask again until the user has focused something else.
    if let Some(until) = s.launch_focus_until {
        if crate::fmt::now() >= until || s.model.selected().is_some() || s.picker.is_some() { s.launch_focus_until = None; }
        else if tx.focused().is_none() { tx.focus_when_shown("composer", true); }
    }
    // After the composer's own request: a question in view takes the keys instead.
    if let Some((gid, at)) = s.tab_reveal.take() {
        if let Some(tab) = s.layout.group(gid).and_then(|g| g.tabs.get(at)) {
            let key = crate::ui::tab_key(tab);
            tx.scroll_into_view_in(format!("tab-strip-{gid}"), key);
        }
    }
    crate::ask::sync(s, tx);
    crate::line_git::sync(s);
    let before = (s.alerts.toasts.len(), s.alerts.detail.is_some(), s.alerts.dismissed.len(), s.retry_detail.is_some());
    crate::alerts::flush_notice(s);
    s.alerts.expire(s.now, None);
    crate::alerts::poll_info(s, false);
    let splash = crate::splash::poll(s, clock, reduced, tx);
    let alerts = before != (s.alerts.toasts.len(), s.alerts.detail.is_some(), s.alerts.dismissed.len(), s.retry_detail.is_some());
    let activity = crate::activity::poll(s, clock, tx);
    let rail_hover = s.rail_hover.poll(clock, tx);
    let usage_hover = s.usage_hover.poll(clock, tx);
    let turn_details = s.turn_details.poll(clock, tx);
    crate::settings::save_changed_prefs(s);
    crate::layout_store::save(s);
    let tabs_changed = crate::editor::tabs::poll(s, clock, tx);
    let changes_changed = crate::editor::changes::poll(s, clock);
    crate::draft_context::ensure(s);
    crate::compose::load_history(s);
    load_shown(s);
    crate::saved_list::poll(s);
    crate::saved_drafts::poll(s);
    crate::compose::refresh_mention(s);
    let panes_changed = crate::panes::poll_watch(s, tx);
    crate::timeline_images::poll(s);
    crate::timeline_images::poll_markdown(s);
    let videos = crate::editor::poll_videos(s, clock, tx);
    crate::media_view::poll(s, tx);
    end_zen_for_hidden_surface(s);
    if !s.is_phone() { crate::resources::poll(s); }
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    let browser_live = {
        let ids = s.layout.groups.iter().filter_map(|g| g.active_tab()).filter_map(|tab| match tab {
            crate::layout::Tab::Browser(id) if s.resources.tabs.iter().any(|t| t.id == *id && t.browser == "nexus" && t.mode != "chrome") => Some(id.clone()), _ => None,
        }).collect::<Vec<_>>();
        crate::browser_live::viewer::poll(s, tx, &ids)
    };
    #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
    let browser_live = false;
    let browser_comment = crate::browser_comment::poll(s, tx);
    crate::inspector::poll(s);
    crate::onboarding::poll(s);
    let manager = crate::manager::poll(s, clock, tx);
    crate::recorder::poll(s);
    crate::recorder_ui::poll_quit(s, tx);
    crate::btw::poll(s, fmt::now());
    crate::voice::poll_dictation(s);
    crate::wake::poll(s);
    if !s.draft.text.is_empty() || !s.images.is_empty() { s.pending_sel = None; }
    crate::new_draft::sync(s);
    let n = fmt::now();
    let gesture = s.voice.option_gesture.poll(n, s.voice.recording.is_some());
    option_action(s, gesture);
    if s.voice.recording.is_none() && let Some(deadline) = s.voice.option_gesture.deadline() {
        tx.wake_after(std::time::Duration::from_secs_f64((deadline - n).max(0.001)));
    }
    let dictation_changed = crate::compose::poll_dictation_fx(s, n, tx);
    schedule_tick(s, n, clock, tx);
    let settled: Vec<String> = s.scroll_settle.iter().filter(|(_, at)| **at <= n).map(|(k, _)| k.clone()).collect();
    for scope in &settled {
        s.scroll_settle.remove(scope);
        s.scroll_active.remove(scope);
        if scope == "timeline" {
            let Some(id) = s.model.selected().map(str::to_owned) else { continue };
            let follow = s.timeline_scrolls.borrow().sessions.get(&id).is_some_and(|p| p.follow);
            let suspended = s.prompt_anchors.get(&id).is_some_and(|a| a.suspended);
            if follow && suspended && s.first_prompt_sessions.contains(&id) {
                if let Some(m) = s.rail.get_mut("timeline") {
                    let anchor = (m.content_h - m.view_h).max(0.0);
                    m.first_hold = Some((id.clone(), anchor));
                    if let Some(a) = s.prompt_anchors.get_mut(&id) {
                        a.suspended = false;
                        a.eased = true;
                        a.hold = Some(anchor);
                    }
                    tx.scroll_to_y("timeline", anchor);
                }
            }
        }
    }
    if !settled.is_empty() {
        // Rail marks and the accessible sticky header follow the gesture's end with one rebuild;
        // the bars themselves moved through live values while it ran.
        return true;
    }
    let bars: Vec<String> = s.rail.iter()
        .filter(|(_, m)| s.scrollbar_on && !m.rail_shown.get())
        .map(|(k, _)| k.clone()).collect();
    let mut faded = false;
    for scope in bars {
        if let Some(at) = s.scroll_fade.get_mut(&scope) {
            if at[0] <= n { at[0] = f64::INFINITY; faded = true; }
            if at[1] <= n { at[1] = f64::INFINITY; faded = true; }
            if at[0].is_infinite() && at[1].is_infinite() { s.scroll_fade.remove(&scope); }
        }
    }
    if faded { return true; }
    if n.floor() != s.now.floor() {
        crate::needs::mark_visible_seen(s);
        let minute = (n / 60.0).floor() != (s.now / 60.0).floor();
        s.now = n;
        crate::settings::poll_provider(s);
        crate::lsp_settings::poll(s);
        // Relative times and the footer clock change on the minute, not every second. Only a
        // visible second-level value (a running timer, recording or open usage countdown) needs
        // the once-a-second view rebuild; otherwise this would rebuild the whole timeline at rest.
        return diagrams || deltas || minute || needs_second_redraw(s) || manager || timers || tabs_changed || changes_changed || panes_changed;
    }
    diagrams || deltas || groups_moving || dictation_changed || activity || rail_hover || usage_hover || turn_details || alerts || splash || browser_live || browser_comment || videos || manager || timers || tabs_changed || changes_changed || panes_changed
}

/// When the next clock wake is due: every second where a second-level value shows, every minute on
/// the phone at rest, and every second on the desktop as before.
fn schedule_tick(s: &State, n: f64, clock: f64, tx: &mut Tx) {
    if !s.is_phone() {
        tx.wake_after(std::time::Duration::from_millis(1000 - ((n.fract() * 1000.0) as u64).min(999)));
    } else if phone_second_visible(s) {
        tx.wake_after(std::time::Duration::from_secs_f64((1.0 - clock.rem_euclid(1.0)).max(0.001)));
    } else {
        tx.wake_after(std::time::Duration::from_secs_f64((60.0 - clock.rem_euclid(60.0)).max(0.001)));
    }
}

/// A phone page showing something that changes every second: the running turn's timer, a slow send,
/// pull-to-refresh, a toast, a recording.
fn phone_second_visible(s: &State) -> bool {
    let timer = s.phone.page == crate::phone::Page::Conversation
        && s.model.selected().is_some_and(|id| s.model.busy(id))
        && s.model.view.as_ref().is_some_and(|v| v.messages.iter().any(|m| m.role == "user"));
    timer || timer_visible(s, s.frame_clock) || !s.alerts.toasts.is_empty() || s.alerts.detail.is_some()
        || s.voice.recording.is_some() || s.recorder.phase.active()
}

/// The quiet "Updating…" note beside the list's title while a stored list is drawn before Core answers.
pub fn saved_list_note(s: &State, t: &crate::theme::Tokens) -> Option<rune::El> {
    s.connection_status().filter(|_| s.saved_list.showing)
        .map(|(_, word)| rune::text(word).font(crate::phone_ui::s_note()).color(t.muted).truncate().key("updating"))
}

fn timer_visible(s: &State, clock: f64) -> bool {
    let pending = s.model.selected().filter(|id| !s.model.busy(id))
        .and_then(|id| s.pending.get(id))
        .is_some_and(|p| !p.queued && !p.accepted && clock - p.started >= crate::alerts::slow_ms() / 1000.0);
    pending || clock < s.phone.refreshing_until
}

fn needs_second_redraw(s: &State) -> bool {
    !s.model.running.is_empty()
        || (s.resources.open
            && s.resources.kind.subagents()
            && crate::resources::view_subagents(s)
                .iter()
                .any(|c| matches!(c.status, "Working" | "Waiting on child" | "Waiting for approval" | "Waiting for answer")))
        || s.voice.recording.is_some()
        || s.recorder.phase.active()
        || s.usage_hover.open
        || (s.is_phone() && s.phone.page == crate::phone::Page::Settings && s.phone.settings_page.as_deref() == Some(crate::phone_usage::PAGE))
        || s.manager_ui.live
}

pub(crate) fn on_sync(s: &mut State, m: SyncMsg, tx: &mut Tx) {
    match m {
        SyncMsg::Connecting => {
            s.history_epoch += 1;
            s.conn = Conn::Connecting;
            s.browser.registered_stream = None;
        }
        SyncMsg::Info(info) => {
            s.alerts.info_at = crate::fmt::now();
            // Core's home is `~/.nexus` (or `$NEXUS10_HOME`); its parent is the user's home.
            #[cfg(target_arch = "wasm32")]
            if let Some((parent, _)) = info.get("home").and_then(Value::as_str).and_then(|h| h.trim_end_matches('/').rsplit_once('/')) {
                s.home = parent.to_owned();
            }
            s.sync_info = Some(info);
        }
        SyncMsg::Live(stream) => {
            s.stream_id = stream;
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(stream) = s.stream_id.clone() {
                // A full Rune app can show browser tabs; Core then routes shown pages here, not to a window.
                // Core drops the registration with the old stream, so every connection registers again.
                #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
                let in_browser_window = crate::browser_window::is_browser_window();
                #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
                let in_browser_window = false;
                if !in_browser_window && crate::browser_pane::needs_registration(s, &stream) {
                    crate::browser_pane::register_client(s, &stream);
                }
            }
            crate::recorder::report_view(s);
            let was = s.conn.clone();
            s.conn = Conn::Live;
            crate::wake::on_live(s, s.stream_id.clone());
            s.alerts.no_daemon = false;
            s.alerts.auth_failed = false;
            if let Some(info) = s.sync_info.take() { crate::alerts::apply_info(s, &info); }
            crate::onboarding::maybe_offer(s);
            // A connection that just came back may have missed a history read failure.
            s.history.requested = false;
            // A reconnect may have missed messages of the open session: read its history again.
            if was != Conn::Live {
                load_catalog(s);
                load_config(s);
                load_manager(s);
                load_chat_sessions(s);
                crate::general_agents::load(s);
                if let Some(p) = s.project.clone() { load_worktrees(s, &p); }
                if !s.is_phone() { crate::resources::load(s); }
                load_selected(s);
            }
        }
        SyncMsg::Reconnecting { attempt, retry_in, reason } => {
            s.history_epoch += 1;
            crate::wake::on_disconnected(s);
            s.stream_id = None;
            s.browser.registered_stream = None;
            let offline = format!("reconnecting: attempt {attempt} in {retry_in:.1}s ({reason})");
            crate::alerts::classify_offline(s, &offline);
            s.conn = Conn::Offline(offline);
            if s.alerts.auth_failed { crate::saved_list::forget(s); crate::saved_drafts::forget(s); }
            crate::compose::clear_pending_rows(s);
        }
        SyncMsg::Offline(why) => {
            s.history_epoch += 1;
            crate::wake::on_disconnected(s);
            s.stream_id = None;
            s.browser.registered_stream = None;
            crate::alerts::classify_offline(s, &why);
            s.conn = Conn::Offline(why);
            if s.alerts.auth_failed { crate::saved_list::forget(s); crate::saved_drafts::forget(s); }
            crate::compose::clear_pending_rows(s);
        }
        SyncMsg::Incompatible { core, client_older } => {
            s.history_epoch += 1;
            if let Some(info) = s.sync_info.take() { crate::alerts::apply_info(s, &info); }
            crate::wake::on_disconnected(s);
            s.stream_id = None;
            s.browser.registered_stream = None;
            s.conn = Conn::Incompatible { core, client_older };
            s.model.bump();
        }
        SyncMsg::Snapshot(v) => {
            let first = s.model.generation.is_none();
            // A later snapshot replaces a stream that lost events.
            if !first { s.history_epoch += 1; }
            let previously_archived: std::collections::HashSet<String> = s.model.sessions.values()
                .filter(|session| session.archived).map(|session| session.id.clone()).collect();
            s.model.apply_snapshot(&v);
            s.saved_list.showing = false;
            let newly_archived = s.model.sessions.values().filter(|session| session.archived && !previously_archived.contains(&session.id))
                .map(|session| session.id.clone()).collect();
            crate::layout::close_archived_sessions(s, &newly_archived);
            // The snapshot is the truth: a local row it does not confirm may be lost.
            crate::compose::clear_pending_rows(s);
            // A headless screenshot wants the row back after the snapshot it just cleared.
            #[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
            crate::compose::pending_send_test_fixture(s);
            crate::inspector::invalidate_snapshot(s);
            if first {
                load_catalog(s);
                load_config(s);
                load_manager(s);
                if s.model.selected().is_none() { pick_initial(s); }
                // A notification's `?session=` deep link opens that session once sessions are known.
                if let Some(id) = crate::phone_push::deep_link_session().filter(|id| s.model.sessions.contains_key(id)) {
                    if s.is_phone() { crate::phone::open(s, id); } else { open_session(s, id); }
                }
            }
            load_chat_sessions(s);
            crate::general_agents::load(s);
            crate::layout::prune(s);
            if s.project.as_ref().is_none_or(|p| !s.model.projects.contains_key(p)) {
                s.project = s.model.ordered_projects().first().map(|p| p.id.clone());
            }
            // Nothing to open at launch: show the new-session view with the last agent and its model.
            if first && !s.general && s.project.is_some() && s.model.selected().is_none() && !s.is_phone() && !cfg!(target_os = "android") {
                show_new(s);
                tx.focus_when_shown("composer", true);
                s.launch_focus_until = Some(crate::fmt::now() + 2.0);
            }
            if let Some(p) = s.project.clone() { load_worktrees(s, &p); }
            crate::scheduled::load_sidebar(s);
            crate::scheduled::load_rail(s);
            crate::automations::load_rail(s);
            crate::board::load_rail(s);
            if crate::board::visible(s) { crate::board::load(s); }
            if !s.is_phone() { crate::resources::load(s); }
            load_selected(s);
        }
        SyncMsg::Event(v) => {
            let sel = s.model.selected().map(str::to_owned);
            let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
            let owner = v.get("session_id").and_then(Value::as_str);
            let root = owner.filter(|_| matches!(ty, "session.status" | "turn.recovered" | "session.created" | "session.updated" | "session.deleted" | "project.deleted"))
                .map(|id| s.model.root_of(id).to_owned());
            let was_busy = owner.and_then(|id| s.model.sessions.get(id)).is_some_and(|x| x.status == "busy");
            let root_finished = owner.is_some_and(|id| s.model.sessions.contains_key(id))
                && root_turn_finished(&v, owner, root.as_deref(), was_busy);
            let asked = s.model.approvals.len() + s.model.questions.len();
            let chat_before = owner.or_else(|| v.pointer("/data/id").and_then(Value::as_str))
                .and_then(|id| s.model.sessions.get(id)).is_some_and(|x| x.kind == "chat");
            let applied = s.model.apply(&v);
            // A request's sheet rises as it arrives and leaves; nothing the reader did caused this commit.
            if s.is_phone() && asked != s.model.approvals.len() + s.model.questions.len() { tx.animated(); }
            crate::inspector::invalidate_on_event(s, &v);
            if let Applied::Resync(why) = &applied {
                s.resync.store(true, Ordering::SeqCst);
                s.alerts.resynced(why);
            }
            if matches!(applied, Applied::Applied) {
                if ty.starts_with("general.") {
                    let reload = crate::general_agents::event(s, ty, v.get("data").unwrap_or(&Value::Null));
                    if reload { crate::general_agents::load(s); }
                }
                if ty == "session.archived" {
                    let ids = v.pointer("/data/sessions").and_then(Value::as_array).into_iter().flatten()
                        .filter_map(Value::as_str).map(str::to_owned).collect();
                    crate::layout::close_archived_sessions(s, &ids);
                }
                if ty == "disk.space" { crate::status::set_disk(s, v.get("data").unwrap_or(&Value::Null)); }
                if ty == "session.deleted" {
                    if let Some(id) = v.pointer("/data/id").and_then(Value::as_str).or(owner) {
                        crate::saved_drafts::drop_session(s, id, sel.as_deref() == Some(id));
                    }
                }
                // Core's own event replaces the local row it confirms (FIFO per session and kind).
                crate::compose::settle_pending_row(s, ty, owner, v.get("data").unwrap_or(&Value::Null));
                crate::alerts::settle_pending(s, ty, owner, v.get("data").unwrap_or(&Value::Null));
                // A failed turn says so with the error, once; its idle then does not also say finished.
                let data = v.get("data").unwrap_or(&Value::Null);
                let chat_event = matches!(ty, "session.created" | "session.updated" | "session.deleted")
                    && (data["kind"].as_str() == Some("chat") || chat_before
                        || owner.and_then(|id| s.model.sessions.get(id)).is_some_and(|x| x.kind == "chat")
                        || data["id"].as_str().and_then(|id| s.model.sessions.get(id)).is_some_and(|x| x.kind == "chat"));
                if chat_event { load_chat_sessions(s); }
                if ty == "session.error" && data["kind"].as_str() != Some("interrupted") {
                    if let Some(id) = owner.filter(|id| s.model.root_of(id) == *id) {
                        let error = data["message"].as_str().unwrap_or("");
                        crate::os_notify::notify_failed(s, id, error);
                        s.failed_notified.insert(id.to_owned());
                    }
                }
                if ty == "session.status" && data["status"].as_str() == Some("busy") {
                    if let Some(id) = owner { s.failed_notified.remove(id); }
                }
                let cue = crate::voice::event_cue(ty, owner.is_some(), root_finished, s.is_phone());
                if let Some(cue) = cue {
                    if crate::voice::event_sounds(s, owner.or_else(|| data["session"].as_str())) { crate::voice::play_cue(cue); }
                    match (ty, cue) {
                        ("permission.asked" | "question.asked", _) => if let Some(id) = owner { crate::os_notify::notify_session(s, crate::os_notify::Kind::Input, id); },
                        (_, crate::voice::Cue::Finished) => if let Some(id) = root.as_deref().filter(|id| !s.failed_notified.contains(*id)) {
                            crate::os_notify::notify_session(s, crate::os_notify::Kind::Finished, id);
                        },
                        ("automation.notified", _) => crate::os_notify::notify_automation(s, v.get("data").unwrap_or(&Value::Null)),
                        _ => {}
                    }
                }
            }
            if ty == "session.attention" { crate::needs::mark_visible_seen(s); }
            if ty == "voice.progress" {
                if let Some(data) = v.get("data") { crate::voice::apply_progress(s, data); }
                crate::settings::refresh_status(s, ty);
            } else if ty == "browser.install" {
                crate::settings::refresh_status(s, ty);
            } else if ty == "pwa.changed" {
                crate::settings::pwa_event(s, &v);
            }
            if matches!(ty, "code.cell" | "kernel.deleted" | "bash.started" | "bash.finished" | "browser.tabs") && !s.is_phone() {
                crate::resources::load(s);
            }
            crate::browser_ui::apply_event(s, ty, owner, v.get("data").unwrap_or(&Value::Null));
            if ty == "browser.open" {
                crate::browser_pane::open_event(s, v.get("data").unwrap_or(&Value::Null));
                s.model.bump();
            }
            #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
            if matches!(ty, "browser.tabs" | "browser.window") { s.live_browser.browser_event(); }
            if ty == "files.changed" {
                crate::editor::files_changed(s, &v);
                crate::editor::changes::files_event(s, &v);
                if s.left_open && s.left_tab == LeftTab::Files { crate::panes::files_changed(s, &v); }
            }
            if ty == "git.changed" {
                crate::editor::changes::git_event(s, &v);
                crate::scm::load(s);
                crate::git_history::git_changed(s, &v);
            }
            if ty == "files.watch" { crate::panes::watch_event(s, &v); }
            // A new worktree is not in the cached listing: read it again so the `⌥ branch` labels follow the move.
            if ty == "session.directory_changed" {
                if let Some(p) = owner.and_then(|id| s.model.sessions.get(id)).map(|x| x.project_id.clone()) { load_worktrees(s, &p); }
            }
            if ty == "provider.login" { crate::settings::provider_event(s, &v); }
            if ty == "provider.account" { crate::accounts::event(s, &v); }
            if ty.starts_with("mcp.") { crate::settings::mcp_event(s, &v); }
            // A finished turn may have committed in the line's checkout.
            if ty == "turn.summary" && owner.is_some_and(|id| crate::ui::line_checkout(s, Some(id)).is_some_and(|l| s.line_git.is_about(&l.worktree))) { s.line_git.stale = true; }
            if ty == "turn.summary" && owner.is_some() && owner == sel.as_deref() { load_context(s); if s.right_open && s.right_inspector { crate::inspector::load_panel(s); } else if s.right_open { load_context_breakdown(s); } }
            // Sessions shown in other groups follow their messages too.
            if ty == "message.added" {
                if let (Some(o), Some(d)) = (owner, v.get("data")) {
                    if let Some(pv) = s.peers.get_mut(o) { pv.insert(crate::model::message_of(d)); s.model.bump(); }
                }
            }
            match ty {
                "open_url" => {
                    if let Some(url) = crate::manager::open_url_event(s, v.get("data").unwrap_or(&Value::Null)) {
                        if let Err(e) = tx.open_url(&url) { s.notice = Some(format!("Could not open the link: {e}")); }
                    }
                }
                "start_recording" => crate::manager::start_recording_event(s),
                _ => {}
            }
            crate::phone::manager_event(s, &v);
            crate::manager::event(s, &v);
            crate::recorder::event(s, &v);
            crate::wake::event(s, &v);
            crate::btw::event(s, &v);
            crate::automations::event(s, &v);
            crate::board::event(s, &v);
            crate::scheduled::event(s, &v);
            if ty.starts_with("input.") {
                if let Some(o) = owner {
                    *s.inputs.revisions.entry(o.to_owned()).or_default() += 1;
                    if ty == "input.delivered" && s.editing.as_ref().is_some_and(|e| e.session == o && v["data"]["id"].as_str() == Some(e.id.as_str())) {
                        crate::compose::edit_dispatched(s, o);
                    }
                    if ty != "input.added" || !crate::compose::input_added(&mut s.inputs, o, &v["data"]) {
                        crate::compose::load_inputs(s, o);
                    }
                }
            }
        }
    }
}

fn pick_initial(s: &mut State) {
    // `NEXUS_RUNE_SESSION=<id>` opens a given session first (headless snapshots of one timeline).
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(id) = std::env::var("NEXUS_RUNE_SESSION").ok().filter(|id| s.model.sessions.contains_key(id)) {
        if s.is_phone() { crate::phone::open(s, id); } else { open_session(s, id); }
        // A launch default, not a request: the saved layout's active tab wins over it.
        s.pending_open = None;
        return;
    }
    if s.is_phone() { s.general = false; }
    // General is restored as the last place: keep its list and layout rather than opening a project session.
    if s.general {
        if crate::layout_store::switch_general(s) && s.layout.groups.iter().any(|g| !g.tabs.is_empty()) {
            crate::layout::follow(s);
        }
        s.pending_open = None;
        return;
    }
    let first = if s.is_phone() { None } else { s.project.as_ref().and_then(|p| s.model.roots_of(p, false).first().map(|x| x.id.clone())) }
        .or_else(|| s.model.ordered_projects().into_iter()
            .find_map(|p| s.model.roots_of(&p.id, false).first().map(|x| x.id.clone())));
    if let Some(id) = first { open_session(s, id); }
    s.pending_open = None;
}

/// Read `/api/model` and rebuild the catalog. `notice` reports the result (the Providers page's Refresh).
fn fetch_catalog(s: &mut State, notice: bool) {
    net::send(&s.handle, "GET", "/api/model", None, move |s: &mut State, r, _| {
        let v = match r {
            Ok(v) => v,
            Err(e) => { if notice { s.notice = Some(format!("Model catalog: {e}")); } return; }
        };
        s.catalog_order.clear();
        s.account_ui.models.clear();
        s.catalog_source = v["source"].as_str().unwrap_or_default().to_owned();
        for m in v["models"].as_array().into_iter().flatten() {
            let r = m.get("ref").and_then(Value::as_str).unwrap_or_default();
            if r.is_empty() { continue; }
            let name = m.get("name").and_then(Value::as_str).filter(|n| !n.trim().is_empty())
                .map_or_else(|| r.rsplit('/').next().unwrap_or(r).to_owned(), str::to_owned);
            let provider = r.split('/').next().unwrap_or_default().to_owned();
            let context = m.get("context").and_then(Value::as_u64).unwrap_or(0);
            let efforts = m["efforts"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
            let zmx = m.get("zmx").is_some_and(|z| !z.is_null() && z != &Value::Bool(false));
            let cost = |k: &str| m.get(k).and_then(Value::as_f64).filter(|v| v.is_finite());
            if let (Some(base), Some(label)) = (m["provider_base"].as_str(), m["provider_label"].as_str()) {
                s.account_ui.models.insert(provider.clone(), (base.to_owned(), label.to_owned()));
            }
            s.catalog.insert(r.to_owned(), CatalogModel {
                name, provider, context, efforts, zmx,
                input_cost: cost("input_cost"),
                output_cost: cost("output_cost"),
                cache_read_cost: cost("cache_read_cost"),
                tiers: m["tiers"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect(),
            });
            s.catalog_order.push(r.to_owned());
        }
        if notice { s.notice = Some("Model catalog refreshed.".into()); }
        s.model.bump();
    });
}

fn load_catalog(s: &mut State) {
    fetch_catalog(s, false);
    crate::accounts::load(s);
}

/// Refresh the catalog from the Providers page.
pub fn refresh_catalog(s: &mut State) { fetch_catalog(s, true); }

/// The same read without its notice.
pub fn reload_catalog(s: &mut State) { fetch_catalog(s, false); }

fn load_worktrees(s: &mut State, project: &str) {
    if s.project.as_deref() == Some(project) && s.scm.project.as_deref() != Some(project) { crate::scm::load(s); }
    let pid = project.to_owned();
    net::send(&s.handle, "GET", format!("/api/project/{project}/worktrees"), None, move |s: &mut State, r, _| {
        let v = r.unwrap_or_default();
        let trees = v["worktrees"].as_array().into_iter().flatten().map(|t| Worktree {
            path: t.get("path").and_then(Value::as_str).unwrap_or_default().to_owned(),
            branch: t.get("branch").and_then(Value::as_str).filter(|b| !b.is_empty()).map(str::to_owned),
            main: t.get("main").and_then(Value::as_bool).unwrap_or(false),
        }).collect();
        s.worktrees.insert(pid.clone(), trees);
        worktrees_arrived(s, &pid);
        s.model.bump();
    });
}

fn worktrees_arrived(s: &mut State, pid: &str) {
    // General has its own layout; worktrees only restore a project's tabs.
    if s.project.as_deref() == Some(pid) && !s.general {
        let directory = s.model.selected().and_then(|id| s.model.sessions.get(id))
            .filter(|session| session.project_id == pid).map(|session| session.directory.clone())
            .filter(|d| !d.is_empty()).or_else(|| s.model.projects.get(pid).map(|p| p.path.clone())).unwrap_or_default();
        if crate::layout_store::switch(s, pid, &directory) {
            match s.pending_open.take().filter(|id| s.model.selected() == Some(id.as_str())) {
                Some(id) => open_session(s, id),
                None => crate::layout::follow(s),
            }
        }
    }
}

/// A project's main branch by its usual names: where a place is only named when it is not the usual one, this is.
pub fn main_branch(name: &str) -> bool { matches!(name, "main" | "master") }

/// Whether the viewed session's directory is a linked worktree rather than the project checkout.
pub fn linked_worktree(s: &State) -> bool {
    let Some(ses) = s.model.selected().and_then(|id| s.model.sessions.get(id)) else { return false };
    let dir = ses.directory.trim_end_matches('/');
    if dir.is_empty() { return false; }
    if let Some(tree) = s.worktrees.get(&ses.project_id).and_then(|trees| trees.iter()
        .filter(|t| dir == t.path.trim_end_matches('/') || dir.starts_with(&format!("{}/", t.path.trim_end_matches('/'))))
        .max_by_key(|t| t.path.len()))
    {
        return !tree.main;
    }
    s.model.projects.get(&ses.project_id).is_some_and(|p| {
        let root = p.path.trim_end_matches('/');
        dir != root && !dir.starts_with(&format!("{root}/"))
    })
}

/// `session.worktree_info`: read the repository's worktrees and show the viewed session's checkout.
pub fn open_worktree_info(s: &mut State) {
    let Some(id) = s.model.selected().map(str::to_owned) else { return };
    let directory = s.model.sessions.get(&id).map(|x| x.directory.clone()).unwrap_or_default();
    let sid = id.clone();
    net::send(&s.handle, "GET", format!("/api/session/{id}/worktrees"), None, move |s: &mut State, r, _| {
        let v = match r {
            Ok(v) => v,
            Err(e) => { s.notice = Some(format!("Could not read the worktree: {e}")); return; }
        };
        let dir = v["session_directory"].as_str().filter(|d| !d.is_empty()).map(str::to_owned)
            .or_else(|| s.model.sessions.get(&sid).map(|x| x.directory.clone())).unwrap_or(directory);
        let trees = v["worktrees"].as_array().cloned().unwrap_or_default();
        let current = trees.iter()
            .filter(|t| {
                let path = t["path"].as_str().unwrap_or_default().trim_end_matches('/');
                !path.is_empty() && (dir.trim_end_matches('/') == path || dir.starts_with(&format!("{path}/")))
            })
            .max_by_key(|t| t["path"].as_str().unwrap_or_default().len());
        let path = current.and_then(|t| t["path"].as_str()).filter(|p| !p.is_empty()).unwrap_or(&dir).to_owned();
        let branch = current.and_then(|t| t["branch"].as_str()).unwrap_or_default().to_owned();
        let main = v["main"].as_str().or_else(|| v["repository"].as_str())
            .or_else(|| trees.iter().find(|t| t["main"].as_bool() == Some(true)).and_then(|t| t["path"].as_str()))
            .unwrap_or_default().to_owned();
        s.worktree_info = Some(WorktreeInfo { path, branch, main });
        s.model.bump();
    });
}

pub fn set_details_open(s: &mut State, open: bool) {
    s.right_open = open;
    if open { refresh_details(s); }
    s.model.bump();
}

pub fn open_details(s: &mut State) {
    s.context_popover = false;
    s.right_inspector = false;
    set_details_open(s, true);
}

/// `inspector.toggle_panel`: open the right sidebar on its Inspector section, or close it from there.
pub fn toggle_inspector_panel(s: &mut State) {
    if s.right_open && s.right_inspector { set_details_open(s, false); return; }
    s.context_popover = false;
    s.right_inspector = true;
    set_details_open(s, true);
}

pub fn load_context_breakdown(s: &mut State) {
    let Some(id) = s.model.selected().map(str::to_owned) else { return };
    s.context_breakdown_seq = s.context_breakdown_seq.wrapping_add(1);
    let seq = s.context_breakdown_seq;
    net::send(&s.handle, "GET", format!("/api/session/{id}/context?summary=1&breakdown=1"), None, move |s: &mut State, r, _| {
        if s.model.selected() == Some(id.as_str()) && s.context_breakdown_seq == seq {
            match r {
                Ok(v) => { s.context_breakdown = Some(v); s.context_breakdown_failed = false; }
                Err(_) => { s.context_breakdown_failed = true; }
            }
            s.model.bump();
        }
    });
}

fn refresh_details(s: &mut State) {
    if s.right_inspector { crate::inspector::load_panel(s); } else { load_context_breakdown(s); }
}

fn load_context(s: &mut State) {
    let Some(id) = s.model.selected().map(str::to_owned) else { return };
    net::send(&s.handle, "GET", format!("/api/session/{id}/context?summary=1"), None, move |s: &mut State, r, _| {
        if let Ok(v) = r {
            let used = v.get("used").and_then(Value::as_u64);
            let window = v.get("window").and_then(Value::as_u64).unwrap_or(0);
            let exact = v.get("exact").and_then(Value::as_bool).unwrap_or(true);
            if let Some(used) = used { s.context.insert(id.clone(), (used, window)); }
            else { s.context.remove(&id); }
            s.context_exact.insert(id.clone(), exact);
            s.context_usage.insert(id, crate::composer_usage::UsageSummary::from_totals(&v["totals"]));
            s.model.bump();
        }
    });
}

fn load_selected(s: &mut State) {
    if s.context_popover_session.as_deref() != s.model.selected() { s.context_popover = false; }
    if s.model.view.as_ref().is_none_or(|v| v.fetched.is_none()) { forget_breakdown(s); }
    let Some(id) = s.model.selected().map(str::to_owned) else { return };
    // A reload in a background window, or behind the phone's lists, must not mark an unseen result;
    // `needs` does once the conversation is in front.
    let unseen = s.model.sessions.get(s.model.root_of(&id)).and_then(|x| x.need.as_ref())
        .is_some_and(|n| matches!(n.state, crate::model::NeedState::Failed | crate::model::NeedState::Finished));
    if !unseen || (crate::os_notify::focused() && conversation_shown(s)) {
        net::send(&s.handle, "POST", format!("/api/session/{id}/seen"), Some(json!({})), |_: &mut State, _, _| {});
    }
    s.load_wanted = true;
    load_shown(s);
}

fn forget_breakdown(s: &mut State) {
    s.context_breakdown = None;
    s.context_breakdown_failed = false;
    s.context_breakdown_seq = s.context_breakdown_seq.wrapping_add(1);
}

/// Whether the selected session's conversation is on screen: always, except behind the phone's other pages.
pub(crate) fn conversation_shown(s: &State) -> bool {
    !s.is_phone() || s.phone.page == crate::phone::Page::Conversation
}

/// Read the conversation a trigger asked for, once it is shown. Triggers of one connection (connect,
/// snapshot, open) share one read.
pub(crate) fn load_shown(s: &mut State) {
    if !s.load_wanted || !conversation_shown(s) { return; }
    s.load_wanted = false;
    let epoch = s.history_epoch;
    let Some(view) = s.model.view.as_mut().filter(|v| v.fetched != Some(epoch)) else { return };
    view.fetched = Some(epoch);
    let id = view.session_id.clone();
    forget_breakdown(s);
    let path = format!("/api/session/{id}/open?limit=200");
    let sid = id.clone();
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, tx| {
        match r {
            Ok(b) => {
                s.model.apply_history(&sid, &b);
                crate::compose::reconcile_pending_rows(s, &sid);
                if s.model.selected() == Some(sid.as_str())
                    && !s.first_prompt_sessions.contains(&sid)
                    && !s.timeline_scrolls.borrow().sessions.contains_key(&sid)
                {
                    tx.scroll_to_bottom_instant("timeline");
                }
            }
            Err(e) => {
                // The next trigger reads it again.
                if let Some(v) = s.model.view.as_mut().filter(|v| v.session_id == sid) { v.fetched = None; }
                s.model.history_failed(&sid, e);
            }
        }
    });
    load_context(s);
    if s.right_open { refresh_details(s); }
    crate::compose::load_inputs(s, &id);
    load_diags(s, &id, false);
    crate::browser_ui::load_session(s, &id);
}

/// The stored diagnostic events of a session (`session.directory_changed`, `session.notified`) for its timeline.
pub fn load_diags(s: &mut State, id: &str, peer: bool) {
    let sid = id.to_owned();
    let path = format!("/api/session/{id}/event?type={}&limit=500", crate::model::DIAG_EVENTS);
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        let Ok(b) = r else { return };
        let events = b["events"].as_array().cloned().unwrap_or_default();
        let view = if peer { s.peers.get_mut(&sid) } else { s.model.view.as_mut().filter(|v| v.session_id == sid) };
        if let Some(v) = view { for e in &events { v.add_diag(e); } }
        s.model.bump();
    });
}

/// Open a session in a tab of the focused group (or show its tab there).
/// Subagents stay inside their root session's tab rather than opening a separate tab.
pub fn open_session(s: &mut State, id: String) {
    s.schedule.on = false;
    let root = s.model.root_of(&id).to_owned();
    crate::layout::switch_to_session_project(s, &root);
    let waiting_for_layout = !s.is_phone() && s.model.sessions.get(&root)
        .is_some_and(|x| x.kind != "manager" && x.kind != "chat" && !s.worktrees.contains_key(&x.project_id));
    s.pending_open = waiting_for_layout.then(|| id.clone());
    let views = &mut s.layout.focused_mut().tab_views;
    if root != id {
        views.insert(root.clone(), id.clone());
    } else {
        views.remove(&root);
    }
    crate::layout::open(s, crate::layout::Tab::Session(root));
}

/// The session currently shown inside a `Tab::Session(root)` tab.
pub fn tab_session(s: &State, group: u32, root: &str) -> String {
    s.layout.group(group).and_then(|g| g.tab_views.get(root))
        .filter(|id| s.model.sessions.contains_key(*id))
        .cloned()
        .unwrap_or_else(|| root.to_owned())
}

/// Detach the focused viewport from its session; a live prompt anchor stays with its session
/// and is re-measured on return.
pub(crate) fn leave_timeline(s: &mut State) {
    if let Some(old) = s
        .model
        .selected()
        .filter(|id| s.first_prompt_sessions.contains(*id))
    {
        s.first_prompt_animated.insert(old.to_owned());
    }
    if let Some(m) = s.rail.get_mut("timeline") {
        m.first_animation = None;
        m.first_hold = None;
        m.first_motion = None;
        m.first_follow = false;
        m.users.clear();
        m.first_spacer = 0.0;
        m.content_y = 0.0;
        m.content_h = 0.0;
    }
    s.timeline_scrolls.borrow_mut().leave("timeline");
}

/// Make a session the selected one (the focused group's session): its history, context and inputs.
pub fn select_session(s: &mut State, id: String) {
    if s.model.selected() == Some(id.as_str()) { return; }
    crate::quote_selection::clear(s);
    s.composer_focus_pending = true;
    leave_timeline(s);
    crate::compose::leave_dictation(s);
    let _ = crate::ask::release(s);
    crate::new_draft::leave(s);
    if let Some(old) = s.model.selected().map(str::to_owned) {
        crate::new_draft::stash_attach(s, old.clone());
        s.drafts.insert(old, s.draft.clone());
    }
    s.draft = s.drafts.remove(&id).unwrap_or_default();
    crate::new_draft::take_attach(s, &id);
    let general = s.model.is_manager(&id) || s.model.is_chat(&id);
    if general { s.general = true; } else if s.general { s.general = false; }
    let project = s.model.sessions.get(&id).map(|x| x.project_id.clone()).filter(|p| !general && !p.is_empty());
    if let Some(p) = project.filter(|p| s.project.as_ref() != Some(p)) {
        s.project = Some(p.clone());
        load_worktrees(s, &p);
        crate::scheduled::load_sidebar(s);
    }
    s.model.select(Some(id));
    s.timeline_images.leave();
    s.picker = None;
    s.recall = None;
    s.pending_sel = None;
    s.editing = None;
    s.mention = None;
    s.send_after_dictation = None;
    s.worktree_info = None;
    s.text_detail = None;
    s.subagent_done = None;
    s.folded.clear();
    s.open_tools.clear();
    s.notice = None;
    load_selected(s);
}

pub fn close_tab(s: &mut State, id: &str) { crate::layout::close_session(s, id); }

/// A rail tile: another project opens it with its sessions; the current one shows or hides the sidebar.
/// General is the fixed first rail entry and the Manager dropdown's View all sessions: it lists every
/// Manager session and WhatsApp chat in the sidebar. Picking a project leaves it.
pub fn show_general(s: &mut State) {
    if !s.general { crate::new_draft::sync(s); }
    s.general = true;
    s.left_open = true;
    s.left_tab = LeftTab::Sessions;
    if crate::layout_store::switch_general(s) && s.layout.groups.iter().any(|g| !g.tabs.is_empty()) {
        crate::layout::follow(s);
    }
    if crate::board::visible(s) { crate::board::load(s); }
}

pub fn press_project(s: &mut State, id: String) {
    if !s.general && s.project.as_deref() == Some(id.as_str()) {
        s.left_open = !s.left_open;
        if s.left_open { s.left_tab = LeftTab::Sessions; }
        return;
    }
    crate::new_draft::sync(s);
    crate::layout_store::save(s);
    s.general = false;
    s.project = Some(id.clone());
    s.left_open = true;
    s.left_tab = LeftTab::Sessions;
    if crate::board::visible(s) { crate::board::load(s); }
    load_worktrees(s, &id);
    crate::scheduled::load_sidebar(s);
    let first = s.model.roots_of(&id, false).first().map(|x| x.id.clone());
    let directory = first.as_ref().and_then(|sid| s.model.sessions.get(sid)).map(|session| session.directory.clone())
        .filter(|d| !d.is_empty()).or_else(|| s.model.projects.get(&id).map(|p| p.path.clone())).unwrap_or_default();
    let switched = crate::layout_store::switch(s, &id, &directory);
    let has_tabs = s.layout.groups.iter().any(|g| !g.tabs.is_empty());
    if switched && has_tabs {
        let in_project = s.model.selected().and_then(|x| s.model.sessions.get(x)).is_some_and(|x| x.project_id == id);
        if !in_project {
            match first.clone() {
                Some(first) => select_session(s, first),
                None => show_new(s),
            }
        }
        crate::layout::follow(s);
        return;
    }
    let in_project = s.model.selected().and_then(|x| s.model.sessions.get(x)).is_some_and(|x| x.project_id == id);
    if !in_project {
        match first {
            Some(first) => open_session(s, first),
            None => show_new(s),
        }
        // A tile press asks for the project, so its saved layout's active tab wins.
        s.pending_open = None;
    }
}

/// Provider usage popup (`app.usage`): open on the cached snapshot and read it.
pub fn load_usage(s: &mut State) {
    s.usage_open = true;
    s.usage_loading = true;
    s.usage_error = None;
    // Like the TUI's `/usage`, open on the cached snapshot and fill it when the read lands.
    s.usage = None;
    net::send(&s.handle, "GET", "/api/usage", None, usage_result);
}

/// Ask Core to poll the providers now (`POST /api/usage`), keeping the snapshot on screen if it fails.
pub fn refresh_usage(s: &mut State) {
    s.usage_open = true;
    s.usage_loading = s.usage.is_none();
    s.usage_error = None;
    net::send(&s.handle, "POST", "/api/usage", Some(json!({})), usage_result);
}

fn usage_result(s: &mut State, r: Result<Value, String>, _: &mut Tx) {
    s.usage_loading = false;
    match r {
        Ok(v) => {
            s.usage = Some(v);
            s.usage_error = None;
            s.model.bump();
        }
        Err(e) => {
            s.usage_error = Some(e.clone());
            s.notice = Some(format!("Usage: {e}"));
            s.model.bump();
        }
    }
}

/// `voice.dictate`: the first press records, the next stops and transcribes into the composer.
pub fn dictate(s: &mut State) {
    if s.ticket_new.open && s.ticket_new.busy { return; }
    if s.voice.recording.is_some() { crate::compose::dictation_stopped(s); return; }
    if crate::manager::call_active(s) { crate::manager::stop_call(s); }
    crate::voice::begin_dictation(s);
}

pub fn toggle_settings(s: &mut State, section: Option<&str>) {
    if s.centre == Centre::Settings && section.is_none() { s.centre = Centre::Session; return; }
    s.centre = Centre::Settings;
    if let Some(sec) = section { s.settings_section = sec.to_owned(); }
    crate::settings::load(s);
}

pub fn load_manager(s: &mut State) {
    let epoch = s.manager_ui.start_epoch;
    net::send(&s.handle, "GET", "/api/manager", None, move |s: &mut State, r, _| manager_loaded(s, epoch, r));
}

/// A reply to a read sent before the call was last started or ended describes the old call: drop it.
pub(crate) fn manager_loaded<E>(s: &mut State, epoch: u64, r: Result<Value, E>) {
    if epoch != s.manager_ui.start_epoch { return; }
    if let Ok(v) = r { s.manager = Some(v); crate::manager::sync_status(s); s.model.bump(); }
}

/// Load the WhatsApp channel chats next to the Manager sessions. An older Core refuses `kind=chat`:
/// then there is nothing to show and no error.
pub fn load_chat_sessions(s: &mut State) {
    net::send(&s.handle, "GET", "/api/session?kind=chat", None, |s: &mut State, r, _| {
        if let Ok(Value::Array(rows)) = r { s.model.apply_chat_list(&rows); }
    });
}

pub fn load_config(s: &mut State) {
    load_config_then(s, |_| {});
}

/// [`load_config`], then `done` once Core has answered, whether or not the read worked.
pub fn load_config_then(s: &mut State, done: impl FnOnce(&mut State) + Send + 'static) {
    net::send(&s.handle, "GET", "/api/config", None, move |s: &mut State, r, _| {
        if let Ok(v) = r {
            if let Some(d) = v.pointer("/values/ui/detail").and_then(Value::as_str) { s.detail = d.to_owned(); }
            let lsp = |c: &Value| c.pointer("/values/lsp/enabled").and_then(Value::as_bool);
            let lsp_changed = s.config.as_ref().is_some_and(|c| lsp(c) != lsp(&v));
            s.config = Some(v);
            if lsp_changed { crate::lsp_settings::load(s); }
            crate::settings::init_text(s);
            crate::onboarding::maybe_offer(s);
            s.model.bump();
        }
        done(s);
    });
}

/// Set one Core config value (`PATCH /api/config` at the revision read).
pub fn set_config(s: &mut State, path: &str, value: Value) {
    let body = crate::lsp_settings::write_config(s, path, value);
    crate::lsp_settings::send_config(s, body);
}

pub fn config_written(s: &mut State, r: Result<Value, String>) {
    match r {
        Ok(v) => {
            let manager_changed = s.config.as_ref().and_then(|c| c.pointer("/values/manager")).cloned() != v.pointer("/values/manager").cloned();
            s.config = Some(v);
            if manager_changed { load_manager(s); }
            s.model.bump();
        }
        Err(e) => { s.notice = Some(e); load_config(s); }
    }
}

/// The page of messages before the first loaded one (`turn.load_older`).
pub fn load_older(s: &mut State) {
    let Some(v) = s.model.view.as_mut().filter(|v| v.more && !v.loading_older) else { return };
    let Some(first) = v.messages.first().map(|m| m.seq) else { return };
    // Keep the first loaded row where it shows while the older page is inserted above it (NSH's
    // older-page anchor); the load-older row itself is not a real anchor.
    let anchor = v.messages.first().map(|m| if m.role == "user" { m.id.clone() } else { format!("{}-0", m.id) });
    v.loading_older = true;
    let id = v.session_id.clone();
    s.model.bump();
    net::send(&s.handle, "GET", format!("/api/session/{id}/message?limit=200&before={first}&turns=1"), None, move |s: &mut State, r, tx| match r {
        Ok(page) => {
            s.model.prepend_history(&id, &page);
            if let Some(key) = &anchor { tx.keep_on_screen(key.clone()); }
        }
        Err(e) => {
            if let Some(v) = s.model.view.as_mut().filter(|v| v.session_id == id) { v.loading_older = false; }
            s.notice = Some(format!("Older messages failed to load: {e}"));
            s.model.bump();
        }
    });
}

/// Show a left sidebar tab, reading the Files or Git listing it needs.
pub fn show_left(s: &mut State, tab: LeftTab) {
    s.left_tab = tab;
    s.left_open = true;
    load_left(s);
}

fn load_left(s: &mut State) {
    match s.left_tab {
        LeftTab::Files if !s.general => crate::panes::load_dir(s, String::new()),
        LeftTab::Git if !s.general => crate::scm::load(s),
        LeftTab::Files | LeftTab::Git | LeftTab::Sessions | LeftTab::Search => {}
    }
}

// ------------------------------------------------------------------------------------------ actions

/// Send the draft (a steer while the session works); see `compose::send` for the other modes.
pub fn send_prompt(s: &mut State, tx: &mut Tx) { crate::compose::send(s, "send", tx); }

pub fn interrupt(s: &mut State) {
    let Some(id) = s.model.selected().map(str::to_owned) else { return };
    net::send(&s.handle, "POST", format!("/api/session/{id}/interrupt"), Some(json!({})), move |s: &mut State, r, _| {
        if let Err(e) = r { s.notice = Some(format!("Could not stop: {e}")); return; }
        // Core holds a queue an interrupt leaves behind; take it back instead, so nothing is stranded
        // and the user can send it again (NSH's interrupt).
        crate::compose::reclaim_pending(s, &id);
    });
}

/// Stop a user-started compaction before it creates a new session; Esc in that session does the same.
/// The id is the one the timeline entry was drawn with, so a stale action never touches another run.
pub fn stop_handoff(s: &mut State, session_id: String, handoff_id: String) {
    let Some(ses) = s.model.sessions.get_mut(&session_id) else { return; };
    if !ses.mark_handoff_stopping(&handoff_id, true) { return; }
    s.model.bump();
    let sid = session_id.clone();
    let hid = handoff_id.clone();
    let path = format!("/api/session/{sid}/handoff/{hid}/stop");
    net::send_detailed(&s.handle, "POST", path, Some(json!({})), move |s: &mut State, r, _| {
        match r {
            Ok(v) => {
                match v.get("status").and_then(Value::as_str).unwrap_or("") {
                    "stopped" => {
                        let started = s.model.sessions.get(&sid).and_then(|x| x.handoff.as_ref())
                            .filter(|h| h.id == hid).map(|h| h.started_at).unwrap_or(0.0);
                        if let Some(ses) = s.model.sessions.get_mut(&sid) {
                            ses.handoff_stopped(&hid, started, crate::fmt::now());
                        }
                    }
                    "completed" => {
                        if let Some(ses) = s.model.sessions.get_mut(&sid) { ses.clear_handoff(Some(&hid)); }
                        if let Some(ses) = v.get("session") {
                            let new = crate::model::session_of(ses);
                            if !new.id.is_empty() { s.model.sessions.insert(new.id.clone(), new); }
                        }
                        let to = v.get("session").and_then(|x| x.get("id").and_then(Value::as_str).or_else(|| x.as_str()))
                            .filter(|to| !to.is_empty());
                        if let Some(to) = to { open_session(s, to.to_owned()); }
                    }
                    "failed" => {
                        if let Some(ses) = s.model.sessions.get_mut(&sid) { ses.clear_handoff(Some(&hid)); }
                    }
                    _ => {}
                }
                s.model.bump();
            }
            Err(e) if e.status == Some(404) => {
                if let Some(ses) = s.model.sessions.get_mut(&sid) { ses.clear_handoff(Some(&hid)); }
                s.model.bump();
            }
            Err(e) => {
                if let Some(ses) = s.model.sessions.get_mut(&sid) { ses.mark_handoff_stopping(&hid, false); }
                s.notice = Some(format!("Could not stop compaction: {}", e.message));
                s.model.bump();
            }
        }
    });
}

/// Remove only one stopped compaction entry from the timeline; the id is the one drawn.
pub fn remove_handoff(s: &mut State, session_id: String, handoff_id: String) {
    if !s.model.sessions.get(&session_id).is_some_and(|ses| ses.stopped_handoffs.iter().any(|h| h.id == handoff_id)) { return; }
    let sid = session_id.clone();
    let hid = handoff_id.clone();
    let path = format!("/api/session/{sid}/handoff/{hid}/remove");
    net::send_detailed(&s.handle, "POST", path, Some(json!({})), move |s: &mut State, r, _| match r {
        Ok(_) => {
            if let Some(ses) = s.model.sessions.get_mut(&sid) { ses.handoff_removed(&hid); }
            s.model.bump();
        }
        Err(e) if e.status == Some(404) || e.code.as_deref() == Some("handoff_not_stopped") => {
            if let Some(ses) = s.model.sessions.get_mut(&sid) { ses.handoff_removed(&hid); }
            s.model.bump();
        }
        Err(e) => s.notice = Some(format!("Could not remove compaction entry: {}", e.message)),
    });
}

/// A new session's first message while the session is created: its text and attachments.
struct FirstDraft {
    text: String,
    images: Vec<crate::compose::Image>,
    pastes: Vec<crate::compose::Paste>,
}

fn take_first(s: &mut State, text: String) -> FirstDraft {
    s.sending = true;
    s.draft.clear();
    FirstDraft { text, images: std::mem::take(&mut s.images), pastes: std::mem::take(&mut s.pastes) }
}

fn restore_first(s: &mut State, d: FirstDraft) {
    s.draft = TextEdit::new(d.text);
    s.images = d.images;
    s.pastes = d.pastes;
}

pub fn new_session(s: &mut State, project: String, first: Option<String>) {
    // The first message is not lost when either Core call fails: its text, images and pastes are held
    // aside and put back, or sent with the new session.
    let scope = s.new_draft_scope.clone().unwrap_or_else(|| crate::layout_store::scope(s));
    let first_draft = first.map(|text| take_first(s, text));
    let mut body = json!({"project": project});
    if s.draft_ctx.worktree { body["worktree"] = json!(true); }
    if !s.draft_ctx.disabled.is_empty() { body["disabled_tools"] = json!(s.draft_ctx.disabled); }
    let d = &s.draft_choice;
    if !d.agent.is_empty() { body["agent"] = json!(d.agent); }
    if !d.model.is_empty() { body["model"] = json!(d.model); }
    if !d.effort.is_empty() { body["effort"] = json!(d.effort); }
    net::send(&s.handle, "POST", "/api/session", Some(body), move |s: &mut State, r, tx| match r {
        Ok(v) => {
            let ses = crate::model::session_of(&v);
            let id = ses.id.clone();
            s.model.sessions.insert(id.clone(), ses);
            crate::draft_context::reset(s);
            crate::new_draft::sent(s, &scope, &id);
            open_session(s, id.clone());
            tx.focus("composer", false);
            s.sending = false;
            if let Some(draft) = first_draft {
                restore_first(s, draft);
                send_prompt(s, tx);
                if s.anchor_prompt_on {
                    s.prompt_anchors.insert(id.clone(), PromptAnchor::default());
                    s.first_prompt_sessions.insert(id);
                }
            }
        }
        Err(e) => {
            s.sending = false;
            s.notice = Some(format!("Could not create a session: {e}"));
            if let Some(draft) = first_draft { restore_first(s, draft); }
        }
    });
}

/// Whether a click or launch may move focus to the composer by itself. Not on Android, where that opens the
/// on-screen keyboard over half the tablet.
pub const AUTO_FOCUS: bool = !cfg!(target_os = "android");

/// "New session": the current project's composer with no session open (NSH's new-session view).
pub fn start_new(s: &mut State, tx: &mut Tx) {
    if s.general && s.model.general.has_agents() {
        crate::general_agents::picker(s, tx);
        return;
    }
    show_new(s);
    tx.focus("composer", false);
}

fn show_new(s: &mut State) {
    leave_timeline(s);
    s.centre = Centre::Session;
    let scope = crate::layout_store::scope(s);
    if s.layout.has_draft() {
        s.draft_tabs.insert(scope);
        crate::layout::show_tab(s, &crate::layout::Tab::NewSession);
    } else {
        crate::new_draft::enter(s, true, true);
        s.layout.add_draft(true);
        s.draft_tabs.insert(scope);
        s.model.select(None);
        crate::pickers::reset_draft(s);
        crate::draft_context::reset(s);
        crate::draft_context::ensure(s);
    }
    s.notice = None;
    s.picker = None;
    s.recall = None;
    s.pending_sel = None;
    s.editing = None;
    s.mention = None;
    s.send_after_dictation = None;
    s.worktree_info = None;
    s.text_detail = None;
    s.subagent_done = None;
}

fn approval_body(reply: &str, scope: Option<&str>) -> Value {
    let mut body = json!({"reply": reply});
    if let Some(sc) = scope { body["scope"] = json!(sc); }
    body
}

pub fn reply_approval(s: &mut State, a: &Approval, reply: &'static str, scope: Option<&'static str>) {
    let body = approval_body(reply, scope);
    send_approval(s, a, body, String::new());
}

/// Post one decision, once. A failure gives the note back to the session that asked.
fn send_approval(s: &mut State, a: &Approval, body: Value, note: String) {
    let (session, id) = (a.session_id.clone(), a.id.clone());
    let path = format!("/api/session/{session}/permission/{id}");
    net::send_detailed(&s.handle, "POST", path, Some(body), move |s: &mut State, r, _| {
        let Err(e) = r else { return };
        if !note.trim().is_empty() { crate::compose::return_to_draft(s, &session, note, Vec::new(), Vec::new()); }
        if matches!(e.status, Some(404 | 409)) && s.model.approvals.remove(&id).is_some() { s.model.bump(); }
        s.notice = Some(if crate::compose::outcome_unknown(&e) {
            format!("Couldn't confirm the reply; it may have reached Core: {}", e.message)
        } else {
            format!("Reply failed: {}", e.message)
        });
    });
}

/// Deny with the composer's text as the note (the phone's "what to do instead").
pub fn reply_approval_note(s: &mut State, a: &Approval, note: &str) {
    let mut body = approval_body("deny", None);
    if !note.trim().is_empty() { body["note"] = json!(note.trim()); }
    send_approval(s, a, body, note.to_owned());
}

pub fn toggle_zen(s: &mut State) {
    if exit_zen(s) { return; }
    s.zen = Some(Zen { left_open: s.left_open, right_open: s.right_open });
    s.centre = Centre::Session;
    s.left_open = false;
    s.right_open = false;
    s.breadcrumbs.open = None;
    s.model.bump();
}

/// Leave zen and restore the shell visibility it replaced. True when zen was active.
pub fn exit_zen(s: &mut State) -> bool {
    let Some(zen) = s.zen.take() else { return false };
    s.left_open = zen.left_open;
    s.right_open = zen.right_open;
    s.model.bump();
    true
}

/// Zen ends when something it hides was asked for (Settings, a sidebar, a side panel), from any key,
/// command or click: what was opened stays, and the rest of the shell comes back as it was.
fn end_zen_for_hidden_surface(s: &mut State) {
    let Some(zen) = s.zen else { return };
    if s.centre == Centre::Session && !s.left_open && !s.right_open { return; }
    s.zen = None;
    s.left_open |= zen.left_open;
    s.right_open |= zen.right_open;
    s.model.bump();
}

/// Waiting approvals or questions hidden by zen: the most recently updated session id and how many
/// sessions need the user. `None` when zen is off or everything waiting is in the focused group.
pub fn zen_waiting(s: &State) -> Option<(String, usize)> {
    s.zen.as_ref()?;
    let focused = match s.layout.focused().active_tab() {
        Some(crate::layout::Tab::Session(root)) => Some(tab_session(s, s.layout.focus_id(), root)),
        _ => None,
    };
    let mut ids: Vec<String> = s.model.approvals.values().map(|a| a.session_id.clone())
        .chain(s.model.questions.values().map(|q| q.session_id.clone()))
        .filter(|id| !focused.as_deref().is_some_and(|sel| s.model.in_tree(id, sel)))
        .collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() { return None; }
    let at = |id: &str| s.model.sessions.get(id).map_or(0.0, |s| s.updated);
    ids.sort_by(|a, b| at(b).total_cmp(&at(a)).then_with(|| a.cmp(b)));
    Some((ids[0].clone(), ids.len()))
}

/// Ctrl+X arms the manifest's `leader` keys for three seconds (NSH's sequence), before text
/// editing could take Ctrl+X as Cut. Esc or another key cancels it; the next leader key runs its
/// command. It stays off overlays, Settings and a focused terminal, as NSH's arm does.
pub fn on_key_capture(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    crate::presence::active(s);
    let now = s.frame_clock;
    #[cfg(not(target_arch = "wasm32"))]
    if !matches!(ev.key, Key::Modifier { .. }) { option_other(s); }
    if ev.key == Key::Escape && crate::browser_comment::escape(s) { return true; }
    if crate::commands::zoom_key(s, ev, tx) { return true; }
    if crate::commands::resume_key(s, ev, tx) { return true; }
    if let Some(until) = s.leader_until.take() {
        match crate::commands::leader_action(ev, until - now) {
            Some(crate::commands::LeaderAction::Run(id)) => {
                crate::commands::run(s, id, tx);
                if let Some(key) = s.leader_focus.take() { tx.return_focus(key, false); }
                return true;
            }
            Some(crate::commands::LeaderAction::Cancel) => {
                if let Some(key) = s.leader_focus.take() { tx.return_focus(key, false); }
                return true;
            }
            None => {}
        }
        // The window elapsed: the field gets focus back, and the key goes on to the app rather
        // than typing, since the web field was blurred while the leader was armed.
        if let Some(key) = s.leader_focus.take() { tx.return_focus(key, false); }
    }
    if crate::commands::chord_matches(crate::commands::LEADER_PREFIX, ev) {
        if leader_allowed(s) {
            s.leader_until = Some(now + crate::commands::LEADER_SECS);
            // Rune's web bridge leaves plain printable keys to the focused DOM field, so they never
            // reach key routing. Dropping focus for the armed moment lets the next leader key
            // reach us; `return_focus` (or the command's own focus) restores it.
            #[cfg(target_arch = "wasm32")]
            if tx.text_focused() {
                s.leader_focus = tx.focused().map(str::to_owned);
                tx.blur();
            }
        }
        return true;
    }
    false
}

/// Whether Ctrl+X may arm the leader here (NSH blocks terminals, overlays and dialogs).
fn leader_allowed(s: &State) -> bool {
    s.centre == Centre::Session
        && crate::terminal::active_id(s).is_none()
        && s.palette.is_none() && s.quick_open.is_none() && s.switcher.is_none() && s.turn_picker.is_none() && s.general_picker.is_none() && !s.general_edit.open && s.picker.is_none()
        && s.inspector.is_none() && s.projects_overview.is_none() && !s.resources.open
        && s.row_menu.is_none() && !s.usage_open && s.needs.is_none() && !s.onboarding.open && s.image_edit.is_none()
        && s.btw.is_none() && !s.automations.open && !s.scheduled.open
        && s.scheduled_sidebar.menu.is_none() && s.scheduled_sidebar.confirm.is_none()
        && !s.recorder.open && s.manager_ui.consent.is_none() && s.manager_ui.context.is_none() && s.manager_ui.card.is_none() && !s.manager_ui.menu_open
        && s.confirm.is_none() && s.rename.is_none() && s.settings_confirm.is_none() && !s.ticket_new.open
        && s.provider_detail.is_none() && s.git_ui.input.is_none() && !s.git_ui.picker
        && !s.scm.output_open && !s.scm.commit_menu && !s.scm.stash_menu && !s.scm.worktree_picker
        && s.editor.goto.is_none() && s.editor.find.is_none() && s.history_search.is_none() && s.worktree_info.is_none()
        && s.context_detail.is_none() && s.text_detail.is_none() && s.subagent_done.is_none()
}

pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if let Key::Modifier { modifier, pressed } = ev.key {
        match modifier {
            rune::Modifier::AltLeft | rune::Modifier::AltRight => {
                option_event(s, modifier == rune::Modifier::AltRight, pressed, !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.shift, tx.key_inferred(), tx);
            }
            _ if pressed => option_other(s),
            _ => {}
        }
    }
    // An incompatible Core blocks every action; the dialog clears itself when Core changes.
    if matches!(s.conn, Conn::Incompatible { .. }) { return true; }
    if s.general_picker.is_some() {
        crate::general_agents::picker_key(s, ev, tx);
        return true;
    }
    if crate::general_edit::key(s, ev) { return true; }
    if crate::commands::palette_unfocused_key(s, ev, tx) { return true; }
    // The alert's full text and the retry history are top layers (`alert.dismiss` / `alert.cancel`).
    if let Some(a) = s.alerts.detail.clone() {
        match ev.key {
            Key::Escape => s.alerts.detail = None,
            Key::Text(ref t) if t == "c" && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt => tx.copy(a.text.clone()),
            Key::Enter => {
                if let Some(id) = a.session.filter(|id| s.model.sessions.contains_key(id)) {
                    s.alerts.detail = None;
                    open_session(s, id);
                }
            }
            _ => {}
        }
        return true;
    }
    if s.retry_detail.is_some() {
        if ev.key == Key::Escape { s.retry_detail = None; }
        return true;
    }
    if crate::recorder_ui::key(s, ev, tx) { return true; }
    if crate::needs::key(s, ev, tx) { return true; }
    // The usage popup is the top layer: Escape and `r` belong to it while it is open.
    if crate::usage_ui::key(s, ev) { return true; }
    // The `/btw` listener and the Automations list own their modal's keys.
    if crate::btw::key(s, ev, tx) { return true; }
    if crate::automations::key(s, ev) { return true; }
    if crate::scheduled::key(s, ev, tx) { return true; }
    if crate::breadcrumbs::on_key(s, ev, tx) { return true; }
    // The manifest's escape chain, as far as Rune has its layers: overlays, then Settings, then interrupt.
    if ev.key == Key::Escape {
        let alert_focus = tx.focused().is_some_and(|k| k.starts_with("toast-") || k.starts_with("notification-"));
        if alert_focus && (s.alerts.detail.is_some() || !s.alerts.toasts.is_empty()) {
            crate::alerts::dismiss_top(s);
            return true;
        }
        if s.turn_details.close() { s.ui_version += 1; return true; }
        if s.context_popover { s.context_popover = false; s.model.bump(); return true; }
        if s.projects_overview.take().is_some() { return true; }
        if s.manager_ui.consent.is_some() { crate::manager::consent_answer(s, false); return true; }
        if s.manager_ui.context.take().is_some() { return true; }
        if s.manager_ui.card.is_some() { crate::manager::dismiss_card(s); return true; }
        if s.onboarding.open && s.provider_detail.is_none() {
            if s.onboarding.pick.take().is_some() { return true; }
            crate::onboarding::back(s);
            return true;
        }
        if s.image_edit.take().is_some() { return true; }
        if s.timeline_images.preview.take().is_some() { return true; }
        if s.resources.open { crate::resources::close(s); return true; }
        if s.inspector.is_some() { crate::inspector::close(s); return true; }
        if s.settings_data.remove("mcp_ui").is_some() || s.settings_data.remove("agent_picker").is_some() { s.settings_confirm = None; return true; }
        if s.provider_connect_picker { s.provider_connect_picker = false; return true; }
        if crate::accounts::cancel_rename(s) { return true; }
        if s.provider_detail.take().is_some() { s.provider_keying = false; s.provider_key = rune::TextEdit::new(""); s.settings_confirm = None; return true; }
        if s.manager_ui.menu_open { crate::manager::close_menu(s); return true; }
        if s.row_menu.take().is_some() { return true; }
        if s.link_menu.take().is_some() { return true; }
        if s.subagent_done.take().is_some() { return true; }
        if s.text_detail.take().is_some() { return true; }
        if s.worktree_info.take().is_some() { return true; }
        if crate::editor::changes::escape(s) { return true; }
        if s.editor.goto.take().is_some() || s.editor.find.take().is_some() {
            if let Some(file) = crate::editor::active_file(s) { tx.focus(format!("editor:{}", file.path), false); }
            return true;
        }
        if s.scm.output_open { s.scm.output_open = false; return true; }
        if s.scm.commit_menu || s.scm.stash_menu || s.scm.worktree_picker {
            s.scm.commit_menu = false; s.scm.stash_menu = false; s.scm.worktree_picker = false;
            return true;
        }
        if s.git_ui.input.take().is_some() || std::mem::take(&mut s.git_ui.picker) { return true; }
        if s.palette.is_some() || s.switcher.is_some() || s.turn_picker.is_some() || s.picker.is_some() || s.rename.is_some() || s.confirm.is_some() {
            s.palette = None; s.switcher = None; s.turn_picker = None; s.rename = None;
            crate::pickers::dismiss(s, tx);
            if !s.confirm.as_ref().is_some_and(|c| c.busy) { s.confirm = None; }
            return true;
        }
        if s.quick_open.is_some() { crate::quick_open::close(s, tx); return true; }
        if s.centre == Centre::Settings { crate::settings::escape(s); return true; }
        if !s.is_phone() && crate::board::visible(s) && crate::board_panel::escape(s, tx) { return true; }
        if crate::ask::escape(s, tx) { return true; }
        if crate::compose::cancel_dictation(s) { return true; }
        if let Some((sid, hid, stopping)) = s.model.selected()
            .and_then(|id| s.model.sessions.get(id).map(|ses| (id.to_owned(), ses)))
            .and_then(|(sid, ses)| ses.user_handoff().map(|h| (sid, h.id.clone(), h.stopping)))
        {
            if !stopping { stop_handoff(s, sid, hid); }
            return true;
        }
        if s.model.selected().and_then(|id| s.model.sessions.get(id)).is_some_and(|x| x.parent_id.is_some())
            && !s.model.selected().is_some_and(|id| s.model.busy(id))
        {
            crate::commands::run(s, "nav.back", tx);
            return true;
        }
        if s.model.selected().is_some_and(|id| s.model.busy(id)) { interrupt(s); return true; }
        if exit_zen(s) { return true; }
        return false;
    }
    if crate::manager::card_key(s, ev, tx) { return true; }
    if s.centre == Centre::Settings && crate::settings::nav_key(s, ev, tx) { return true; }
    // `dialog` context: Enter confirms a dialog when nothing inside it claimed the key.
    if s.confirm.is_some() && ev.key == Key::Enter && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift {
        crate::commands::confirm_current(s, tx);
        return true;
    }
    // The waiting card's modified keys and its bare keys while no text field has the caret.
    if crate::commands::dispatch_waiting_key(s, ev, tx) { return true; }
    // With no control focused and no overlay or Settings in the way, the timeline's keys act
    // (NSH's `timelineKeysActive`).
    let modal = s.centre != Centre::Session || s.palette.is_some() || s.quick_open.is_some() || s.switcher.is_some() || s.turn_picker.is_some() || s.general_picker.is_some() || s.general_edit.open
        || s.picker.is_some() || s.inspector.is_some() || s.projects_overview.is_some()
        || s.resources.open || s.row_menu.is_some() || s.usage_open || s.needs.is_some() || s.onboarding.open || s.image_edit.is_some()
        || s.btw.is_some() || s.automations.open || s.scheduled.open
        || s.scheduled_sidebar.menu.is_some() || s.scheduled_sidebar.confirm.is_some()
        || s.recorder.open || s.worktree_info.is_some() || s.context_detail.is_some() || s.text_detail.is_some() || s.subagent_done.is_some() || s.manager_ui.context.is_some() || s.manager_ui.card.is_some() || s.manager_ui.menu_open
        || s.scm.output_open || s.ticket_new.open;
    // A video file tab owns bare Space when no control has focus. The manifest's Space bindings are scoped to
    // a focused turn or Manager card, so a file tab does not collide with them.
    let space = matches!(&ev.key, Key::Text(t) if t == " ") && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift;
    // The video stage is the tab's own focus target; a focused button or slider keeps Space for itself.
    let video_focus = tx.focused().is_none() || matches!(tx.focused(), Some(k) if k == "video-stage" || k == "video-surface");
    if !modal && space && video_focus && !tx.text_focused() && crate::editor::toggle_active_video(s) { return true; }
    if !modal && tx.focused().is_none() && !tx.text_focused() && crate::commands::dispatch_context_key(s, "timeline", ev, tx) { return true; }
    crate::commands::dispatch_key(s, ev, tx)
}

fn option_action(s: &mut State, action: crate::option_gesture::Action) {
    use crate::option_gesture::Action;
    match action {
        Action::Start | Action::Toggle => dictate(s),
        Action::Stop => {
            if s.voice.recording.is_some() { crate::compose::stop_dictation(s); }
            else if s.voice.dictation != crate::voice::DictationPhase::Idle { crate::voice::cancel_dictation(s); }
        }
        Action::Cancel => {
            if !crate::compose::cancel_dictation(s) && s.voice.dictation != crate::voice::DictationPhase::Idle {
                crate::voice::cancel_dictation(s);
            }
        }
        Action::None => {}
    }
}

pub fn option_other(s: &mut State) {
    let action = s.voice.option_gesture.other();
    option_action(s, action);
}

pub fn option_event(s: &mut State, right: bool, pressed: bool, alone: bool, inferred: bool, tx: &mut Tx) {
    if !s.voice.option_key.unwrap_or(true) || (s.centre != Centre::Session && !s.ticket_new.open) || s.is_phone() || s.palette.is_some() || s.quick_open.is_some() || s.picker.is_some() || s.switcher.is_some() {
        s.voice.option_gesture.reset();
        return;
    }
    let now = crate::fmt::now();
    let action = if pressed { s.voice.option_gesture.press(right, now, alone) }
        else { s.voice.option_gesture.release(right, now, inferred) };
    option_action(s, action);
    if pressed { tx.wake_after(std::time::Duration::from_millis(300)); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn opening_a_session_in_a_project_still_loading_keeps_it_shown_beside_the_saved_tabs() {
        let path = std::env::temp_dir().join(format!("rune-go-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        crate::layout_store::set_test_layouts_path(Some(path.clone()));
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&json!({
            "projects": [{"id":"a","path":"/tmp/a"},{"id":"b","path":"/tmp/b"}],
            "sessions": [{"id":"s1","project_id":"a","directory":"/tmp/a"},
                {"id":"s2","project_id":"b","directory":"/tmp/b"},{"id":"s3","project_id":"b","directory":"/tmp/b"}]
        }));
        let tree = |p: &str| vec![Worktree { path: p.into(), branch: None, main: true }];
        assert_eq!(s.row_checkout("a", "/tmp/wt/x"), None, "nothing until the checkouts are listed");
        s.worktrees.insert("a".into(), vec![Worktree { path: "/tmp/a".into(), branch: Some("main".into()), main: true },
            Worktree { path: "/tmp/wt/feat".into(), branch: Some("feat/x".into()), main: false }]);
        assert_eq!(s.row_checkout("a", "/tmp/a/src"), Some(("main".into(), false)));
        assert_eq!(s.row_checkout("a", "/tmp/wt/feat"), Some(("feat/x".into(), true)));
        assert_eq!(s.row_checkout("a", "/tmp/wt/submodule-tree/"), Some(("submodule-tree".into(), true)), "a submodule's worktree");
        s.worktrees.insert("a".into(), tree("/tmp/a"));
        s.worktrees.insert("b".into(), tree("/tmp/b"));
        s.project = Some("b".into());
        crate::layout_store::switch(&mut s, "b", "/tmp/b");
        open_session(&mut s, "s3".into());
        press_project(&mut s, "a".into());
        let tabs = |s: &State| s.layout.groups.iter().flat_map(|g| g.tabs.clone()).collect::<Vec<_>>();
        let session = |id: &str| crate::layout::Tab::Session(id.into());

        // A reloaded page knows nothing of `b`'s worktrees until Core answers.
        s.worktrees.remove("b");
        open_session(&mut s, "s2".into());
        s.worktrees.insert("b".into(), tree("/tmp/b"));
        worktrees_arrived(&mut s, "b");
        assert_eq!(s.model.selected(), Some("s2"));
        assert_eq!(s.layout.focused().active_tab(), Some(&session("s2")));
        assert!(tabs(&s).contains(&session("s3")), "{:?}", tabs(&s));

        // Pressing the project tile instead still shows the saved layout's own active tab.
        press_project(&mut s, "a".into());
        s.worktrees.remove("b");
        press_project(&mut s, "b".into());
        s.worktrees.insert("b".into(), tree("/tmp/b"));
        worktrees_arrived(&mut s, "b");
        assert_eq!(s.layout.focused().active_tab(), Some(&session("s2")));
        crate::layout_store::set_test_layouts_path(None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn escape_in_the_composer_leaves_a_sticky_notice() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.alerts.push_sticky(crate::alerts::Level::Error, "Core restart failed: x", 10.0);
        let mut tx = Tx::default();
        // Composer focus (no focused key): Esc does not touch the notice.
        on_key(&mut s, &KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() }, &mut tx);
        assert_eq!(s.alerts.toasts.len(), 1, "Esc in the composer leaves the sticky notice");
        assert_eq!(s.alerts.history.len(), 1);
    }

    #[test]
    fn stale_core_banner_names_service_action_and_consequence() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.conn = Conn::Live;
        s.alerts.stale = true;
        let list = crate::alerts::banners(&s);
        let b = list.iter().find(|b| b.key == "core-stale").expect("core-stale banner");
        assert_eq!(b.text, "Nexus Core update ready");
        assert_eq!(b.sub, "Nexus Core is running older code than is on disk. Restart Core to load it; running turns are interrupted and are not resumed automatically.");
        assert_eq!(b.actions.first().map(|a| a.0), Some("Restart Core"));
    }

    #[test]
    fn reconnect_does_not_repeat_notices_or_move_focus() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&serde_json::json!({
            "projects":[{"id":"a","path":"/tmp/a"}],
            "sessions":[{"id":"s1","project_id":"a","directory":"/tmp/a"}]
        }));
        s.project = Some("a".into());
        s.model.select(Some("s1".into()));
        s.session_list_focused = true;
        s.focused_session_row = Some("s1".into());
        s.project_rail_focused = true;
        s.answer_focused = true;
        s.alerts.push(crate::alerts::Level::Info, "Note", None, 10.0);
        let mut tx = Tx::default();
        crate::app::on_sync(&mut s, SyncMsg::Reconnecting { attempt: 1, retry_in: 1.0, reason: "x".into() }, &mut tx);
        let snapshot = |s: &State, tx: &Tx| (
            s.session_list_focused, s.focused_session_row.clone(), s.project_rail_focused, s.answer_focused,
            s.project.clone(), s.model.selected().map(str::to_owned), tx.focused().map(str::to_owned),
            s.alerts.toasts.len(), s.alerts.history.len(),
        );
        let before = snapshot(&s, &tx);
        for _ in 0..2 {
            crate::app::on_sync(&mut s, SyncMsg::Reconnecting { attempt: 1, retry_in: 1.0, reason: "x".into() }, &mut tx);
            crate::app::on_sync(&mut s, SyncMsg::Live(Some("stream".into())), &mut tx);
        }
        assert_eq!(snapshot(&s, &tx), before);
    }

    #[test]
    fn pressing_a_project_without_sessions_opens_its_new_session_view() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&serde_json::json!({
            "projects":[{"id":"a","path":"/tmp/a"},{"id":"b","path":"/tmp/b"}],
            "sessions":[{"id":"s1","project_id":"a","directory":"/tmp/a"}]
        }));
        s.project = Some("a".into());
        s.model.select(Some("s1".into()));
        press_project(&mut s, "b".into());
        assert_eq!(s.project.as_deref(), Some("b"));
        assert_eq!(s.model.selected(), None);
        assert!(matches!(s.centre, Centre::Session));
        assert_eq!(s.layout.focused().active_tab(), Some(&crate::layout::Tab::NewSession));
        assert!(!s.sending);
    }

    #[test]
    fn general_is_selected_apart_from_the_project_and_a_real_project_clears_it() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.project = Some("a".into());
        show_general(&mut s);
        assert!(s.general);
        assert_eq!(s.project.as_deref(), Some("a"), "the stored project is untouched");
        press_project(&mut s, "b".into());
        assert!(!s.general);
        assert_eq!(s.project.as_deref(), Some("b"));
    }

    #[test]
    fn a_manager_session_refuses_steer_and_queue_and_archived_sends() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply(&serde_json::json!({"type":"session.created", "data":{"id":"m1", "kind":"manager", "revision":1}}));
        s.model.select(Some("m1".into()));
        s.draft.text = "hello".into();
        let mut tx = Tx::default();
        for mode in ["steer", "queue", "interrupt"] {
            s.alerts.toasts.clear(); s.alerts.history.clear();
            crate::compose::send(&mut s, mode, &mut tx);
            assert!(s.alerts.toasts.iter().any(|t| t.text == "Steer and queue are not available for Manager sessions"), "{mode}");
            assert_eq!(s.draft.text, "hello");
            assert!(!s.sending);
        }
        s.alerts.toasts.clear(); s.alerts.history.clear();
        s.model.apply(&serde_json::json!({"type":"session.updated", "data":{"id":"m1", "kind":"manager", "archived": true, "revision":2}}));
        crate::compose::send(&mut s, "send", &mut tx);
        assert!(s.alerts.toasts.is_empty(), "an archived Manager session is read-only, with no toast");
        assert_eq!(s.draft.text, "hello");
    }

    #[test]
    fn disabled_option_key_ignores_hold_and_double_tap() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.centre = Centre::Session;
        s.voice.option_key = Some(false);
        let mut tx = Tx::default();
        option_event(&mut s, false, true, true, false, &mut tx);
        assert_eq!(s.voice.option_gesture.poll(crate::fmt::now() + 1.0, false), crate::option_gesture::Action::None);
        option_event(&mut s, false, false, true, false, &mut tx);
        for right in [false, true] {
            option_event(&mut s, right, true, true, false, &mut tx);
            option_event(&mut s, right, false, true, false, &mut tx);
        }
        assert!(s.voice.option_gesture.deadline().is_none());
        assert_eq!(s.voice.dictation, crate::voice::DictationPhase::Idle);
        assert!(s.voice.recording.is_none());
        assert!(!crate::compose::dictation_listening(&s));
    }

    #[test]
    fn a_new_sessions_first_message_keeps_its_text_images_and_pastes() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.draft = TextEdit::new("first message");
        s.images.push(crate::compose::Image { id: "img1".into(), name: "Image A".into(), data_url: "data:image/png;base64,AA==".into(), preview: None });
        s.pastes.push(crate::compose::Paste { marker: "[Pasted ~2 tokens]".into(), text: "a long paste".into() });
        let draft = take_first(&mut s, "first message".into());
        assert!(s.draft.text.is_empty() && s.images.is_empty() && s.pastes.is_empty());
        restore_first(&mut s, draft);
        assert_eq!(s.draft.text, "first message");
        assert_eq!(s.images.len(), 1);
        assert_eq!(s.images[0].data_url, "data:image/png;base64,AA==");
        assert_eq!(s.pastes.len(), 1);
        assert_eq!(s.pastes[0].marker, "[Pasted ~2 tokens]");
    }

    #[test]
    fn root_completion_ignores_children_and_synthetic_idle() {
        let event = json!({"type":"session.status", "data":{"status":"idle", "turn_id":"t"}});
        assert!(!root_turn_finished(&event, Some("child"), Some("root"), true));
        assert!(root_turn_finished(&event, Some("root"), Some("root"), false));
        let synthetic = json!({"type":"session.status", "data":{"status":"idle"}});
        assert!(!root_turn_finished(&synthetic, Some("root"), Some("root"), false));
        // The root's own turn ended while a subagent still runs: silent until the tree settles.
        let own_turn_ended = json!({"type":"session.status", "data":{"status":"busy", "turn_id":"t", "turn_finished":true}});
        assert!(!root_turn_finished(&own_turn_ended, Some("root"), Some("root"), true));
        assert!(root_turn_finished(&synthetic, Some("root"), Some("root"), true));
    }

    #[test]
    fn an_idle_state_does_not_need_a_view_rebuild_every_second() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        assert!(!needs_second_redraw(&s));
        s.model.running.insert("ses_1".into());
        assert!(needs_second_redraw(&s));
        s.model.running.clear();
        s.recorder.phase = crate::recorder::Phase::Recording;
        assert!(needs_second_redraw(&s));
    }

    #[test]
    fn approval_replies_build_the_wire_bodies() {
        assert_eq!(approval_body("allow", None), json!({"reply": "allow"}));
        assert_eq!(approval_body("allow", Some("session")), json!({"reply": "allow", "scope": "session"}));
    }
    fn handoff_state() -> (State, Tx) {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head":1},
            "projects": [{"id":"p", "path":"/tmp/p"}],
            "sessions": [
                {"id":"root", "project_id":"p", "status":"idle", "revision":1,
                 "handoff": {"id":"hnd_1", "reason":"user", "status":"running", "started_at":12.0}},
                {"id":"child", "project_id":"p", "parent_id":"root", "status":"busy", "revision":1}
            ],
            "running": [{"session_id":"child", "id":"trn_child"}],
            "approvals": [], "questions": []
        }));
        s.model.select(Some("root".into()));
        s.project = Some("p".into());
        s.draft = TextEdit::new("keep this draft");
        (s, Tx::default())
    }

    #[test]
    fn esc_stops_a_user_handoff_without_clearing_the_draft_or_other_turns() {
        let (mut s, mut tx) = handoff_state();
        assert!(s.model.busy("child"), "child turn is running");
        assert!(on_key(&mut s, &KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() }, &mut tx));
        let h = s.model.sessions["root"].user_handoff().unwrap();
        assert!(h.stopping, "Esc moved the handoff to stopping before any interrupt");
        assert_eq!(s.draft.text, "keep this draft", "the draft is untouched");
        assert!(s.model.sessions["child"].status == "busy" && s.model.busy("child"), "the child's turn is not interrupted");
        // A second Esc while stopping does nothing and still keeps the draft.
        assert!(on_key(&mut s, &KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() }, &mut tx));
        assert!(s.model.sessions["root"].user_handoff().unwrap().stopping);
        assert_eq!(s.draft.text, "keep this draft");
    }

    #[test]
    fn automatic_handoff_has_no_escape_stop_rule() {
        let (mut s, mut tx) = handoff_state();
        s.model.apply(&json!({"id": 2, "type":"session.handoff_started", "session_id":"root",
            "data":{"handoff_id":"hnd_auto", "reason":"auto", "started_at":12.0}}));
        assert!(s.model.sessions["root"].handing_off);
        assert!(s.model.sessions["root"].user_handoff().is_none());
        // With the root idle, Esc takes its normal fallback and leaves an automatic handoff untouched.
        on_key(&mut s, &KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() }, &mut tx);
        assert!(!s.model.sessions["root"].handoff.as_ref().unwrap().stopping);
        assert_eq!(s.draft.text, "keep this draft");
    }

    fn zen_state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head":1},
            "projects": [{"id":"p", "path":"/tmp/p"}],
            "sessions": [
                {"id":"s1", "project_id":"p", "status":"idle", "updated":2.0, "revision":1},
                {"id":"s2", "project_id":"p", "status":"busy", "updated":3.0, "revision":1}
            ],
            "running": [{"session_id":"s2", "id":"trn_s2"}],
            "approvals": [], "questions": []
        }));
        s.project = Some("p".into());
        s.model.select(Some("s1".into()));
        s.layout.groups[0].tabs = vec![crate::layout::Tab::Session("s1".into())];
        s.layout.groups[0].active = Some(0);
        s
    }

    #[test]
    fn zen_restores_the_exact_shell_state_on_toggle_and_escape() {
        let mut s = zen_state();
        s.left_open = true;
        s.right_open = true;
        s.left_tab = LeftTab::Files;
        s.centre = Centre::Session;
        toggle_zen(&mut s);
        assert!(s.zen.is_some());
        assert!(!s.left_open && !s.right_open, "rail and sidebars are hidden");
        assert!(s.left_tab == LeftTab::Files && s.centre == Centre::Session);
        let mut tx = Tx::default();
        assert!(on_key(&mut s, &KeyEvent { key: Key::Escape, mods: rune::Mods::default() }, &mut tx));
        assert!(s.zen.is_none());
        assert_eq!((s.left_open, s.right_open), (true, true), "Esc restores exactly");
        assert!(s.left_tab == LeftTab::Files && s.centre == Centre::Session);

        toggle_zen(&mut s);
        toggle_zen(&mut s);
        assert!(s.zen.is_none());
        assert_eq!((s.left_open, s.right_open), (true, true), "running it again restores exactly");
        assert!(s.left_tab == LeftTab::Files && s.centre == Centre::Session);
        // Zen is never part of the saved layout.
        toggle_zen(&mut s);
        let saved = serde_json::to_string(&s.layout).unwrap();
        let restored = crate::layout::Layout::from_saved(&saved).unwrap();
        assert!(restored.groups.len() >= 1);
        assert!(s.zen.is_some());
    }

    #[test]
    fn asking_for_a_hidden_surface_ends_zen_and_shows_it() {
        let zen = |left: bool, right: bool| {
            let mut s = zen_state();
            (s.left_open, s.right_open) = (left, right);
            toggle_zen(&mut s);
            s
        };
        let mut tx = Tx::default();

        let mut s = zen(true, false);
        toggle_settings(&mut s, None);
        end_zen_for_hidden_surface(&mut s);
        assert!(s.zen.is_none() && s.centre == Centre::Settings, "Settings shows");
        assert_eq!((s.left_open, s.right_open), (true, false), "the shell behind it is as it was");

        let mut s = zen(false, true);
        crate::find_files::open(&mut s, &mut tx);
        end_zen_for_hidden_surface(&mut s);
        assert!(s.zen.is_none() && s.left_tab == LeftTab::Search);
        assert_eq!((s.left_open, s.right_open), (true, true), "Search shows and the right side is restored");

        let mut s = zen(true, false);
        s.right_open = true;
        end_zen_for_hidden_surface(&mut s);
        assert_eq!((s.zen.is_none(), s.left_open, s.right_open), (true, true, true));

        // Opening a file, a session or the palette stays in zen.
        let mut s = zen(true, true);
        crate::layout::open(&mut s, crate::layout::Tab::Session("s2".into()));
        s.palette = Some(crate::commands::Palette { query: TextEdit::new(""), idx: 0, unfocused: false });
        end_zen_for_hidden_surface(&mut s);
        assert!(s.zen.is_some());
    }

    #[test]
    fn escape_priority_closes_layers_and_a_dropdown_before_leaving_zen() {
        let mut s = zen_state();
        toggle_zen(&mut s);
        s.palette = Some(crate::commands::Palette { query: TextEdit::new(""), idx: 0, unfocused: false });
        let mut tx = Tx::default();
        let esc = KeyEvent { key: Key::Escape, mods: rune::Mods::default() };
        assert!(on_key(&mut s, &esc, &mut tx));
        assert!(s.palette.is_none(), "the palette takes Esc first");
        assert!(s.zen.is_some(), "zen stays while the palette was open");

        s.breadcrumbs.open = Some(crate::breadcrumbs::Open {
            group: 1, file: crate::layout::FileRef { project: "p".into(), root: "/tmp/p".into(), path: "src/a.rs".into() },
            host: false, anchor: 0, at: (10.0, 20.0), browse: "src".into(), current: "a.rs".into(),
            request: 1, entries: Vec::new(), idx: 0, loading: false, error: None,
        });
        assert!(on_key(&mut s, &esc, &mut tx));
        assert!(s.breadcrumbs.open.is_none(), "the breadcrumb dropdown takes Esc first");
        assert!(s.zen.is_some(), "zen stays while the dropdown was open");
        assert!(on_key(&mut s, &esc, &mut tx));
        assert!(s.zen.is_none(), "with nothing else handling Esc, zen leaves");
    }

    #[test]
    fn a_pending_approval_in_a_hidden_session_shows_in_zen() {
        let mut s = zen_state();
        s.model.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head":1},
            "projects": [{"id":"p", "path":"/tmp/p"}],
            "sessions": [
                {"id":"s1", "project_id":"p", "status":"idle", "updated":2.0, "revision":1},
                {"id":"s2", "project_id":"p", "status":"busy", "updated":3.0, "revision":1}
            ],
            "running": [{"session_id":"s2", "id":"trn_s2"}],
            "approvals": [{"id":"ap1", "session_id":"s2", "tool":"bash", "args":{}}],
            "questions": []
        }));
        s.model.select(Some("s1".into()));
        toggle_zen(&mut s);
        assert_eq!(zen_waiting(&s), Some(("s2".to_owned(), 1)), "the hidden approval shows in zen");
        // The indicator leaves zen and opens the waiting session.
        assert!(exit_zen(&mut s));
        assert!(s.zen.is_none());
        open_session(&mut s, "s2".into());
        assert_eq!(s.model.selected(), Some("s2"));
        assert!(zen_waiting(&s).is_none());

        // An approval in the focused session is already on that session's timeline, not hidden.
        toggle_zen(&mut s);
        s.layout.groups[0].tabs = vec![crate::layout::Tab::Session("s2".into())];
        s.layout.groups[0].active = Some(0);
        assert!(zen_waiting(&s).is_none());
    }

}
