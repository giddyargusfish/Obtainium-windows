# Offline Material Apps and detail fixture

This test-only Win32 window checks whether native Direct2D and DirectWrite can draw the target wide Apps/detail composition. It uses the pinned upstream Montserrat and app-mark outline. Its PowerToys row, version, date, actions, and sample release table are fixture data, not live release information. Only selecting the row runs a command, and that command changes local fixture state. The renderer does not access a production profile, invoke a URL, download anything, or start an installer.

## How to run

- Pin the Montserrat font to `assets/fonts/Montserrat-Regular.ttf` at Obtainium upstream `9f0bb2c82a4d91361f5c2f709a3f730cd9d39629`. Use a local copy and set `OBTAINIUM_QA_MATERIAL_FONT` to its absolute Windows path.
- Run `cargo test --locked --features qa-fixtures --bin obtainium-windows material_slice_theme_policy` on the Windows target for the theme policy and layout tests.
- Run `cargo test --locked --features qa-fixtures --bin obtainium-windows material_slice_draws_native -- --ignored` on a disposable GUI session for startup, paint, row selection, and repaint. Set `OBTAINIUM_QA_SHOW_MATERIAL=1` to leave it open for approximately five seconds so it can be captured. `OBTAINIUM_QA_MATERIAL_THEME` chooses `light`, `dark`, or `system`; Use `OBTAINIUM_QA_MATERIAL_SYSTEM=light` or `dark` to inject a value for `system`. Without the injection, System reads and listens to WinRT `UISettings`; missing support fails the test instead of silently showing Light. `system_theme_reads_and_listens_without_changing_os_settings` verifies the separate observer probe.

## December 24 verification

- x64 Windows GNU: QA PE linked; all-target and all-feature Clippy passed with warnings denied. The PE imports the Windows D2D1 and DWrite APIs without adding a C++ runtime DLL. Wine 11/Xvfb passed the policy test and rendered both explicit themes at 1251 x 675. Reviewed both pixel captures. Compared with the confirmed original light preview: toolbar, split, chips, cards and action order match; font color and weight, some icons, and the fixture release table are not claimed pixel-identical. Capture SHA-256: light `b63ce628f48e9266135903942385d2242903035c844bde9c871b50bf686b4f8e`, dark `c1a18bfdc44edbb51191c5319997560cdf52e3b5e6e76a3508e2fb1e7b825f3f`.
- ARM64 Windows GNU/LLVM: QA PE linked and has D2D1 and DWrite imports without adding a C++ runtime DLL. Runtime not run.
- No Microsoft Windows hardware result, production UI entry point, Settings choices, full responsive navigation, accessible control provider, keyboard interaction, Add dialog, scrolling release notes, or live Apps data in this checkpoint. The QA code is not part of the default production product.

### System mode follow-up

The QA observer reads `UISettings.GetColorValue(Foreground)` and listens for `ColorValuesChanged` using the [documented Windows theme guidance](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/ui/apply-windows-themes). Notifications post a pointer-free message to the UI thread, which re-reads the value; the watcher detaches before the window is destroyed. The x64 Wine fixture successfully subscribed and read Light with no injection; the focused cross-thread test verified that a synthetic signal arrived exactly as a message, and that signals after detach did not arrive. Both unmodified Wine System and injected dark System could render. No external OS theme setting was changed and no actual Windows light/dark transition is claimed. Explicit choices do not subscribe. High Contrast remains a separate design and acceptance item, not inferred from an ordinary theme value.

### Native list keyboard and accessibility probe

A separate diagnostic window tests standard Win32 `LISTBOX` with `LBS_OWNERDRAWFIXED | LBS_HASSTRINGS`. This is not a production or Release UI. The window receives row drawing and focus notifications, but Windows owns the keyboard interaction and selection handling. Three ignored tests run independently on a disposable desktop:

| Test filter | x64 Wine 11 result |
| --- | --- |
| `native_list_keeps` | Passed. Stored both row names; Up/Down changed the selected row; parent received two `LBN_SELCHANGE` notifications; owner received drawing and focus state. |
| `native_list_automation_reports` | Failed acceptance. The client reported UIA Pane (50033), not List (50008). |
| `native_list_msaa_exposes` | Failed acceptance. The MSAA client saw zero children where two were expected. |

