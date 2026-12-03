# Screen-reader script (FE-18)

Manual gate. axe, the keyboard scripts and the contrast check run in CI; this script does not, because
no CI runner drives VoiceOver or NVDA. It must be run and signed off on both before a release
(Phase 7 exit gate, FE-18 "Done when"). Record the result in the release checklist.

Setup

- macOS: Safari with VoiceOver (Cmd+F5). Windows: Firefox with NVDA (current release).
- `cartograph serve`, then open the app from `cartograph open` on the golden `northwind` workspace.
- Run every step once in Dark and once in Light. Run steps 1 to 4 again with More contrast and with
  Motion set to Reduce.
- A step passes only if the item is announced with a role, a name and a state, in a sensible order,
  and nothing is announced that the person didn't cause.

Checklist

1. Landmarks and skip link
   - [ ] The first Tab stop is "Skip to content" and it moves focus to the main region.
   - [ ] Landmarks list (VO rotor, NVDA D key) shows banner, navigation, main, complementary, and a
         content info or footer region once each, each with a name where there is more than one.
2. Header and navigation
   - [ ] Workspace switcher, view tabs, search, theme and settings are announced with a name and, for
         tabs, "selected".
   - [ ] The index chip reads its state ("Fresh", "Behind", "Not indexed"), not just an icon.
3. Map and its table twin
   - [ ] The canvas is skipped (hidden); the Table view is reachable and is the way to read the map.
   - [ ] In the table, row, column headers and cell values are announced; sort state is announced on
         the sorted column header.
   - [ ] Selecting a node announces it once ("Selected payments, service, 12 modules"), not on every
         camera frame.
   - [ ] Zoom and level buttons have names; focus order is filters, view tabs, map controls, table,
         sidebar, timeline.
4. Timeline
   - [ ] "Date" slider announces the commit date and message through its value text; Left/Right step
         one commit, Shift steps one bin, PageUp/PageDown step one month, Home/End go to the ends.
   - [ ] "Previous commit" and "Next commit" buttons do the same without dragging (single pointer).
   - [ ] Compare mode adds "Date B, to compare with"; leaving it returns to one slider.
5. Ask
   - [ ] Sending a question announces "Answering." once, then "Answer ready." once. The streaming
         text is not read token by token.
   - [ ] Citations are links or buttons with the file name; "Show on the map" is reachable.
   - [ ] The floating panel: the move handle and the resize handle announce their keys; arrows move
         and resize; Esc minimises and focus returns to the launcher.
6. Indexing and sync
   - [ ] The add-workspace flow announces each stage once ("Reading repositories", "Building graph")
         and "Index built." at the end; the percentage is available on the progress bar but is not
         read out repeatedly.
   - [ ] Errors are announced immediately (role alert) with what happened and what to try.
7. Settings
   - [ ] Each of the ten pages has one heading level 1 and its fields have labels; Saved is announced.
   - [ ] Switches, radios and selects announce their state. Rebinding a shortcut announces the result.
8. Views (Entrypoints, Contracts, Concepts, Coverage, Impact, Rules)
   - [ ] Tables and chips have names; status chips ("3 rules failing") are text, not colour only.
   - [ ] Failing and passing states are told apart without colour (icon or word).
9. Dialogs and menus
   - [ ] Search palette, shortcuts help, correction dialog and the index popover trap focus, name
         themselves, close on Esc and return focus to the control that opened them.
10. Motion and zoom
   - [ ] With Motion on Reduce (and with the OS setting on and Motion on Follow) the map camera jumps
         instead of flying, and nothing else moves.
   - [ ] At 200% browser zoom no control is cut off and the page scrolls only vertically.

Result log

| Date | Build | Reader and browser | Steps failed | Who |
| --- | --- | --- | --- | --- |
|  |  | VoiceOver, Safari |  |  |
|  |  | NVDA, Firefox |  |  |
