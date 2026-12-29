# craft-ui-panels, as Sutra Motion uses it

A copy of `crates/ui-panels` of [craft-libs](https://github.com/storytold/craft-libs) at the revision the workspace
pins, under the same licences (MIT or Apache-2.0, beside this file). When the pin moves, copy the new sources here and
apply the changes again.

What differs, all of it in `src/docking/group.rs` and only for groups with `PanelTabLook::Underline` tabs, the look
Sutra Motion's dock uses:

- The panel menu button stands right after the shown tab, not at the header's end. A group whose tabs the app draws
  itself (the Timeline's sequences) leaves the button to the app.
- A group that shows no tab at all (the Tools panel) has a narrow grip in place of a header.
- The current group is outlined on all four sides, not with a line under its tabs.
