# Phone "Open page" — build spec for Rune (final)

Mockup: `shot.html?s=<screen>&t=dark|light[&w=320|430][&xl=1][&sy=<scroll>]`; CSS `app.css`, markup and dot code `app.js`.
Where this text and the mockup differ, this text wins. All numbers are logical px on 390 × 844.

## 0. Unchanged from today

Keep exactly as Rune has them: all behaviour, actions, wording and ordering; navigation (tabs, pushed pages,
page spring, back swipe); pickers' filtering and keys; composer editing, dictation, images, slash popup, send choice
card (`Queue` / `Interrupt and send` / `Cancel`); pending-input rules (held, `Send next`, edit, move, steer,
interrupt, remove); approval and question logic (including multi-select, pages, review); Markdown, code
highlighting, Mermaid and image rendering; notices and banner texts; Manager call states. Only layout and styling change.
Screens not mocked (pairing, file viewer, other settings pages, project menu, question multi/review) take the shared
components and keep their content.

## 1. Tokens (`interface/theme.toml`, same name in `[dark]` and `[light]`)

| Use | Token |
|---|---|
| Page ground, tab bar, wells inside a sheet or card | `surface.canvas` |
| Needs-you card, composer, approval/question sheet, code block, figure, fields, segmented track | `surface.panel` |
| Picker and menu sheets; selected segment in light | `surface.raised` |
| Primary / secondary / muted text | `text.primary`, `text.secondary`, `text.muted` |
| Unchecked radio ring, disabled menu row | `text.faint` |
| Hairlines, unlit dots | `border.default` |
| Ghost button outline, grabber, filter underline, table head rule | `border.strong` |
| Accent text and marks | `interactive.accent` |
| Selected picker row, `Allow for session`, disabled send circle | `interactive.row_selected` |
| Toggle off track | `interactive.scrollbar` |
| Needs you; failure; connected | `status.warning`; `status.error`; `status.success` |
| Running colour | `agent.*` of the session's agent; satellite `agent.teal` (child's agent colour) |
| Manager idle / listening / speaking / working | `manager.idle`, `manager.listening`, **`agent.violet`**, **`agent.green`** |

Primary button, send, toggle on, dark selected segment: fill `text.primary`, label `surface.canvas`
(measured in the mockup with `interactive.on_accent`; both pass). Light selected segment: `surface.raised` fill,
1 px `border.default`. Code syntax colours: Rune's existing highlighter.

Tokens still needed:

| Token | Value dark / light | Why |
|---|---|---|
| `surface.scrim` | black 50 % / black 32 % | theme has no scrim colour (TUI dims cells by blending) |
| `manager.speaking` = `agent.violet` (change) | | theme says `interactive.accent`; the app and the user's choice are violet |
| `manager.working` = `agent.green` (new) | | the working wave has no token |

No warm ground: light uses the theme's `#FCFCFC` / `#efefef` / `#ffffff` as they are.

## 2. Type, grid, rhythm

Allo 400/500/700; OpenMono 400/500. Size/line: Display 34/40 700 (−0.9) · ConvTitle 28/34 700 (−0.6) ·
Heading 24/30 700 (−0.45) · Body 17/26 (prose 17/27; list rows 17/23) · Meta 15/20 · Mono 16/24 ·
Small 13/17 (bar sub, code language, table head, Q/S) · Tab 12/15.

- **One text edge: x = 48.** Right text edge: x = W − 20. Every title, paragraph, label, and full-width control starts
  at 48; full-width controls end at W − 20.
- **Leading column** 0–48, centre x = 24; nothing in it comes closer than 12 px to the screen edge.
- **Wells** (command, code, model field) extend 12 px left of the edge (x = 36) with 12 px inner padding, so their
  text is on 48; right side ends at W − 20 (inner 12).
- Spacing in multiples of 4. Hairline = 1 px `border.default`, from 48 to W − 20.
- Hit area ≥ 44 × 44 for every control, also where the visible mark is smaller.

## 3. Shared components (build first)

