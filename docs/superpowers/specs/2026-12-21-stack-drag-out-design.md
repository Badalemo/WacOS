# Dock stacks: drag files out (design)

## Intent
Drag a file from a Dock stack (Downloads fan or grid, Leopard Applications grid) and drop it on the
Desktop, a Finder window, an app or the Trash, as on macOS.

## Goals
- Press and drag on a stack item picks it up with its icon under the cursor.
- A press without a drag still opens the item on release (unchanged).
- The stack closes when the drag starts so it does not cover drop targets.
- Standard Windows drop effects: move on the same drive, copy across drives, Ctrl copies, Alt links.

## Non-goals
- Dragging several items at once, reordering inside the stack, dropping into the stack.

## Constraints
- Opt-in, off by default (workspace rule): setting `pilhas_arrastar`, toggle in Settings > Dock.
- Tell the shell watchdog a drag is running (`mesa::arrastando`), or a long drag looks like a hang.

## Approaches
1. Press, capture, move past the system drag threshold, then `SHDoDragDrop` (Spotlight's pattern). Chosen:
   keeps the existing release-to-open path intact.
2. `DragDetect` on button down (Island shelf pattern). Rejected: it eats the button-up, so the click-to-open
   path would have to be rebuilt inside the button-down handler.
3. Keep the stack open until drop. Rejected by the user in favour of closing on drag start.

## Design
`pilhas.rs`: `WM_LBUTTONDOWN` on an item (setting on) records the item and point and captures the mouse.
`WM_MOUSEMOVE` past `SM_CXDRAG`/`SM_CYDRAG` starts `drag_out`: shell data object for the path
(`BHID_DataObject`), drag image from the item's loaded icon via `IDragSourceHelper`, close the stack,
`SHDoDragDrop` with copy, move and link allowed. `WM_LBUTTONUP` releases capture and keeps today's behaviour.
The stack re-reads the folder on next open, so a moved file disappears from it.
