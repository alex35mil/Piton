---
paths:
    - "apps/**"
---

# Apps UI: Piton's components only

Every screen, control, and surface the apps draw is built from Piton's own components and theme
(`apps/packages/PitonUI/Sources/Components/`, the theme's tokens), never assembled from SwiftUI's default chrome.

- **Look at what you change.** Draw it with `mise run apps:render <screen>` (without a screen, it lists them) before and
  after, light and dark, at each width it has, and read the PNGs; for focus, keys, clicks, and menus, do them with `--do`.
  A new screen, or a state none has, is a new entry in PitonScreens' `Screens/`, in the same change. What only iOS shows (touch, the on-screen keyboard, text
  selection) is looked at in a Simulator (`open_ios_app`, `docs/development.md`).
- **Use the components.** Buttons are `PitonButton` styles (`.bare` for a symbol its place sizes, `prompt:` in a prompt
  box's row; a missing look is a new case there, colored in `ButtonColors`, never `.buttonStyle(.plain)` with a look of
  its own: plain is for a row, a card, or another component that is clickable), fields `PitonTextField`/`PitonSearchField`, lists
  `PitonRow`, menus `PitonMenuList` (a right-click's on the Mac through `pitonContextMenu`), folds `PitonDisclosure`,
  tooltips `pitonTooltip`, selects (dropdowns) `PitonSelect`, steppers `PitonStepper`, a number or a word `PitonNumberOrWord`, toggles, segmented controls (`PitonSegmented`; `PitonNestedSegmented`, whose chosen option holds a switch of its own),
  large side-by-side choices that each need explaining (`PitonChoiceCards`),
  filter chips (`PitonFilterChips`), a value chosen in a field (`PitonTag`) and the search field that holds them (`PitonTagField`), a touch row's swipe action (`pitonSwipeAction`), a floating view swiped up out of sight on touch (`pitonSwipeAway`), badges, keycaps (`PitonKeyHint`, one small muted chip, where they'd be louder than what they're beside), a short text with names as inline code (`PitonInlineText`), shortcut fields
  (`PitonShortcutField`), settings pages (`PitonPage`, with an accessory in its head that stays while it scrolls; a long section pushes pages, never jumps within one), sections (`PitonSection`, with a caption, a description, and an Advanced fold),
  settings rows (`PitonSettingRow`), list and map editors (`PitonListEditor`, `PitonMapEditor`: entries on a nested
  panel, each row's own scope, and one `EditorRowTrailing`: its selects or a control; a list's entry may be a pair of text fields, and is dragged by a handle where the
  order matters: `RowReorder`), row actions (`PitonRowAction`: Add, Remove, Reset on a settings row), color values
  (`PitonColorWell`: a hex field and a swatch that opens the system's color picker), sheets of settings-like pages (`PitonSheetPage` under `pitonSheet(height:)`: Prompt Settings, the filters), dialogs (`PitonDialog`, presented with `.modalDialog`: the window's through
  `ActionHandler.dialog`, a sheet's over its content; a short title, what it's about as its `DialogSubject`, and what it touches as `PitonDialogBlock`s of `PitonDialogRow`s), cards, spinners (`PitonSpinner`, for any working or loading state), banners, overlays, toasts, empty states, pickers (`PitonPicker`, a searchable list over the window), and what a text field completes from (`PitonSuggestions`, whose text keeps the focus) are the components of those names; code (highlighted
  blocks, files, diffs) is `PitonCode` (a diff's two sides, `PitonSideBySideCode`), and Markdown is `PitonMarkdown`. Colors, fonts,
  spacing, corners, and borders come from the theme (`@Environment(\.theme)`), never literals. Surfaces are levels
  (`SurfaceLevel`: base, raised, overlay): a view draws one step above the `surfaceLevel` it sits on.
- **A settings row says what kind of control it has; it never lays itself out for the phone.** `PitonSettingRow` draws
  both widths from its `SettingTrailing`: `.control` only for what fits a phone's row (a toggle, a button),
  `.select` for one of a few values (`SettingSelect`: a dropdown, or on the phone the value and a page of options),
  `.wide` with a short value for anything wider (a stepper, a segmented control, a field), which a compact row moves to
  the setting's page. A control that sizes itself reads `settingControlPlace` to take the page's width there. What the
  setting is doing now is `status`, not the description, which a compact row doesn't show.
- **No default system chrome in a Piton surface:** no `.borderedProminent`/`.bordered` buttons, system `Menu` or
  `Picker` styles, `List`/`Form` default rows, `.toolbar` items drawn as the system's (Liquid Glass) buttons,
  `.navigationTitle` as a screen's title, `.alert` or `.confirmationDialog`, `ProgressView` spinners (`PitonSpinner`
  replaces them), `.contextMenu`,
  `DisclosureGroup`, `Divider` (`PitonDivider`), or `.help` tooltips. System
  presentation (a sheet, a popover) is fine; what's drawn in it is Piton's. Where iOS shows a navigation bar, a
  screen's title goes through `barTitle` (`Shared/NavigationTitle.swift`): left-aligned on the iPad, as each screen
  chose on the iPhone. The iPad's settings pages put their title there too (`PageTitlePlace.navigationBar`).
- **The conversation history is AppKit and UIKit.** It's an AppKit list of AppKit rows on the Mac and a UIKit list of
  UIKit rows on iOS (`Session/ConversationList/`), laid out without views so the list owns its heights
  (`.agents/rules/apps-structure.md`). Its rows look like the components they stand for: `RowSurface` draws a card's or
  a banner's shape as `pitonShape` and `PitonCard` do, `RowMeasures` sizes badges, banners, image strips, and outline
  buttons as `PitonBadge`, `PitonBanner`, and `PitonButton` are sized, all from the same theme tokens and rebuilt when
  the theme changes. On touch they behave as the components do there: no hover, a card's menu through its menu button,
  a tooltip on a tap. They reuse the components' AppKit/UIKit
  views (`TextKitView`, the code, diagram, and wide table blocks, `SpinnerView`, `EdgeLightView`) and the window's menu
  (`WindowMenu` with `PitonMenuList`). A row that needs something the folder lacks gets it there, matching the SwiftUI
  component; never a SwiftUI view hosted in a row.
- **Missing a component? Build it first.** When a screen needs something the library doesn't have, add the component
  (or extend one) in `Components/`, themed by tokens, then use it. Never inline a one-off look in the screen.
- **Touching a screen moves it on.** A change to a screen that still uses default chrome moves the part it touches onto
  the components, or says why it can't in the same change.
- **Labels have no articles.** Action titles, menu entries, buttons, section titles, and badges drop "a", "an", and
  "the": "Empty Prompt in New Worker", "From Tracker", "In Worker". Sentences (placeholders, errors, explanations)
  keep them.
- **Keyboard is as good as the mouse.** On the Mac, and an iPad with a keyboard, every flow can be started, completed,
  and left without the pointer, in about as few steps. Whatever a click, hover, drag, or right-click does has a keyboard
  way: an `AppAction` (with a default key when it's frequent, otherwise in ⌘K or the command palette) or keys in the
  focused view. Design where focus starts, how it moves, what shows it, what Esc does, and where it returns. A plan for
  UI work lists its keyboard flow beside its pointer flow and gives the reason for any pointer-only control; tests cover
  the keys.
- **Keyboard and touch are both designed.** Keyboard flows (pickers, ⌘K, arrow keys) are the Mac's and an iPad's
  with a keyboard; on touch, a flow gets its own touch design, not the keyboard UI shrunk.