1. **Large title**: top inset + 4; row 64 high; Display at 48; trailing icons 22 (plus 28) in 44 targets, right edge W − 4.
2. **Compact bar**: 52 high under the inset. Back chevron 26 in 44 target at x 2; title 17/22 700 at 48, one line,
   ellipsis; sub 13/17 `text.muted`, one line; trailing `files`, `more` 22 in 44. Bottom hairline only when content
   scrolls under it. Running: sub = mini matrix 14 × 14 + `Working` (agent colour, 500) + `·` + elapsed (tabular).
   Waiting: `Waiting on you` in `status.warning`.
3. **Section head**: pad-top 20, at 48: 15/20 700 `text.secondary`; count 400 `text.muted`, 6 after.
4. **Row** (sessions): min 64, pad 8 top/bottom; title 17/23 (500 running, 400 idle; clamp 2); meta 15/20
   `text.muted`, 2 below; time 15/20 tabular muted, right, top-aligned, 12 from title; hairline bottom; pressed
   `interactive.hover`. **A fact appears once**: running meta is `project · N agent` — no time in meta.
   Marks: none when idle; unread 8 px dot `agent.blue`; failed warning icon 18 `status.error` + word `Failed`;
   needs you diamond 11 × 11 radius 2 rotated 45°. The diamond is used for "needs you" and nothing else.
5. **Simple row** (settings, files, menus): min 56, label 17 at 48, value 15 `text.muted` + chevron 18 ending at W − 20,
   optional icon 20 centred at 24; hairlines between.
6. **Voice rule** (user messages): text 17/26 **500** `text.primary` at 48; rule 2 wide at x 23–25, radius 1,
   `text.primary`, from 2 px below block top to 2 px above bottom, any length. Agent prose: 400, no mark.
7. **Tool row**: 44 min; icon 18 `text.muted` centred at 24; label 15/20 `text.secondary` at 48; `✓` muted or
   `✕ n failed` `status.error` 500 ending at W − 20.
8. **Sub-agent card**: no box. Satellite mark at 24; line 1 `Scout` 17/23 700 agent colour + task 500; line 2
   15/20 muted `model/effort · time` or `· done · 4 reads, 1 edit`; chevron 18 at right; min 56.
9. **Buttons**: 48 min, radius 12, 17/22 700, flex equally, gap 8. Filled, Ghost (1.5 inset `border.strong`),
   Key (`interactive.row_selected`, weight 500).
10. **Composer**: `surface.panel`, top radius 24, pad-top 8, pad-bottom 8 + home inset; light adds a 1 px top hairline.
    Text line: min 44, 17/24, placeholder `text.muted`, at 48. Controls 48 high: pills 44 high, 15/20 500
    `text.secondary`, first pill starts so that its 9 px agent dot is at x 48; model pill shrinks with ellipsis
    (others never); `Choose model` accent. Send 44 circle: filled, disabled `interactive.row_selected` + muted, stop =
    filled with 13 px square radius 3. **After an interrupted turn** `Continue` (15 700 `text.primary`, 44) sits
    directly left of Send; pill padding drops to 6 and the model name truncates.
11. **Needs-you strip** (above composer): 48 high on the composer surface; diamond at 24; `Needs you` 15 700 warning at
    48; title 15 secondary 6 after, ellipsis; chevron 18 ending at W − 20.
12. **Bottom sheet**: top radius 24; grabber 36 × 5 radius 3 `border.strong`, 4 above / 6 below (modal sheets only).
13. **Dot matrix** — below.

### 3.1 Dot matrix and wave

All dots are circles. `t` = seconds; `φ` = fixed per-session phase (hash of the id mapped to 0…2π).
`v = (sin(0.72·i + 0.48·j − 3.1·(t+φ) + 1.5·hash(i,j)) + 1) / 2`; `hash = frac(sin(127.1·i + 311.7·j)·43758.5453)`.
Alpha = `0.26 + 0.74·v^1.7`; light theme floor 0.45: `max(0.45, alpha)`.

| Size | Grid | Pitch | Radius | Box | Use |
|---|---|---|---|---|---|
| Row | 5 × 5 | 5 | 1.6 (gap 1.8) | 32 × 32, lit span 23 | running row, conversation title |
| With sub agent | + 2 × 2 below | 5 | 1.5 | 32 × 44; satellite centre y 36.5 | running row with children |
| Mini | 3 × 3 | 4.5 | 1.5 | 14 × 14 | bar sub line |
| Satellite | 3 × 3 | 3.4 | 1.3 | 18 × 18 | sub-agent card |