Repeat each with `cargo test --locked --features qa-fixtures --bin obtainium-windows <filter> -- --ignored --nocapture`. For the two automation tests, repeat with `OBTAINIUM_QA_STANDARD_LIST=1` to compare against a plain listbox on the same desktop. Both automation failures also occurred on the plain Win32 listbox under Wine 11. That comparison does not establish what a native Microsoft Windows proxy does. Keep these checks strict on Microsoft Windows, then check focus, row identity, and selection with Narrator. Do not rely on the native-control approach for this screen without that verification. See [Win32 list box styles](https://learn.microsoft.com/en-us/windows/win32/controls/list-box-styles), [Win32 UIA providers](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-providersoverview) and [UIA client threading](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-threading).

### Add overlay follow-up

`material_slice_draws_and_edits_add_overlay` is a separate ignored QA proof. Set the same pinned font and `OBTAINIUM_QA_SHOW_MATERIAL=1` for a screenshot, and select explicit `light` or `dark`. The proof recreates the first preview's dimmed empty Apps shell, centered Add panel, filled source field, source hint, collapsed Additional options row, and Cancel/Add spacing. A real Win32 EDIT receives focus and text; its visual cue is never the edit value. The test exercises the Add affordance, typed fixture contents, in-memory handoff through Enter, and cancellation through Escape and the painted Cancel target. Nothing resolves a source, changes a profile, opens a browser, or starts a download.

x64 Wine 11 passed both themes at 1251 x 675. Inspected the captures: light `4a7aefedc5f81e8803088d9c3ada85bf88bca93d198dc6f3a91d50a47040b188`, dark `99a00f42dbb190119b6cf5849cfebfe69f4bec9bbd5dab3c6a53739587482857`. Initial Wine capture showed a missing light cue and a low-contrast dark native cue. The fixture now paints a contrast-controlled cue and verifies it does not populate the input. The result is a preview, not a shipping dialog: Additional options, OS-exposed modal/button semantics, Tab traversal, input method testing, compact behavior and live source review are not implemented here. No native Microsoft Windows result.

### Compact one-pane follow-up

`material_slice_draws_compact_apps_detail_and_back` uses the pinned 840 logical-pixel split breakpoint and centers the narrow pane with the upstream 720-pixel cap. At 432 x 672 the fixture opens a separate detail view from the Apps row, holds its Back bar above the scroll clip, wraps the app's three main actions, and scrolls the sample release panel. Row selection, wheel scrolling, on-screen Back and Escape are exercised by the fixture. Package and release actions are painted only. The current layout intentionally leaves production focus traversal, UI Automation/Narrator, touch, scroll-thumb dragging, live data, and native DPI checks unverified.

The x64 Windows QA binary rendered the Light Apps view, Light/Dark detail, and the Dark scrolled detail in Wine 11. The captures were inspected. `OBTAINIUM_QA_MATERIAL_COMPACT_VIEW=apps` or `scrolled` selects alternate visual captures; omit it for the initial detail. The compact snapshots do not establish approval of this new view. At 432 x 672 the frame hashes are `8d4475554a562de5d9d2dedf6a5a851187df3352b869867e153218bf6b557fd4` for Light Apps, `fefb564d190fae27bbffe85ecaeac2d3fb4578194e17740b58731dfb6edf2a75` for Light detail, `45619823b7370d109b567d169f2c5f5ac5463b2c1e7a5e41bf75c6b96853025d` for Dark detail and `068e2b92b1856a8f43ac1c87f008192d2bb221d73ba523c8421f32d04237b6ee` for Dark scrolled detail.

### Local theme choice contract

The QA-only appearance profile round-trips explicit `light`, `dark`, and `system` choices in a separate `appearance.json`. Missing preferences do not select or save a production default. Saving System records only the choice, not the current OS color. Unknown/corrupt files and changed profile bytes are left untouched; a save of the same choice is a no-op. No startup or production Settings code calls this contract yet. `cargo test --locked --features qa-fixtures --test appearance` runs the isolated cases. All three passed on Linux and in the x64 Wine Windows test binary; native Windows profile behavior remains unverified.

### Checked release card data contract

`cargo test --locked --features qa-fixtures --test material_view` exercises a read-only projection of authored release fixtures into inert display fields. It requires an exact source/rule reply, retains the distinction between a recorded tag and an installed app, and uses the existing foreground and package policies without carrying a download object or a review token. Held, mismatched, unverified, skipped and track-only results expose no package rows. A unique eligible candidate appears first in the capped display list; multiple matches stay review-only. This is not wired to painting or production and changes no screen or workflow.

Six cases passed on Linux and in the x64 Windows-format test binary under Wine 11. The ARM64 Windows-format integration test linked; it was not run. Linux Clippy passed for the integration target with warnings denied.

### Data-driven wide card proof

`material_slice_draws_checked_card` and `material_slice_draws_held_card` are separate opt-in wide frames. They project authored Demo Notes release and license metadata through the checked-release card model. The version in the card is a recorded publisher tag, not an installed version. The first proof shows the unique x64 candidate and an incompatible ARM64 row; the second displays the missing-license explanation in the same frame and renders no package rows. The painted review, refresh and publisher controls are inert. The command-level test `checked_card_draw_commands_keep_held_rows_absent` verifies the correct labels and that the held scene contains no table or package filenames. The existing static reference, compact fixture and Add fixture are unchanged. This does not implement a narrow data-driven detail route, package actions, source networking, production styling, or approval to use the proposed states.

Inspected the four 1251 x 675 x64 Wine 11 captures at PE SHA-256 `ae99c0f3b8c8f2e9106e4a51c0e9bc6c63acf625fea2398521078f2dda99a3c3`: Light checked `00fd746d120d02f02ede185346872f4f5ac7cf97b3c43307edc33791c9128b5e`, Light held `8a51dfa90e0fa0c739d6aca2e8955cf4486c5b5dc4291b10479abe66b0dbcb72`, Dark checked `9e81dfe403f7e2ef68b6eb95de9ea851349e56ea1855c547a3d159eda4fab5ca`, Dark held `a08cbdcb1e1b5fbfc7875f47ccdcac6e6e881e23c6315ec727cddfe51307332d`. Both earlier wide frames, both Add frames and the four compact frames matched their previously inspected images byte for byte. The ARM64 Windows-format QA binary linked, but was not run. Native Microsoft Windows and accessibility remain unverified.

### Exact Apps selection contract

`cargo test --locked --features qa-fixtures --test material_library` exercises a presentation-only bridge from the existing library layout to a rendered hit and selected source. A stale hit from an older frame cannot select a different item at the same position after reorder or filtering. An existing selection is reconciled by exact repository, preferring the same visible category occurrence. A repeated category occurrence does not create another source; headers cannot select an app. A duplicated source in the library fails the frame instead of choosing one arbitrarily. The new frame is not wired to the GUI yet, does not change marks or profiles and cannot open a package or URL. Three cases passed on Linux and x64 Wine; the separate upstream-derived library layout suite passed five cases on Linux. The ARM64 Windows-format executable linked without a runtime run.

### Offline foreground reply sequence

The no-I/O detail controller composes the exact-frame row hit, current repository and release rules, and a one-use foreground check identity with the checked card projection. Switching sources or starting a new check clears old package labels. Replies from another source, a superseded check for the same source, or a repeated completion do not replace the current card. When a rendered source disappears or its rules change, the controller retires that check; restoring the source or rules does not revive it. `material_view` covers an authored channel reply after switching between two identically named rows, as well as same-source ordering and expired context. All eight projection and foreground tests passed on Linux and x64 Wine; focused Clippy passed and ARM64 linked without a runtime run. The proof has no renderer, transport, production app route, or filesystem effects.

### Multi-row library screen

`material_slice_multi_row_rejects_stale_hits_and_replies` wires `library::Frame` and `foreground::Detail` to a wide three-row QA screen, two rows sharing one label. It uses real click messages on the painted rows and Refresh target, and posts authored replies to the window's own message queue so they can arrive after a selection or library change. It checks that a late reply for the other same-named source, a wrong-source reply, a repeated completion and a superseded check are refused; a click on rows painted before a reorder does nothing; a rules change and restore, or a removal and restore, while a reply is queued does not revive it; and a duplicated source shows no rows. `OBTAINIUM_QA_MATERIAL_LIBRARY_VIEW=checking` leaves the screen waiting instead of accepted.

Passed in x64 Wine 11, Light and Dark, both views. The four 1251 x 675 captures were inspected, and the existing 12 wide, Add, compact and card captures regenerated byte for byte. Not covered at that step: narrow layout, keyboard or accessibility on these rows, list scrolling, category headers, real transport, production wiring, and native Microsoft Windows.

### Narrow layout, scrolling and keyboard on the multi-row screen

The same fixture now covers the single-pane route at 432 x 672: a list, a detail page drawn from the checked card, on-screen Back, and replies that arrive after leaving the page. Rows and their click targets scroll together and are clipped to the visible band; the Add button and the area above the rows take no row click. Keyboard: Up, Down, Home and End move the selection (and scroll the detail page when it is open), Tab moves between the list and Refresh, Enter or Space activates, Escape or Backspace leaves the narrow page, and F5 starts a check. A focus outline appears only after a key is used. `OBTAINIUM_QA_MATERIAL_LIBRARY_VIEW` also accepts `keyboard`, `scrolled`, `narrow-list`, `narrow-detail` and `narrow-detail-end`.

The painter cached only 12 text formats, which the narrow pages exceed; later frames failed with E_OUTOFMEMORY while the fixture still passed. It now caches 32, and the fixture keeps the first failed frame so it cannot be hidden by a later good one. Cargo did not notice an edit to `painter.cpp` on this volume (its modification time did not advance), so touch changed native sources before building.

At that step the drawn rows and buttons exposed no UI Automation elements; see the next section. Tab order covers only the list and Refresh. No touch, scrollbar dragging, list scrollbar, or native Microsoft Windows result.

### UI Automation on the multi-row screen

`material_slice_multi_row_exposes_ui_automation` covers a QA-only provider (`library_screen/a11y.rs`) for the drawn screen: an Apps list, one list item per source with the source path as help text, the painted detail text, and Refresh and Back buttons. Painted controls that do nothing are reported as text, not buttons. A provider object holds a window handle and an element id, and asks the window thread for every answer. A source that leaves and returns gets a new id, so a kept element stays dead.

What x64 Wine 11 verified through a real UI Automation client: the tree, control types, names, help text, bounds, offscreen and keyboard-focus properties. Its client returns E_NOTIMPL for control patterns, SetFocus, selection state, property conditions and the control-view walker. Select, Invoke, SetFocus, selection queries and runtime ids were therefore exercised by calling the provider's COM interfaces from a second thread, which does not prove that a client can reach them.

Two Wine behaviors needed handling: the window thread must have a COM apartment, and Wine reads some null navigation results without initializing them, which crashed until `a11y_nulls.rs` began clearing those out parameters.

Not done: no UI Automation events (focus, selection or structure changes), so a screen reader would not be told about updates; no MSAA; the filter chips, Add, top-bar icons, Review package and Open release page are not controls. Narrator, NVDA and native Microsoft Windows are untested.

### Category headers on the multi-row screen

The multi-row fixtures can group by category. A header row shows the name, count and an open or closed chevron, and a click or Enter, Space, Left or Right on it closes or opens the category. Headers are keyboard stops and, in the UI Automation tree, buttons whose name ends in `expanded` or `collapsed` (no ExpandCollapse pattern yet). A source listed under two categories has two rows with separate ids and only the chosen one is selected. Closing the only category still showing the selected app closes its detail and retires its check; if it is also listed elsewhere, both stay. `OBTAINIUM_QA_MATERIAL_LIBRARY_VIEW` also accepts `grouped` and `collapsed`. The header's look is a placeholder: it has not been compared with upstream's category tiles. No category colors.

The screen also raises UI Automation events after a paint that changed what it exposes: structure changed for the list and the window's own children, name changed, row selected, selection cleared, and focus changed (only while the window has the keyboard). The fixtures check which changes are reported. Under x64 Wine 11 a subscribed client receives the selection and focus events. Wine 11 cannot register a structure-change listener, and delivery of name, structure and selection-cleared events to a client is untested. Narrator has not been tried.
