# Shared icons

Wisp's one icon set: Lucide-style 24×24 stroke drawings, one file per kind,
named by the kind (`gear.svg` is the icon asked for as `gear`). Every client
draws from these files:

- The GPUI desktop embeds the kinds it uses, copied byte for byte into
  `apps/gpui/assets/icons`; `icons_match_the_shared_set` in
  `apps/gpui/src/assets.rs` fails if a copy differs or the set is missing.
- iOS and Android export the kinds they use with
  `apps/ios/scripts/export_icons.py` and `apps/android/scripts/export_icons.py`.
  Android CI fails when the exported drawables are out of date.
- The legacy WebView frontend serves every file through `compose_icon()` in
  `ui/src/app_support/messages.rs` until that frontend is deleted.

Each file is one line: the same `<svg>` element on every file
(`viewBox="0 0 24 24"`, `fill="none"`, `stroke="currentColor"`,
`stroke-width="1.5"`, round caps and joins) around the drawing. Clients keep
the drawing and set their own size and, on mobile, their own stroke width, so
put nothing in the `<svg>` element that a client would have to keep. A shape
that must be filled says so on its own element, as the dots of `more.svg` do.

To add an icon, add its file here, then copy it into the clients that draw it
and re-run the exporters. Give each action a distinct, semantically matching
icon; do not reuse one drawing for two entries in one menu.