Placement: centred at x = 24; **first dot row's top = cap top of the title's first line** (row list: box top = row
top + 9; ConvTitle: box top = title top + 0). Measure from font metrics, so it holds at larger text.

| State | Matrix |
|---|---|
| Working | animates at 125 ms steps (the shared clock) or per frame |
| Needs you | replaced by the amber diamond |
| Finished | settles (§6) into the idle row's mark: nothing, or unread dot |
| Failed | settles, then warning icon |
| Reduced motion / off-screen / backgrounded | one still frame (t = 0), no timer |

**Manager wave**: pitch 10, dot r 3.3; alpha `edge·(1 − 0.55·d/(amp+0.8))`, `edge = min(1, min(u,1−u)·7 + 0.22)`,
`u` = column fraction, `d` = row distance from middle, `mid` = half the rows. Unlit: every other row and column,
r 2.4, `border.default` × edge.
- idle (still): `text.muted`; `amp = 0.2 + Σ a·exp(−(u−m)²/2s²)·min(3.8, 0.3·rows)` for (m,s,a) = (.24,.05,.5),
  (.37,.04,.75), (.62,.04,.45), (.75,.05,.85), (.86,.035,.4).
- listening: `amp = sin(πu)^.55 · mid·.72 · (.58+.42 sin(5.2u−3t+.4)) · (.62+.38|sin(13u+2.1t)|)`
- speaking: `amp = sin(πu)^.75 · mid · (.3+.7|.62 sin(8.5u−4.2t) + .38 sin(19u+2.6t)|)`
- working: `amp = sin(πu)^.6 · mid · (.34+.46(.5+.5 sin(15u−5t)))`
- transcript strip (still): `amp = sin(πu)^.6 · mid·.42 · (.55+.45 sin(6.5u+.4))`, listening colour.
Where live audio levels drive today's wave, keep them: they scale `amp`.

## 4. Screens

Insets in the mockup: status 47, home 34, tab bar 83 (52 + inset).

**Sessions** — Large title `Sessions` (search, plus) · project filter line 40 high (`All projects ⌄` 15 secondary at 48,
44 target; search opens as today into the same slot) · Needs-you card: `surface.panel`, margin 8 left/right, radius 20,
pad 12 top / 16 bottom / 12 right, text at 48; diamond at 24; `Needs you` 15 700 warning + time right; title Heading;
4 below `Wants to run bash` warning 500 `· nexus` secondary; command well `surface.canvas` radius 10, pad 8 12, mono,
8 above 12 below; `Open` Filled + `Allow once` Ghost · section `Running n` rows with matrix · section `Recent n`.
Compact bar replaces the large title over 40 px of scroll (title at 48, plus right).
Empty: icon 30 `text.muted` centred at 24, on the heading's line, `No sessions yet` Heading at 48, hint 15 muted 4
below; block starts at y ≈ 247. Five running: same rows, distinct φ.

**Conversation, short and running** — bar without title (back, files, more). Content anchored 20 above the needs strip:
matrix + title (ConvTitle, clamp 2), 8 below `rune · Working · 1m 18s` (15), 24 below user message, 12 below tool row,
sub-agent card. Composer (+ strip). Once the content is taller than the viewport it scrolls normally from the top, the
title scrolls away and the bar shows title + running sub line.

**Conversation, long** — compact bar; content pad-top 12, bottom = composer height + 16. User message · tool row
(8 above) · prose 17/27, 14 between paragraphs; list bullet 5 px dot at x 50, text at 68 · inline code mono 16 on
`surface.panel` radius 5, pad 1 5 · code block: well radius 14 (x 36 → W − 20), header 44 (language mono 13 muted,
`Copy` 15 + icon 16) + hairline, body pad 8 12 12 · table: head 13 700 uppercase muted over 1.5 `border.strong`,
cells 15/20 pad 9 0, numbers right tabular, hairline per row · image: radius 14, caption 15 muted 8 below · diagram:
Rune's renderer, width 48 → W − 20, caption 15 muted.

