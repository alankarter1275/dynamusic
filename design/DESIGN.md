# Sway island: design spec

A single "dynamic island" shell for Sway, built with GTK4 and Rust (gtk4-layer-shell). It replaces Waybar and mako.

**How to use this pack:** the PNGs in `screens/` are the target look. This file gives the numbers and rules. `mockup.html` holds exact values, but it is a visual reference only. GTK4 CSS has no flexbox, grid, gap or max-width, so do not copy its layout CSS. Build layout with GTK widgets and use CSS for appearance.

If this file and a PNG disagree, follow this file and point out the conflict.

## Rules
- One integrated pill. Never split it into several pills.
- The pill and its panels are the same surface: the island grows into a card and shrinks back.
- Dark surface, one accent colour, large rounded shapes.
- Idle pill holds only workspaces, clock, battery and Wi-Fi (only when connected).
- Music appears in the idle pill only while playing, in the middle. Workspaces and clock sit left of it, Wi-Fi and battery right.
- Text and image clipboards are separate menus.
- Text and names in the PNGs are sample data.

## Colour tokens (default teal theme)
| Token | Hex | Use |
|---|---|---|
| island | #0B100E | pill and card background |
| surface | #1A211E | rows, boxes, fields, tiles |
| surface-high | #252B29 | row inside a box |
| control | #303634 | round buttons, chips, slider track |
| accent | #5EDBB8 | active state, slider fill, focus |
| on-accent | #00382B | text and icons on accent |
| accent-text | #A0F2DA | chip labels, highlighted text |
| selected | #1F3A33 | selected list row |
| text | #DDE4E0 | main text |
| text-dim | #BEC9C4 | secondary text |
| text-faint | #6F7975 | inactive dots, out-of-month days |
| warm | #F2B8A0 | music in the pill |
| pin | #FFD59A | pinned items, sun |
| danger | #FFB4AB | delete, recording dot |
| danger-bg | #93000A | destructive button (text #FFDAD6) |

Define these once with `@define-color` so the theme picker can swap them.

## Type
Roboto Flex. Body 14px, secondary 12px, meta 11px, row titles bold, card titles 18px bold, track title 19px bold. Weights 400, 500, 700. Commands, code, colour values and key hints use a monospace font.

## Shapes and sizes
| Element | Size | Radius |
|---|---|---|
| Idle pill | height 44, side padding 18, item spacing 14 | 22 |
| Card | padding 18, spacing 12, shadow 0 14px 34px rgba(0,0,0,.4) | 36 |
| Row or box | padding 10 x 12 | 20 |
| Round button | 40 x 40 | 20 |
| Chip | height 36, side padding 14 | 18 |
| Search field | height 52 | 26 |
| Toggle | 48 x 28, knob 20 | 14 |

Card widths in the mockup: about 430 for most cards, 460 for the music queue card, 660 for clipboards, full width for the theme picker.

## Sliders
- **Cards (control centre, sound, display):** height 44. Filled part 34 high (radius 12 left, 4 right) with the icon inside, then a 5 x 44 accent handle, then the empty track 34 high (radius 4 left, 12 right). Gaps of 5.
- **Brightness and volume OSD in the pill:** a plain thin bar, 150 x 8, radius 4, with icon and percentage. No handle.

## Components
**Workspaces:** 8px dots; the focused one is an 18px accent bar.

**Music player card** (`02-media.png`): cover on the left (136 wide, full height, radius 18). Right side: title, artist, album and source; one "queue and search" round button at the **top right**; wavy progress line in accent with flat remainder; elapsed and total time; then shuffle, previous, pause (56 wide, accent, radius 16), next, repeat. Shuffle and repeat turn accent when on.

**Queue and search card** (`13`, `14`): one card. Top row is a back button and a search field. With an empty field it shows Now playing and Up next (drag to reorder, Clear). While typing, the same card shows filters (Songs, Albums, Artists, Playlists) and results. Enter plays, + adds to queue, Esc clears.

**Control centre** (`03`): four tiles only (Wi-Fi, Bluetooth, Coffee mode, Do not disturb), Sound and Display sliders that open their panels, tray row, notifications.

**Panels** (sound, Wi-Fi, Bluetooth, display): back button, title, optional toggle, then rows. The active row has an accent icon circle.

**Clipboard** (`22` to `27`): History and Pinned tabs, search, three columns of cards, and a floating action bar at the bottom. Text cards look different by type: command, plain text, link, file, colour swatch. Selection is an accent border; multi-select adds numbered badges. Clips have no timestamps.

**Launcher and command mode** (`12`, `18` to `21`): typing `>` switches to commands (calculator, convert, theme, power, battery). Results are large accent text; Enter copies.

**Other states:** see the PNG with the matching name.

## States (don't skip these)
Each has a PNG in `screens/`; the pill ones are in `00-pill-states-more.png`.

- **Pill:** charging (bolt), battery low (danger colour), volume muted, mic muted, recording with Stop on hover, timer finished, device connected, copy confirmation.
- **Notifications:** with actions, critical (danger border), several (count chip).
- **Prompts:** Wi-Fi password, Bluetooth pairing code, polkit wrong password, power-off confirm, timer setup.
- **Off, empty and error:** Wi-Fi off, no notifications, empty queue, no search results, empty clipboard, weather unavailable. Never show a blank card.
- **Media:** paused.

## Interaction states (every button, chip, row and tile)
| State | Look |
|---|---|
| Hover | background one step lighter (control #303634 to #3B4441) |
| Pressed | #454F4B, radius tightens to 10 |
| Keyboard focus | 2px accent outline, offset 2 |
| Disabled | 38% opacity |

## GTK4 notes
- Layout: `gtk::Box` (spacing), `gtk::Grid`, `gtk::Stack` for switching states.
- CSS handles colours, radius, padding, gradients and shadows.
- The wavy progress line and the split slider need custom drawing (`gtk::DrawingArea` or a custom widget).
- Use a transparent layer-shell surface and set its input region to the visible island.

## Suggested build order
1. Colour tokens and the idle pill.
2. Expand and collapse animation with one card.
3. Shared widgets: round button, row, chip, toggle, slider.
4. One panel at a time.

## Not decided yet
- Animation timing.
- Music source (this decides how queue and search work).
