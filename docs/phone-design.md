# Phone design

The phone's own rules. What it shares with the desktop (principles, colours, corners, marks, wording) is in Nexus Prime's
[DESIGN.md](https://github.com/nottherealsanta/nexus/blob/main/DESIGN.md), approved 2027-01-02; this look replaces
"Ledger". Behaviour and scope are not part of this page. Numbers are logical px.

Code: `src/phone_style.rs` (edges, type, buttons), `src/phone_parts.rs` (shared parts), `src/phone_ui.rs` (screens),
`src/phone_board.rs` (Board), `src/phone_sheet.rs` (sheets). Colours: `[phone.dark]` in the interface's `theme.toml`.

## Rules

1. **The page is pure black in the dark theme.** Panels and sheets are one small step above it. The light theme is the
   desktop's.
2. **One text edge, x = 20**, and a right margin of 20. Lists have no column of icons; the mark is at the right.
3. **Lines and space, not boxes.** Only three things are filled: what needs you, sheets, and code.
4. **Touch targets are at least 44 × 44**, also where the visible mark is smaller.
5. **Icon buttons have no background** until pressing them would do something.
6. What a request wants to run is never cut off for the name of the place it runs in.

## Type (size/line, weight)

Root title 22/28 700 · Sheet title 19/25 700 · Heading 17/23 700 · Body 16/24 400 · Session title 16/22 · List 15/21 ·
Meta 14/19 · Group heads and a bar's second line 13/18 · Times and counts 13/19 mono · Code 14/21 mono · Smallest facts
12/16 mono · A tab's word 11/14. All but the tab's word scale with the system's text size; rows have minimum heights and
grow.

## Parts

- **Root bar**: the title is the project switcher on Sessions and Board (it opens a sheet); elsewhere the page's name.
- **Pushed bar**: 52 high. Back, a one-line title, a second line with the project and the state, actions.
- **Tab bar**: Sessions, Board, Manager, Settings, each an icon over its word. An amber diamond marks a tab where
  something waits, except the current one.
- **Group head**: small grey title at the left, count at the right.
- **Session row**: title, time and mark on the first line; the branch or worktree, and the subagents (`2/12`), on a second
  line only when there is something to say. One line is 44 high. Unread is bold with a blue dot.
- **Needs-you card**: the only card in a list. Diamond, title, waiting time, what it wants, the command, then **Deny** and
  **Allow once** at the same size. A question has one **Answer** button, which opens the session.
- **Approval in a conversation**: at the bottom, no scrim, cannot be dragged away. A long command scrolls in place.
- **User message**: a flat band across the screen with a 2 px rule at the left; its text starts on the text edge.
- **Tool calls**: finished ones are one sentence ("Read 2 files, ran 1 command"); the running one is its own line.
- **Message box**: text, then agent, model and effort, the microphone and a 44 px Send. Only the model's name gives way.
- **Sheets** (new session, new ticket, pickers, menus, projects): a handle, the scrim behind; drag down or tap above to
  close.
- **Manager**: the dot field is 72 × 18 in the title bar and moves only while it listens or speaks. Answers link to
  sessions and tickets. The call button is beside Send; the microphone button shows during a call, to mute.
- **Failure line**: above the message box or tab bar. It shows errors, warnings and any notice that is not plainly good
  news.

## Board

One scrolling list: Needs you, Working, To do, Done (the last day), and a closed "Archived" row that opens the older ones in place. Empty groups are left out. The
empty board is one sentence on what a ticket is for, and a New ticket button.

- **Rows** follow the session row. A to-do ticket has its id at the right, a done one its age. Only a ticket that needs
  you has a card, with its question.
- **New ticket** is a quiet button fixed above the tab bar.
- **Ticket page**: the id in the bar, the title in the body, then the question with its options, Now, Done when, Sessions,
  Goal and Log, separated by thin lines. Options are bordered rows with a radio mark, at least 44 high. Paths are text
  only.
- **Answer area**: fixed at the bottom and moved above the keyboard. A decision has a note and **Send answer**, disabled
  until an option or text is there; a review has **Send back** and **Accept** at the same size.
- **Ticket menu**: Move to To do, Move to Done, Delete… in a sheet. Delete asks first.
- Tapping a picture opens the phone's image viewer. Opening a session and pressing Back returns to the ticket.
- Only the rows near the screen are built, and returning to the tab keeps the scroll position.

## Sizes and motion

320 to 430 px wide: the edges stay and titles truncate or wrap. Page push and back, sheets, keyboard and reduced motion
are described in the README.

## Not verified

A real iPhone (insets, haptics, VoiceOver order, Dynamic Type) and the native iOS build.