**Pending inputs** — anchored above the composer. Optional `Send next` line (15 700 accent, 44, ending W − 20).
Each item: hairline, pad-top 8; `Q`/`S` box 18 wide, mono 13 muted, 1 px `border.strong`, radius 4, centred at 24;
message 17/24 500 on its own line (` held` 400 muted); actions line below, 44 high, 15 500 secondary, padding 12,
gap 4, first label on x 48: queued `Edit ↑ ↓ Steer ×`, steer `Edit Interrupt ×`; arrows and × are 20 px icons in
44 × 44. Wrap if narrow.

**Approval** — conversation above, no scrim; bar `Waiting on you`. Sheet (`surface.panel`) ends 96 above the bottom
(quiet composer). Pad 16 top, 16 bottom, 48 left, 20 right. Diamond at 24 + `Allow {tool}?` Heading; 8 below subject
15 secondary; command well `surface.canvas` radius 12 pad 8 12, mono, wraps, 12 above/below; row `Deny` Ghost |
`Allow once` Filled; 8 below `Allow for session` Key; 8 below note 15 muted. Quiet composer on canvas: placeholder
`Or tell it what to do instead…` at 48 (may wrap), stop 44 ending W − 20. Height 311 (37 %), XL 347 (41 %); taller
commands scroll inside the well, max sheet 70 %.

**Question** — same sheet. Question Heading (wraps), options min 56: radio 22 centred at 24 (ring 1.5 `text.faint`;
selected 2 accent + 10 dot), label 17 at 48 (selected 500), hairlines from 48; 16 below `Answer` Filled 48 → W − 20.
Height 276, XL 294. Quiet composer `Add more details here` + send.

**Manager** (tab) — Display `Manager` at 48; status line 2 below: 8 px dot at 24 in state colour, word 15 secondary
at 48; `End` (44 high, radius 22, ghost, 15 700) right in a call. Wave full width, y: idle 300–500, listening 150–590,
speaking 110–630, working 170–590, transcript strip 128–220. Idle text anchored 24 above composer: `Talk to the
Manager` Heading, hint 17 muted. No mark beside it. Composer above the tab bar: placeholder, mic, wave/×, send.
Transcript starts at y 232: voice rule message, 20 below answer.

**New session** — bar `New session`. At y 112: `New session in` 15 muted · `nexus ⌄` Display (opens today's project
picker) · `Type a message to start.` 15. Bottom, above composer: hairline, simple rows `Agent` (agent dot at 24),
`Model` (`Choose model` accent), `Effort`, value 17 500 + chevron right; hairline. Composer with strip, text line and
send only (the three pills are these rows).

**Model picker** — scrim; sheet `surface.raised`: `Change model` Heading + `n matches` 15 muted right; filter line 52
(icon 20 at 24, `Filter…` muted at 48, 1.5 `border.strong` under); option rows 56: `✓` accent at 24, name mono 16
500, provider icon 16 + name 15 muted right (secondary on the selected row); selected fill `interactive.row_selected`
full width, no hairline next to it. **Session menu**: caption 15 muted; rows with 20 px icon: `Rename session`,
`Archive session`, `Unarchive session` (faint, disabled), hairline + 8, `Delete session` `status.error`.

**Files** — bar `Files` + `Changed files are marked with a dot`; find line 52; simple rows with folder/file icon;
changed = 6 px accent dot 7 after the name.

**Settings** — Large title; core block: address 17 500, `● Connected · This device` (dot at 24) and `Change` accent
right; groups of simple rows separated by hairline + 12. **Settings page** (Manager): bar; intro 15/22 secondary;
blocks pad 12 top 14 bottom, hairline between: title 17 500, description 15/22 secondary, then toggle 51 × 31 (row is
the target) / mono field 48 / segmented (track radius 12, pad 2, options ≥ 44).

