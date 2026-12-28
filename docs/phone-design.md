# Phone "Ledger"

The phone client's look (user's choice, 2026-12-27, from three directions; it replaces "Open page"). Precise and dense,
close to the desktop: small type, times in a column, thin lines, no cards. Behaviour, wording and scope are not part of
this; only layout and styling. Mockup: `reports/phone-directions/index.html` (local, `?d=led`). Where it and this text
differ, this text wins. Numbers are logical px.

Code: `src/phone_style.rs` (tokens, type, buttons), `src/phone_parts.rs` (shared parts), `src/phone_ui.rs` (screens).

## Rules

1. **One text edge, x = 20**, and a right margin of 20. Text uses the whole width; there is no empty column.
2. **Lines, not boxes.** Sections are separated by space or a 1 px `border.default` line. The only filled areas are code
   blocks (`surface.panel`), selected rows, primary buttons, sheets (`surface.raised`) and message bands (the user's
   and the pending one, under the conversation and the Manager transcript).
3. **Two typefaces with two jobs.** Allo for what people wrote and for controls; OpenMono for facts: times, counts,
   section heads, tool lines, states, commands.
4. **Colour means something.** Amber: needs you. The agent's colour: that agent, or work running. Accent: a link-like
   action or the current tab. Blue dot: unread. Red: failed.
5. **A state is never only a colour.** It also has a word, a weight or a mark, and an accessibility label.
6. **Touch targets are at least 44 × 44**, also where the visible mark is smaller.
7. What a request wants to run is never cut off for the name of the place it runs in.

## Type (size/line, weight)

Root title 20/26 700 · Heading 17/23 700 · Body 16/24 400 · List and buttons 15/21 · Meta 14/19 ·
Time 13/19 mono · Command and code 14/21 mono · Small 12/16 mono (heads, states). All scale with the system's
text size; rows have minimum heights and grow.

## Grid

`EDGE` 20 · `RIGHT` 20 · `TEXT` 52: text of a row that has a leading mark, the mark centred at `LEAD` 30 · `TIMES` 44: the
column of times in Sessions · radius 6 for buttons and code, 10 for the top of a sheet · request rule 3 (`status.warning`).

## Parts

- **Root bar**: 52 high under the inset, fixed, line below. Sessions' title is the project switcher (it opens a sheet);
  the others are the page's name. Nothing in it depends on the scroll, so scrolling rebuilds nothing.
- **Pushed bar**: 52 high. Back, one-line title, a small mono line (`project State time`), actions.
- **Tab bar**: words only; the current one has a 2 px accent line on the bar's edge; a diamond beside a word: waiting.
- **Section head**: small mono title at the left, count at the right.
- **Session row**: time · title · project, one line, 44 high. Running, waiting, failed, branched and sub-agent sessions
  put the title on up to two lines and their facts under it, with a mark at the right (running dots, amber diamond).
  Unread is bold with a blue dot.
- **Request in the list**: amber rule at the left; `Needs you`, title, what it wants, the command, `Open` and `Allow once`.
- **Request in a conversation**: amber line on top, no scrim, cannot be dragged away. `Deny`, `For session`, `Allow once`
  side by side with the scope of the middle one under them. A long command scrolls in place.
- **Message band**: the user's message is a full-bleed band like the desktop's, filled `sidebar.mix(panel, 0.5)` with a
  2 px `secondary` bar at the screen's left; its text starts on the x = 20 edge with a 20 right margin and 10 padding
  above and below, weight 400. The pending message has the same shape in `band` with a 2 px `border` bar, muted text,
  and its note on its own line under the message. Images and pastes stay inside. The agent's reply is plain text with
  nothing above it. In the Manager transcript the user's lines share one band; the Manager's are plain text.
- **Tool line and sub agent**: ruled lines; neighbours share the rule between them.
- **Composer**: line on top, text, then agent, model, effort and context, and a 44 px square button. An edit of a waiting
  message says so above the text, with **Cancel**.
- **Sheets** (pickers, session menu, projects): 48 px rows, handle, drag to close.
- **Running dots**: 3 × 3 in 14 × 14, 125 ms steps, drawn by the renderer; still under reduced motion.
- **Manager's dots**: a band under the bar, pitch 8, lit inside the state's envelope and scaled by live audio levels.
  Grey idle, blue listening, violet speaking, green working. With a transcript it shows only while a call is on.
- **Failure line**: above the composer or tab bar. It shows errors, warnings and any notice that is not plainly good news.

## Sizes and motion

320 to 430 px wide: the edges stay, titles truncate or wrap, the model name gives way before the agent and effort.
Page push and back, sheets, keyboard and reduced motion are described in the README and did not change.

## Not verified

A real iPhone (insets, haptics, VoiceOver order, Dynamic Type) and the native iOS build.
