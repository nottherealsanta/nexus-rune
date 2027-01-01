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

- **Root bar**: 52 high under the inset, fixed, line below. Sessions' and Board's title is the project switcher (it
  opens a sheet); the others are the page's name. Board also has `+` for New ticket. Nothing in it depends on the
  scroll, so scrolling rebuilds nothing.
- **Pushed bar**: 52 high. Back, one-line title, a small mono line (`project State time`), actions.
- **Tab bar**: four tabs: Sessions, Board, Manager, Settings; the current one has a 2 px accent line on the bar's
  edge; a diamond beside a word: waiting (Board's amber diamond counts tickets that need the user). The words shrink
  slightly on a narrow screen with larger text rather than wrap or clip.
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

## Board

The Board tab lists tickets as one scrolling page, not columns. The empty board is one sentence on what a ticket is
for and a New ticket button.

- **Sections**: Needs you, Working, To do, Done (latest five, then `Show all`). Each section head has its count; an
  empty section is left out.
- **Ticket row**: title on up to two lines, then small mono facts `id · project · done/total done` (the project only
  under All projects) and `Running` while the session is busy. A needs-you row has the amber request rule, the kind
  in words (Decision, Review, Blocked, In session), the question on up to three lines and the waited time at the
  right; 8 px below it separates its rule from the next row. Other rows are at least 44 high with the Sessions list's
  11 px above and below, so neighbours never run together.
- **Ticket page**: pushed bar (back, the ticket id as its title, `project · state` underneath, menu), then the body's
  full title once (no id line under it, just Running when the session is busy). After it the desktop panel's content
  in ruled sections in the same order: question with its pictures and options, Now, Done when, Goal, Decisions, Log
  with the comment box, Sessions, Workspace, More. Paths in Workspace are text only. Options sit in the question's
  section under the pictures, all in full as full-width rows at least 44 high, with `Recommended` where it applies.
- **Answer area**: fixed at the bottom above the safe area (and moved above the keyboard like the composer): a line
  on top, then the controls for the ticket's state; for a decision or blocked ticket it holds only the note box and
  the `Send answer` button, disabled until an option or text is there. When an option is chosen, a small mono line
  above the note says which (`Option 2`). Other states show Send back with Accept, Start, Continue or Open session.
  Errors and the changed notice show on the phone failure line above it.
- **Ticket menu**: Move to To do, Move to Done, Delete… in a sheet from the bar's `…`. Delete asks first.
- **Viewer and session**: tapping a picture opens the phone image viewer; Open session opens the conversation and
  Back returns to the ticket.
- **New ticket sheet**: Title, What should be done?, Project (a chooser sheet), Work in a new worktree, Create and
  Create and start.
- **Rows and scroll**: the list builds only the rows in view (virtual rows with overscan, at most 12 mounted), so two
  hundred tickets scroll; returning to the tab keeps the scroll position.

## Sizes and motion

320 to 430 px wide: the edges stay, titles truncate or wrap, the model name gives way before the agent and effort.
Page push and back, sheets, keyboard and reduced motion are described in the README and did not change.

## Not verified

A real iPhone (insets, haptics, VoiceOver order, Dynamic Type) and the native iOS build.