**Usage** (read-only, `src/phone_usage.rs`) — Settings row `Usage`, first after the core block, muted value the
lowest remaining limit (`Claude 38% left`, nothing while unknown). Pushed page: snapshot age + ghost `Refresh`
(`Refreshing…`; a failure under it keeps the numbers), then per account: provider mark at 24, name 17 700, plan 15
muted, dashboard link; each window: name, `NN% left`, 4 px bar in the desktop's tones, muted `Expires · Reserve ·
Runs out`. Resets, notes and errors are plain lines. Opening refreshes a snapshot older than 5 minutes.

**Connection lost** — the current banner text in place (`Nexus Core is not reachable` / `{reason}. Still retrying; the
view is read-only.`, or the reconnecting text): warning icon 24 at 24, Heading, 15 secondary, one Filled button
`Retry now` 48 → W − 20 (`Start Core` first, filled, and `Retry now` ghost when no daemon, as today). Cached list
below with titles in `text.secondary`; actions that send are disabled. No opacity dimming.

**Needs you beyond waiting** — waiting sessions are the `Needs you` cards; unseen failed and finished ones are plain
rows under a `New results` head (always this name, also when nothing waits), failed first and then finished, each
newest first (failed mark and word; unread dot). The Sessions tab badge counts all of them.

**Disk and update lines** — the send-failure line's style. Disk: level mark at 24, Core's text in the level colour, a
44 `×` to hide a warning; above the tab bar on Sessions and above the composer in a conversation. Update: refresh mark,
`Update ready` in `text.primary`, accent `Reload` (44); above the tab bar, or in a conversation under the composer with
the home inset below it.

**Send failure** — line above the strip: `×` 18 `status.error` at 24, `Not sent: …` 15 500 error at 48 (wraps).
The draft is back in the composer, so the one next action is the filled Send.

## 5. Sizes and text size

320–430: edge 48 and right margin 20 stay; titles wrap, buttons share width, pills truncate the model only.
Text scales with the system size (XL = 1.3): font and line height scale, rows use min-heights, sheets and composer
grow upward, bar title and sub stay one line. Icons, columns and insets do not scale; the matrix stays the same size
and keeps cap-top alignment.

## 6. Motion (reduced-motion form in brackets)

Built on Rune's navigation; do not add a second page transition.

| Motion | Duration, curve | Reduced motion |
|---|---|---|
| Push / pop page | existing critically damped spring ≈ 300 ms; page from x = W; page below shifts −30 % W and dims; back swipe 1:1 with spring release | cross-fade 160 ms linear; swipe still tracks, release cross-fades |
| Titles across push and on scroll | cross-fade driven by the same progress / scroll offset (large title → bar over 40 px of scroll). No travelling-title morph | same fade (threshold switch for scroll) |
| Conversation title leaving on scroll | scrolls with content; bar title + sub fade in 160 ms once it is under the bar; matrix there is the 14 px mini | switch |
| Needs-you strip, pending rows appear/leave | height + opacity 200 ms ease-out | 160 ms fade, no height animation |
| Sheet in / out | rise from below, spring ≈ 300 ms; scrim fades with it | fade 160 ms |
| Sheet drag | follows finger downward; dismiss if > 100 px or > 0.5 px/ms, else spring back; scrim α = 1 − y/360 | tracks finger; fade on release |
| Approval / question sheet arrives | rise 300 ms spring, no scrim | fade 160 ms |
| Keyboard | composer and anchored content follow the system keyboard curve (≈ 300 ms) | follow the system |
| Running matrix | §3.1, 125 ms clock | still frame |
| Matrix finishes | 420 ms, `k²(3−2k)`: dots move to centre, radius × (1 − .6k), alpha × (1 − k); row weight 500 → 400 | 160 ms fade |
| Manager wave | per frame while in state; state change cross-fades 160 ms | still frame per state; instant colour |
| Row / button press | fill, immediate; release 120 ms | same |

## 7. Measured results (script `audit.js`, 66 renders: 23 screens + scrolled long views, both themes, 320/430/XL)

- **Text 4.5:1**: all text passes. One script hit, the picker's `✓` on the light selected row at 4.13:1: it is a
  mark (3:1). `Unarchive session` (disabled) is exempt.
- **Marks 3:1**: every mark colour passes on canvas, panel and raised in both themes (dark minimum `text.faint` 3.33,
  light `text.faint` 3.21 on panel). On `interactive.row_selected` `text.faint` fails (2.6 / 2.7): never put a
  faint mark on a selected row. The matrix's dim dots are below 3:1 by design; its brightest dots carry the state,
  and the section head / `Working` word says it too.
- **Touch targets 44 px**: every control box measured passes. The script's remaining entries are icons and marks
  inside a passing row. Inline Markdown links are not controls of this design and were not measured.
- Not measured: a real device, real Dynamic Type, Markdown and Mermaid renderers (mocked), VoiceOver order.
