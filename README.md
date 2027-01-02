# nexus-rune

The Rune client for Nexus: one Rust UI, built on [Rune](https://github.com/anomalyco/rune), for the browser
(wasm), a native macOS window, iOS and Android tablets, with a phone layout and an installable PWA.

## Part of Nexus

`nexus-rune` is the Rune client of Nexus Core's HTTP API. It is one component of Nexus, composed by
[Nexus Prime](https://github.com/nottherealsanta/nexus), which includes it as a git submodule at `nexus-rune/`
and launches it through `scripts/nexus` (`nexus web|macos|pwa|ios`). It builds standalone against the
published component repos ([nexus-interface](https://github.com/nottherealsanta/nexus-interface),
[nexus-vt](https://github.com/nottherealsanta/nexus-vt),
[nexus-annotate](https://github.com/nottherealsanta/nexus-annotate),
[nexus-recorder-spool](https://github.com/nottherealsanta/nexus-recorder-spool)), pinned by git rev.

It needs a running Nexus Core to be useful (start one from Nexus Prime); the native app reads the address from
`nexus-core.json` or the Connect screen.

Android is built from `android/` with `rune android build` (`nexus android` in Prime). It shows the desktop layout,
reaches Core over plain HTTP (for a tailnet; no TLS), and has no audio capture or playback yet.

```sh
cargo test --locked          # the gate (rust-toolchain.toml pins the toolchain)
cargo build --release        # native macOS binary: target/release/nexus-rune
node --test scripts/pwa-assets.test.mjs
```

The web bundle is built with Rune's `scripts/web-build.sh nexus-rune --out dist` (see Rune's README), and the
PWA assets are added with `node scripts/pwa-assets.mjs dist-pwa`. The latter finds the brand icons in
`../interface/brand` (Prime layout) or `../nexus-interface/brand` (sibling checkout); set `NEXUS_BRAND_DIR` to
override and `NEXUS_NSH_THEME` to read the PWA colours from a generated `nexus-nsh/gen/theme.json`.

## Phone motion

A deeper page (a conversation, a subagent, Files, a file, a Settings section) slides in over the one it came from,
and Back reverses it. A drag from the left edge moves the page with the finger and completes past 40% of the width
or with a rightward flick. Reduced motion crossfades instead; the drag still follows. Tab switches, notifications
and links do not animate. Lists return to where they were scrolled, and the active tab or the title bar scrolls to the
top. The motion lives in `src/phone.rs` and draws with live values,
so a moving page does not rebuild the view. The web app pushes no history entries, leaving the browser nothing to
swipe back to.

Pickers and the session and project menus are sheets (`src/phone_sheet.rs`): they rise, follow a downward finger
and close past 100 px or faster than 0.5 px/ms. A list that is scrolled takes the drag itself (the handle and head
still move the sheet); the sheet takes over from the next drag once the list is at its top. Approval and question
sheets cannot be dragged. In the web app the conversation takes its new size when the browser reports the keyboard,
and since the web cannot move the iOS keyboard with the finger, dragging the conversation down across the
composer's top edge closes it at once.

## Loading on the phone

- A conversation (history, diagnostics, context, queued inputs, pictures) is read only while its page is shown.
  Triggers of one connection share one read; a reconnect on another page reads it again when it is opened.
- Timeline pictures load within about a screen and a half of the view, newest first, four at a time. The desktop
  still loads every picture of an open timeline.
- The web build keeps the last Sessions list in browser storage (ids, titles, projects, statuses, times and
  waiting marks, at most 128 KB, per Core) and draws it, marked `Updating…`, before Core answers. Nothing on it
  can approve, send or delete until the live snapshot replaces it. A rejected (unauthorised) connection drops it.
- `pwa-assets.mjs` replaces Rune's page with a loading screen (name, progress of what crosses the network, a plain
  sentence and **Try again** when nothing arrives for 20 s or loading fails). The page downloads the program once,
  checks each file against its hash and keeps it in a cache named after the build; the service worker takes it from
  there.
- A cached build always starts at once, also when the computer is unreachable. A newer build downloads completely
  beside it; **Update ready · Reload** then appears, and it is used at the next start anyway. Reload is refused
  while something unsent would be lost: pictures, long pastes, half-chosen answers or an edit of a waiting message.
  If Core is too new for the cached client, the update is downloaded in view and the app
  restarts into it. The old cache is removed after the new build has started once.
- Unsent text is kept in browser storage as it is typed (at most 256 KB, per Core) and returns to its session after a
  reload, an update or a closed page. A rejected (unauthorised) connection drops it. The native iOS app does not store
  it yet.
- Fonts are not waited for on a first visit. The build writes brotli 11 and gzip files beside the originals; the
  host (`nexus-nsh/scripts/serve.mjs`) sends them as they are.

## Sending

A sent, steered or queued message appears at the end of its session's timeline immediately, dimmed and marked
`sending…`, with the same text, paste chips and attachment thumbnails a confirmed row shows. Core's own event
replaces it (FIFO per session: a send by the user's message, a steer or queue by its pending input); other
sessions' events leave it alone. If the prompt POST fails, the row goes and the text and attachments return to an
empty composer with the error notice. A snapshot or reconnect drops every local row, because the snapshot is the
truth. Local rows are never stored or sent anywhere but the prompt request.

Sending in an archived session opens **Resume archived session**. Cancel (the default) keeps the draft and
attachments. Resume unarchives the whole tree before sending to the selected session. If unarchiving fails,
the prompt is not sent. The explicit **Unarchive** command shows the same warning without sending a message.

A provider error is current status, not permanent history: it goes when the session starts another step or message, or while a newer turn runs, even if that turn has no summary yet. Once the session is idle only the latest turn's error shows (as in the TUI); the inspector keeps every failure. Interruptions stay in the timeline.

## Copy confirmation, user messages and tabs

A successful copy (message, turn, table, code block) replaces only the activated control's icon or label with a checkmark (accessible label **Copied**) for 1.5 s and keeps it visible even when the pointer leaves; each control has its own identity, so two identical code blocks never confirm together. A failed clipboard write shows nothing. User messages sit on the neutral panel surface with a rail; the active tab has a 2 px top bar in text colour, and every tab reserves room for its close button, shown on hover (`layout.tab_close` closes the active tab from the keyboard), so titles truncate without moving it.

## Quoting timeline text

Selecting text in the timeline (user message, reply, reasoning, tool output, code or notice) shows a small
`“` button just above the selection, right-aligned to the first visible selected line; with no room above it
sits below the last visible line, inside the timeline and clear of the selected text. It is an overlay, so it
never moves the timeline, and it hides while a drag is still in progress, while the selection is scrolled out
of view, or while a dialog or palette is open. It has no button when the session has no usable composer.

Clicking the button, pressing **⌘⇧.** (**Ctrl+Shift+.** outside macOS), or running **Quote selection in
composer** in the command palette appends the selected text to the end of that session's composer as one
Markdown quote: every line gets `> ` (an empty line inside becomes `>`), line endings are normalised, outer
blank lines are dropped, indentation is kept and an existing `>` becomes `> >`. Existing draft text, images and
collapsed pastes stay; there is one blank line before and after the quote, the caret lands below it, the
composer takes focus, the selection clears and nothing is sent. One undo removes the quote. Opening the palette
over a selection opens it non-modal so the selection survives while its rows are filtered and run. Quoting works
while a turn is running and a selection survives text streamed into the reply afterwards. Selections outside
the timeline (composer, editor, terminal, browser, dialogs) show no button and the shortcut does nothing.
A selection too large for Rune to collect shows **Selection is too long to quote. Select a smaller part.**
This is a Rune-only capability (the TUI is unchanged).

## Phone smoothness

**Windowed timeline (phone only).** Once a conversation has more than 24 rows, only the rows near the screen are built
and mounted (0.75 screen of overscan ahead, 0.35 behind); the others keep their measured or estimated height. Settled
rows are cached, so a streaming token rebuilds only the reply that is growing, and live deltas are applied at once but
drawn on the next frame. The desktop builds every row and draws each delta as before. A reader's place is kept when
rows above change height, when older history loads, on a jump to a message and on going back to a conversation.

**`?perf=1`.** Open the web client with `?perf=1` for a corner readout of what the device draws: frames a second,
median, p95 and worst frame CPU time, missed frames and long tasks. Tap it to copy the line. Without the parameter
nothing is measured or changed.

## Breadcrumbs, group focus and zen

Source and media headers show the path as breadcrumb segments instead of one path string: the folders from the workspace or worktree root to the file, or from `~` or `/` for host files. Clicking a segment opens a dropdown of the entries beside it (folders first, the current entry marked); choosing a folder shows its contents in the same dropdown, and choosing a file opens it through `open_path` as a preview tab in the same group. Arrows move, Enter chooses and Esc closes; a short header collapses the middle segments into `…` while the file name stays visible. A dropdown lists its folder only when opened and drops stale replies. Diff tabs keep their own header.

Ctrl+1 to Ctrl+4 (`layout.focus_group_1` … `layout.focus_group_4`) focus groups in reading order, left to right then top to bottom, and are unavailable when that group does not exist. Cmd+1 and Cmd+2 still switch sidebar tabs, and a focused terminal keeps Ctrl+1 to Ctrl+4.

Zen mode (`layout.zen`, Ctrl+X then `z`) hides the project rail, both sidebars and the top bar and shows only the focused group. Running it again or pressing Esc when nothing else handles Esc restores the exact previous shell state; it is never persisted. Any hidden approval or question stays as a small waiting pill in the corner, and clicking it leaves zen and opens that session. Palette session and file opens work inside zen.

## Images in replies

Assistant Markdown images (`![alt](src)`) are drawn scaled to the column width, keeping their aspect ratio. `data:image/...;base64,` sources decode locally; relative, absolute, `~` and `file://` sources are read from Core through the authenticated `GET /api/session/{session_id}/image?src=…` route (up to 64 MiB), cached per session and source. `http(s)://` sources stay as the fallback text, and a source Core cannot provide keeps the broken-image fallback without being fetched again. A fetch that fails while its reply is still streaming is not final: it is made once more when the message is stored.

## Links in replies

Web links and `http(s)://` URLs written as inline code follow the `links.open_in` setting (Nexus browser by default); Cmd-click (Ctrl on other platforms) opens the other destination. Inline code that names a workspace file path (for example `src/ui.rs:1820`) is a link only once Core confirms the path exists as a file or folder; until then, and when it is missing or the check fails, it stays plain inline code. Confirmed path links use the body text colour and keep their inline-code font and background, underlining on hover. Ordinary Markdown links (`[text](url)`) use the body text colour with a resting underline. Markdown file links are clickable too: plain click opens a file tab, scrolled to the line when a `:line` or `:line:col` suffix is given, and Cmd-click opens it with the system default app on a local Core (the web build, a remote Core, or an unshown file falls back to the file tab). A missing file shows `File not found`.

Pending steers and queued messages reserve their own space between the timeline and composer, rather than
covering the latest timeline rows. Their text aligns with the draft, and the composer’s top corners
match the pending message panel while it is visible. The list scrolls when it has more than four rows.

Every pending row has a visible **Edit** button, and queued rows also have **Steer**. Steer rows have
**Interrupt**, which stops the running turn and starts a new one with that message first. Edit puts the
text in the composer while the input stays in the stack (Core keeps its id, mode and attachments); Enter saves
it with a PATCH, never a new send, and Esc cancels. If Core dispatched the input meanwhile, a toast says it was
already sent and the edited text stays in the composer as an unsent draft; nothing is resent. With text in the
composer the send control is labeled: **Send** when idle, **Interrupt**, **Queue** and **Steer** while busy
(tooltips show the manifest keys). The draft, caret and focus survive streaming, status updates and
reconnects, and cancelling the model/agent/effort picker returns focus to the composer unless the user has
moved it to another surface.

On desktop, questions sit above the normal composer, whose placeholder says **Add more details here**. Type or use the mic to
answer or add context; each question keeps its own text, and the ordinary composer draft returns afterward.

When a slash-command suggestion is highlighted, Enter runs it and Tab completes its name without sending.
Up and Down select a suggestion; modified send shortcuts retain their usual behavior.

On desktop, the composer uses compact agent, model and effort controls. The agent label starts at the
same left edge as the draft and the folder line below the card. The context meter sits inside the card right above
the send control, on the draft's last line: the share of the window (`23%`) when it is known, otherwise the token
count (`80 tok`), with `~` marking estimates. The draft wraps before it, and Send, Stop, the mic and the timer never
move as it changes.
In an idle session whose last turn was interrupted, failed or recovered, **Continue** takes the meter's place (on the
phone too); it is not offered in drafts, archived, Manager or external-worker sessions.
Collapsed activity groups keep failed members visible with their own `failed` mark; the group header does not count failures.

A connected provider's details add another account of it ("Claude 2"), which can be renamed or removed there (not on the phone). Models and usage of an extra account carry its name.

Open provider usage with Ctrl+U, Cmd+Shift+U, `/usage`, or the Provider usage rail button.

Click the context meter for occupancy, remaining tokens, price tiers when known, cached-input
percentage, and session token usage and cost. There is no hover readout. The **More** button opens **Context** in
the right sidebar, with an occupancy grid, a cache bar, an estimated breakdown separating conversation,
tool calls and results, and tool definitions, and session details.
The sidebar labels estimates once per section, without `~` on the figures.
The right sidebar's **Inspector** section (`inspector.toggle_panel`, ⌘⌥I; remembered in the client prefs) lists the
selected session's model, tokens, cache hit, turn time, current or last request and recent steps; a row opens the
full inspector at that record, as does **Open in inspector** (or `i`) on a tool row. It folds away, keeping the saved
state, when the conversation column would be under 560 px.
Use the copy icon beside the session ID to copy it.

**Fork from a message.** A user message has a **Fork** control beside **Copy** (Rune: the branch icon beside the copy icon on the hovered or
focused row, the row menu, and key `f` on a focused user message, `message.fork`). It asks first (`Fork from this message`: the source
message, the destination a new session, parent unchanged, draft unsent), and Cancel sends nothing. Confirm posts once to
`POST /api/session/{id}/fork` with one `Idempotency-Key` that a retry after a failure reuses, then opens the new idle
session with the message's text, collapsed pastes and images in its composer. Nothing runs. Not a Git snapshot and not
the read-only agent fork. Unavailable while the session is busy.
The **Subagents** tab shows the viewed session’s descendants, their status,
agent and model, last measured context, retained tool-call count, and estimated cost. Choose a row to
open that session. The composer’s subagent count and `/subagents`
open the tab directly on desktop.
In split layouts, navigating into a subagent or back to its root changes only that group's session view.

How everything looks, and the colours, are in Nexus Prime's [DESIGN.md](https://github.com/nottherealsanta/nexus/blob/main/DESIGN.md); the phone's own rules are in [docs/phone-design.md](docs/phone-design.md).

The left sidebar lists sessions under **Needs you** and **Working** (with counts), then **Today**, **Yesterday** and **Earlier** by the local calendar date of the last user message (creation date when there is none); Yesterday is the previous calendar day, not the last 36 hours. A row has its mark, title and the time of the last user message, which is what the list is ordered by; a second line appears only for a branch other than `main` or `master`, a linked worktree, the session's ticket (the board icon, number and title; only the number beside a branch; not on the phone), open browser tabs (a globe and their number, its subagents' included; not on the phone), subagents (working of all, `2/12`), running shells beside another mark, or a search hit. Every row has the same height; without a second line the title is centred. Sessions, Files and Git are icons at the sidebar's right edge in the top bar, which also holds the session tabs of an unsplit window; **◆ 1 needs you** there goes to another session that waits. A **Subagents** section below the list follows the viewed session tree: direct children with their own children nested below at every level and tied to them by tree lines (so is the list behind the subagent count), siblings sorted by latest user or parent message (launch time before one arrives), the timeline's agent-coloured activity marks, `N active` in the header, a status line per row (`Working`, `Waiting for approval`, `Waiting for answer`, `Waiting on child`, `Disconnected`, `Failed`, `Finished`, age after it) and a `↑` parent row; one press opens a row. A folder link that cannot be revealed says why in the notice and neither changes the workspace nor opens a file. **Copy Path** (right-click menu and `copy.file_path`) copies the selected file or folder's full path.

While a session is working, the composer shows Interrupt only when it has no message or active dictation.
Typing, attaching an image, or starting dictation switches it to Send. Sending during dictation waits for the
final transcript before delivering the message. Switching sessions, opening New session or closing the tab (on the phone,
also leaving the conversation) stops recording; the transcript goes to the draft or question answer where dictation started, unsent.
When speech recognition is ready, Rune plays the short start chime before opening the dictation microphone.

## Language servers

On desktop and web, Settings › Tools has a **Language servers** switch and, while it is on, one row per
language from Core: its switch, its state, **Copy install command** when it is not installed and **Stop**
while it is running or indexing. The rows refresh every five seconds while the page shows. The phone has no
language server rows.

## Wake word

On native macOS, Settings › Voice and speech has an offline wake word (off by default): listen for
**Nexus** and/or **Hey Nexus** at low, normal or high sensitivity. Audio stays in memory and only the
detection (phrase, score, time) goes to Core. Core coordinates one listener across clients; the header
shows **Listening** here or **Listening elsewhere** when the TUI holds it. The listener pauses while
dictation, recording, a Manager voice call or Nexus speech plays, and a detection starts dictation exactly
like the shortcut. The browser and iOS build have no wake rows.

## Manager voice

The desktop header's Manager control is a dot matrix directly before the right-sidebar toggle, 48 columns wide
narrowing to 24 with the window. It is labelled **Start Manager call** or **End Manager call**. Under the pointer
or keyboard focus it twinkles blue when there is no call, and turns the live animation red during one. A left
press starts or ends the call, and the new look waits until the pointer or focus leaves and returns; a right click opens its menu. Reduced motion shows the same looks held still.

The Manager voice follows Core's `manager.mode`: `duplex` (default, AmphionLive at `manager.duplex_url`,
default `ws://127.0.0.1:8765/voice`), `live` (GPT-Live) or `cascade` (local Cascade). All three use the same 24 kHz PCM16 `/api/manager/live/{start,stop,audio}` route
and controls; only `live` asks for the separate GPT-Live consent. Typed messages work without voice, and the
phone's existing Manager voice buttons use the same modes.

## Large pastes

A paste of 500 characters or more shows as one inline `[Pasted ~N tokens]` marker in the composer (no separate row). Paste the same text again to reveal it in place (undoable); with a selection a new marker is inserted. In the timeline the sent message shows the marker inline, in order; click it to read the full text.

## Files and Git

**⌘P** opens **Quick Open**, a VS Code-style file picker. With an empty query it lists the focused
session's open file tabs first, then recent files, without duplicates. Typing searches workspace files
through Core's fuzzy index, showing the file name first and the directory muted, with the matched
characters highlighted (non-ASCII names included). A query starting with `/` or `~` completes host paths
from `/api/fs/list`: folders end in `/`, Tab completes the selected entry, and Enter on a folder is
handled by the shared opener (reveal in the Files sidebar inside the workspace, otherwise the system file
manager). Host path completion is only available to the trusted local client; other clients see a
one-line explanation instead of results. A trailing `:line[:col]` applies to the chosen file, `@` says
symbols are not available yet, and a leading `>` switches to the command palette with the rest of the
text. Enter opens a pinned tab, **⌘Enter** opens to the side, Up/Down move, clicking a row works, and
**Esc** closes and restores focus. File names containing `#` or `%` open literally. **⌘⇧P** opens the
command palette; Markdown preview stays **⌘⇧V**. The TUI keeps `ctrl+p` for its palette and
`ctrl+shift+p` for Markdown preview. In a web browser, the browser may reserve Cmd/Ctrl+P for Print.

On macOS, **⌘O** opens the system file picker. Pick a file anywhere on this Mac, including outside a
workspace. **⌘S** saves edited text to the selected file; if it changed on disk, compare your changes
before reloading. This is a local operation, not a request for access to a remote Core's filesystem.

The Files sidebar creates and renames entries inline in the tree (Enter commits, Esc cancels, blur commits only a
changed valid name; F2 renames and preserves the extension), deletes to the Trash after confirmation, duplicates,
copies relative paths, collapses all folders, opens a workspace folder or a file's folder in an integrated terminal,
and moves tree entries by drag and drop (file moves at once with an Undo notice, folder moves confirm, hover expands
after 700 ms, Finder drops are ignored). Settings > Editor > **Reveal active file in Files** (default off) expands
and scrolls to the active tab without taking focus. **Open Folder…** adds an outside folder as a session-scoped
section through `/api/fs/list` and `/api/fs/mutate`, with host-file tabs and no search, watcher or Git badges; see
[docs/files.md](../docs/files.md#explorer-rune).

In a text tab, use **⌘F** to find, **⌥⌘F** to focus replacement, or **⌃G** to jump to `line` or
`line:column`. The source footer shows the one-based cursor position; click it to jump. Search and
line navigation use Markdown source so matches include markup.

**⌘⇧F**, or **Find in Files** in the palette, opens **Search** in the left sidebar; it has no icon.
It is a content search over the Files root (the project
checkout or the selected session worktree) through Core's `GET /api/project/{id}/files/grep`. A
selection in the editor seeds the query. Toggle **Aa** (match case), **W** (whole word) and the
regular-expression button; **Filters** reveals optional include and exclude globs. Results are grouped by
file with a match-count badge and collapsible headers; each line is one row whose text trims leading
whitespace and windows around its first match (with a leading ellipsis when cut), highlighting every
match on the line, and clicking a row or pressing Enter with the arrow keys opens the file tab at
that line and the first match's column while keeping the panel open. Esc returns focus to the editor. Queries debounce
200 ms and stale replies are dropped; the query and results survive switching sidebar tabs. The
panel shows empty, searching, no-results, invalid-regex and truncated-limit states. Core skips
ignored, hidden, binary, symlinked and over-1 MiB files, returns at most 2,000 matches (200 per
file, every match in a line counted separately) in 10 seconds, and uses `rg` when available with
an identical Python fallback. Rune now uses **⌘⇧F** only for Find in Files; Search sessions
(`session.search`) keeps its TUI `ctrl+f` key and in Rune stays in the palette, the Sessions
search button (**⌘K**) and `/search`. The TUI and phone have no Search sidebar.

The find bar has case, regex (`.*`) and whole-word (`ab`) toggles; an invalid regex shows a quiet
"Invalid regex" status, and Replace / All honour all three options with `$1` capture groups. The
editor is multi-cursor: **⌥-click** adds a caret, **⌘D** selects the word then adds the next
occurrence, **⌥⌘↑/↓** adds a caret above/below, and **Esc** collapses to one caret first. **⌥↑/↓**
moves lines, **⇧⌥↑/↓** duplicates them, **⌘/** toggles the language's line or block comment (scoped
to the focused editor, so the global help shortcut still works elsewhere), **Tab/⇧Tab** indents and
outdents: with an empty caret or a selection on one line, **Tab** inserts to the next tab stop at
each caret (a tab character with Tab indentation, replacing a same-line selection), while a
multi-line selection indents its lines; **⇧Tab** outdents each caret's line, and the palette's
Indent selection / Outdent selection commands stay line-based. Enter auto-indents, and
brackets/quotes auto-close with matching-bracket highlight. **⌥Z** toggles word wrap and
**⇧⌥Z** marks spaces/tabs; subtle indentation guides are on by default at leading-whitespace
indentation stops. **Settings › Editor** holds **Auto-save**, **Trim trailing whitespace on save**
and **Final newline on save** (both off by default), **Indentation guides** and **Default Markdown
view**; the editor's gear strip (or **Open editor settings** in the palette) is a shortcut to the
same settings, stays in sync with Settings, and is remembered for this Rune client.

The extended source footer shows `Ln, Col`, selected count, caret count, language, indentation,
encoding and line endings. Clicking the language or indentation opens a small picker to override it
for the file; indentation defaults to detection from content, with Spaces 2/4/8 and Tabs choices.
Highlighting uses the toolkit's language path table (Rust, Python, TypeScript/TSX, JavaScript/JSX,
JSON, TOML, YAML, Markdown, HTML, CSS, shell, SQL, Swift, Kotlin, Go, C/C++, Java, Ruby, Dockerfile,
Makefile, PHP, C#, XML) plus shell dotfiles such as `.zshrc` and `.bashrc`.

Markdown opens in **Rich** by default. Hover over the toolbar icons for their names. **Source** edits the whole file. **Live** renders the document;
click a block to edit its Markdown while surrounding blocks stay rendered. The active block shows the current buffer's source line numbers in a quiet margin gutter (one number per physical line), uses prose typography for prose, and grows or shrinks to fit its wrapped text. **Rich** lets you type directly
in formatted paragraphs and `#` headings. For complex structures such as lists, tables, fenced code and HTML,
switch to Live or Source. **Settings › Editor → Default Markdown view** (also in the editor's gear
strip) remembers Live or Rich on this client.

The Files pane opens a file tab for any workspace file. The tab is decided by extension:

- **Images** (`png`, `jpg`/`jpeg`, `gif`, `webp`, `bmp`, `ico`, `svg`) are read from Core's raw file route
  (`GET /api/project/{id}/file/raw`) and shown centered, fit to the tab and never enlarged past 100%, with the
  filename, pixel dimensions, file size and zoom percentage above them. **Fit** and **100%** buttons toggle the
  view; `⌘+`/`⌘-` (while an image tab is focused, ahead of whole-UI zoom), pinch, and `⌘`+wheel zoom, and dragging
  pans the zoomed image (clamped to its edges). Animated GIF and WebP play, and stay on their first frame under
  reduced motion (`ui.reduced_motion` or the OS setting); SVG renders.
- **Text** is editable over `rune-kit`'s `CodeEditor`; the editor fills the tab (gutter, text background and click
  target included) and scrolls for long files.
- **Video** (`mp4`, `m4v`, `mov`, `webm`) plays in the tab through Rune's `Player` and Core's raw file route:
  contain-fit with neutral letterboxing, a header with filename, resolution, duration and size, and play/pause,
  seek, mute and loop controls. There is no autoplay; Space toggles playback while the video stage has focus. A
  player that cannot load (an unsupported platform such as iOS, or a broken clip) falls back to the info card below.
- **Audio** (`mp3`, `wav`, `m4a`, `ogg`, `flac`) plays in a simple tab player (play/pause, seek, time, mute)
  over the same `Player` and raw route. Nothing autoplays on open. A format the framework or platform cannot
  decode falls back to the info card below.
- **PDF** and **anything else**, or a text file Core answers `415 not_text`, show the file info card: filename,
  MIME type, size, "Binary file" or "File too large for the editor (max 1 MiB)" with "Files over 1 MiB open in
  your system editor." and "Open in default app". PDFs have no in-app viewer.

**Source Control (Git pane).** The left sidebar's Git view is a Source Control panel built from Core's full Git API
(`docs/git.md`): a commit message box that grows to eight lines, with a **Commit to <branch>** button (short sha when
detached, branch name on an unborn HEAD) and a menu for Commit, Amend last commit, Sign off (remembered) and Commit
all. `⌘↩` commits only while the message box is focused; the draft is kept per worktree until a commit succeeds, and
survives refreshes and failed commits. Amend fills the box with the last commit message when empty and warns when
that commit is already on the upstream (`ahead` is 0). Commit all is offered only when nothing is staged, says so,
stages everything and then commits. **Merge Changes** appears only when there are conflicts; **Staged Changes** and
**Changes** show their file counts and `+N −M` totals from Core's `staged_*`/`unstaged_*` fields. Untracked files show
`U`. Trees compact single-child folders; a remembered Tree/List toggle switches to a flat list. Hover or keyboard
focus reveals Stage/Unstage and Discard on each row; section headers offer Stage all, Unstage all and Discard all.
Every discard asks first, naming the file or the number of files, and says untracked files will be deleted.
Conflicted rows open the file and offer Accept current, Accept incoming and Mark resolved (`resolve` with `working`,
reporting `markers_left`). During rebase, cherry-pick, revert or bisect a banner names the operation and says to
finish or abort it in a terminal; the mutations Core refuses are disabled.

The composer's location line reads `[worktree icon] path  branch  ↓N ↑M` (the icon only in a linked worktree, and no branch on `main` or `master`) and
shows the session's own checkout and its counts, reading that checkout's status itself when Source Control shows
another one; pressing the branch, counts or Publish switches Source Control there first. Kernels, shells, browser tabs and subagents sit in the middle of the line as icon and number. The pane footer and that line both carry the branch and sync controls: the branch name (or short
sha when detached) opens the branch picker with Switch, Create branch…, Create from…, Checkout remote branch and the
worktrees; the sync button shows `↓N ↑M` and runs `sync`, or **Publish** for a single-remote push proposal. A spinner
shows while the action runs; a failure shows a short error and **Show output**. The Stash menu offers Stash, Stash
including untracked and the entries with Apply, Pop and Drop (Drop asks); `stale_stash` refreshes the list. The Git
output dialog lists Core's `/git/output` entries with command, exit code, duration, output and Copy. `git.changed`
refreshes without losing the draft, selection, scroll, open menu or picker; replies for a previous worktree are
dropped. Rune-only commands in the palette: `git.commit_amend`, `git.stage_all`, `git.unstage_all`, `git.sync`,
`git.stash`, `git.stash_untracked`, `git.output`, `git.checkout_remote`.
Single clicks on Files or
Git rows open an italic preview tab (replaced by the next single click in that group; pinned by editing, saving or a
double-click, never replacing a dirty tab). Tab right-click and the palette offer Close others and Close to the right
with one dirty-file confirmation listing the files; ⌘⇧T reopens closed tabs at their old position (20 deep); ⌃Tab /
⌃⇧Tab walk the focused group's MRU order; ⌥⌘S saves all dirty files. Settings › Editor › Auto-save offers off
(default), after delay (1 s after the last edit) and on focus change (tab, group or window blur); conflicts stop
auto-save for that file until resolved and pathless buffers are never saved. Preview is not persisted: a restart pins it.

Clicking a file in the Git pane opens its diff tab, including an untracked file's new-file diff from Core (empty against the
working file). Git diffs are full two-sided diffs (staged HEAD vs index, unstaged index vs working file) from
`GET /api/project/{id}/git/file`, with stored hunks as the fallback when a side is binary, large, renamed or
unavailable.

One diff component opens for Git changes, buffer diffs and tool edits. The header shows the path, `+N −M` and the
change position ("3 of 12") with previous/next buttons; **F7** / **⇧F7** step through changes. A toggle switches
between side-by-side and inline and is remembered on this client (`rune-diff-style.json`, or browser storage);
below 1100 px it shows inline and says why. Changed line pairs get word-level highlights (whitespace-aware, with a
similarity cut-off so unrelated lines are not confetti); the current change keeps its red/green lines and gets a
thin accent bar at the left edge. Full-text diffs use a bounded Myers diff with common prefix/suffix trimmed;
very different texts degrade to a stated region block (a Git diff falls back to its stored hunks, never a
whole-file replacement). They collapse unchanged regions with "Expand N lines", plus 20-line up/down
steps for larger regions; drawing stops at 2,000 visible rows after collapsing and says how many rows are hidden
(so all changes in a large file remain reachable through F7). Git diff loads drop stale replies and keep the
previous document while reloading; buffer diffs are cached when loaded or edited, not computed per frame.
A tool row for edit/write/patch has **Open diff** for that edit's stored hunks (the full file is never
shown as the old side, and hunks are not expanded); clicking the activity row's `+N −M` counts opens its
stacked, collapsible multi-file diff, with per-file `+N −M`, a total, and `Edit 1`, `Edit 2` in order when one
file was edited several times.

In a normal Source tab of a project or worktree file, the gutter marks the current buffer (unsaved edits included)
against `HEAD`: added lines in green, modified lines in amber, and a small red wedge between lines for a deleted
block. Untracked files, non-Git folders, local picker files and files whose `HEAD` text is still loading or
unavailable show no markers. Markers are cached per file on load, HEAD reply and edit (debounced for large files),
never computed while drawing, and stale `HEAD` replies are dropped. Clicking a marker opens an anchored panel at
that line (the toolkit's code editor cannot insert a block between rows) showing the change's old/new lines through
the shared diff renderer, `N of M`, previous/next change, Close (Esc), and **Revert this change**: it replaces only
that block with the `HEAD` lines as one undo step, preserves the buffer's line endings and final-newline state,
does not save, and refuses if the block no longer matches the current buffer. **F7** / **⇧F7** step between a
Source tab's changes too (`diff.next_change` / `diff.prev_change`; in diff tabs they behave as before).

When a diff's right side is the working copy (an unstaged Git change, an untracked file, a buffer diff, or the
right side of a compare), its change blocks are editable. Each change block has an **Edit** button (and
double-clicking a right-side changed row enters it too): the block's right cell becomes an inline `CodeEditor`
over just those buffer lines. Every keystroke is spliced into the same `FileBuf.edit` the file's editor tab uses,
so the dirty indicator, undo, ⌘S, the stale-save conflict, close guard and auto-save all apply; the diff recomputes
as you edit (debounced above 2,000 lines). Esc leaves the block. Staged diffs, tool-edit diffs, stored-hunk-only
diffs and the left side stay read-only; the diff header carries the shared buffer's modified/stale/saving status.

The Files file context menu and the palette (on the active file) offer **Compare with…**, **Compare with HEAD** and
**Compare with branch or commit…** (`diff.compare_with`, `diff.compare_head`, `diff.compare_ref`). **Compare with…**
searches workspace files through Core's files search and also accepts an absolute or `~` host path
(`/api/fs/stat` + `/api/fs/file`, with a short `local_only` reason when the client is not trusted); the ref picker
lists branches from the Git pane and accepts a typed commit or ref. A compare opens a diff tab whose title names
both sides (`a ↔ b`), left = the chosen file or ref and right = the clicked file's working copy (editable like
above), with clear notes for a file missing at that ref, binary, over 1 MiB, or an unknown ref.

## Notices

An identical notice (same level, session and normalized text) pushed while visible or within 10 s refreshes the
existing toast and history row and shows `×N`. Notices that carry an action or report a blocked state stay until
dismissed; informational toasts expire. The header badge (`● N`) counts unread drawer entries; **Mark all read**
marks them read and keeps the history. The Core update banner reads "Nexus Core update ready" with
the same body and **Restart Core** action as the TUI. On desktop native builds, if the running executable on disk
changes (modification time or size, confirmed on two `/api/info` poll ticks), a dismissible "New Rune build ready"
banner says this window is an older build and asks the user to quit and reopen Rune; it has no restart action and
reappears only after another change. Web, PWA, iOS and Android compile it out.

## Timeline navigation

The message rail at the timeline's right edge draws a centred column of evenly spaced dots just left of the scroll
bar gutter: one dot per user-side input (typed messages, steers, `via Manager` messages and delivered queued
messages), never grouped or numbered. The turn in view is the largest, full-contrast dot (white in dark themes,
near-black in light); neighbours are one step larger and the rest are small and muted. A long column compresses its
spacing, then windows around the current turn and fades the ends. Hovering a dot grows it with an eased 120 ms
transition and shows the message excerpt only; clicking a dot jumps straight to its turn. Jumping from the rail
leaves the live tail, **Jump to latest** resumes following. The scroll bar is a thin rounded line that appears only
while the pointer is over its gutter or while dragging, fading in and out over 150 ms. Dots are buttons in the
accessibility tree with their message excerpt; keyboard users can also reach an exact turn with **Go to turn**
(`turn.go_to`, `⌘G`), which leaves the live tail. Dot hover animation is skipped under reduced motion.

## Stopping manual compaction

A user-started `/compact` (`session.handoff`, reason `user`) shows **Stop** on its timeline entry while it writes
the summary. Pressing **Stop** or `Esc` in that session cancels it without interrupting a running turn or clearing
the draft; while cancellation is pending the entry reads **Stopping…** and the disabled button prevents repeat
requests (a second `Esc` does nothing). Once Core confirms, the entry stays in place reading **Compaction stopped**
with the same button now **Remove**, which dismisses only that entry (it survives reopening and reconnecting,
rebuilt from the session JSON). If completion wins the race, the normal completed state replaces it and the
original `/handoff` request's `409 handoff_stopped` is not an error toast. Each action carries the handoff id drawn
with the entry, so a stale action cannot affect another run or session. Automatic compaction and older Core
(only `handing_off`) keep the plain row with no controls or new `Esc` rule; the phone layout shows the running and
stopped rows without buttons.
