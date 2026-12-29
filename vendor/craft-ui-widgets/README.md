# craft-ui-widgets, as Sutra Motion uses it

A copy of `crates/ui-widgets` of [craft-libs](https://github.com/storytold/craft-libs) at the revision the workspace
pins, under the same licences (MIT or Apache-2.0, beside this file). When the pin moves, copy the new sources here and
apply the change again.

What differs, in `src/tabs/rules.rs`:

- `PanelTabLook::Underline`, the look of the panel tabs, keeps the shown tab's whole title. Short of room the other tabs
  shrink, and then overflow. It shrank the shown one with the rest, so a narrow Project panel was titled "Proje…".
