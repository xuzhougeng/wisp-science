# Paragraph gaps in text views

This directory contains the published `gpui-component 0.5.1` crate, under its
original Apache-2.0 license. It is excluded from the root workspace and
selected through the `[patch.crates-io]` section of `apps/gpui/Cargo.toml`.

## Provenance

- Registry: <https://crates.io/crates/gpui-component/0.5.1>
- Published `.crate` SHA-256:
  `d021d46b4088d3d93a57ccdf443da85695a77272108caca2f6fe5369f584966a`
- Everything other than the local change below is unchanged from the
  published crate. The registry's `.cargo-ok` marker is omitted.

## Local change

Wisp customizes the text view in `src/text/node.rs`, `src/text/inline.rs` and
`src/text/text_view.rs`.

- `Node::render_block`, `Node::Root`: a text view that does not scroll draws
  its root with `is_last: true` and passed that to every top-level block, so
  no paragraph, list or code block got `TextViewStyle::paragraph_gap` after
  it and an answer's paragraphs ran together. Each block is now last only if
  it is the root's last.
- `Node::render_table`: the gap after a table is `paragraph_gap`, not a fixed
  `1rem`.
- Inline strong text (`TextMark::bold`, also from HTML `<b>`/`<strong>`) is
  `FontWeight::MEDIUM`, not `BOLD`.
- `Node::Heading`: every level is `FontWeight::MEDIUM` (was Bold for h1,
  Semibold for h2–h5, Medium for h6). Sizes are left to the library's
  `TextViewStyle::heading_font_size` hook, which Wisp sets from its side
  (`surfaces::text_style`).

These follow Wisp's weight rule (no Semibold or Bold); a test in
`apps/gpui/src/workspace/surfaces.rs` rejects `FontWeight::BOLD` or
`SEMIBOLD` in `src/text/node.rs` outside comments.

Text views also accept two optional callbacks. `on_link` routes text and
linked-image clicks to the owning message. The desktop uses its saved file
bindings or asks before opening a web address. Other views keep the upstream
link behavior. `on_selection` returns rendered text at the end of a selection
so Wisp can quote a passage or save it in Highlights. Keep these hooks until
the upstream component exposes equivalent events.

When the host supplies a table copy label, the Markdown parser prepares the
visible cell text once per parsed table. A button above that table copies it
as TSV, including the header and empty cells. Each table uses its own source
position for the button ID.

Text views can also mark saved excerpts across paragraph boundaries, links,
headings, code blocks and table cells. The parsed document caches UTF-8
ranges until the document or the conversation's saved excerpts change.

`InputState::selected_byte_range` lets the script editor read selection line
numbers from its rope without allocating the full text on each selection change.

## Removal

When a published `gpui-component` passes each root child its own `is_last`,
remove this directory, the patch section in `apps/gpui/Cargo.toml` and the
root workspace exclusion. Keep `surfaces::text_style` and its test.
