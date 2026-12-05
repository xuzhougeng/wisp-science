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

`TextView::locate_excerpt` finds the first matching rendered UTF-8 range and
reports its first character's window coordinates after layout. It uses the
shaped, wrapped line positions, including content below the viewport, rather
than estimating from Markdown source offsets. Requests are matched to the
parsed source so a delayed streaming parse cannot report an older document's
position. The host defers scrolling until the frame has finished and stops
requesting after the jump. Keep this hook until upstream exposes equivalent
rendered-passage coordinates. Targeted renderer tests cover wrapping, code,
table cells, repeated text and UTF-8 offsets.

`InputState::selected_byte_range` lets the script editor read selection line
numbers from its rope without allocating the full text on each selection change.

## Native math patch

`src/text/math.rs` lays out equations with pinned RaTeX 0.1.16 crates and
embeds their KaTeX font outlines in SVG images. Inline boxes share text
baselines, wrap at Unicode line-break opportunities, preserve selection and
excerpt state, and allow native horizontal overflow. Display boxes have their
own centered row. Unsupported/oversized expressions remain literal source.
The Markdown parser enables math, preserves formulas under nested emphasis and
links, and distinguishes soft and explicit hard line breaks. The delimiter
compatibility helper is ported from Wisp's existing text formatting; the native
renderer exports `markdown_plain_text` so saved-excerpt search uses its same
syntax. No browser renderer or optional `webview` feature is enabled.

RaTeX source: <https://github.com/erweixin/RaTeX>, release 0.1.16, Cargo VCS
commit `9085bdd60c67d5fa1efeb1f46e9b3dcebebf7e54` (MIT). Its embedded font crate
ships KaTeX font provenance and the SIL Open Font License 1.1. Copies are in
`apps/gpui/third-party/ratex` and accompany each native package. The normalized
Cargo manifest pins the renderer; `Cargo.toml.orig` remains the upstream archive
for provenance. The root/headless workspace does not acquire these dependencies.

The `math_svg` export helper returns the same bounded, outlined formula and em
geometry for native CPU image export without an App/Window. The share exporter
uses it through Wisp's existing SVG rasterizer; explicit TeX colors survive theme
color substitution. `normalize_math_delimiters` exposes the same delimiter rules
so offline PNGs and native text views agree about code and math. These helpers add
no renderer dependencies to the headless workspace. Share-layout tests exercise
inline/display formulas, unsupported-source fallback, code delimiters and themes.

## Native HTML image preservation

`src/text/format/html.rs` preserves image nodes through inline wrappers such as
`span`, emphasis, code and links, including inside table cells. Text-only
paragraphs retain the existing parsing path. Mixed paragraphs keep text styles,
image order and image links without inheriting a neighbouring text link.
Notebook previews supply their own bounded, in-memory image resolver; this
parser change enables no network access or WebView. Targeted HTML parser tests
cover nested wrappers, table placement and link ownership. Remove this part
when upstream preserves equivalent inline-image behavior. `src/text/format/markdown.rs` also merges inline HTML image paragraphs into native Markdown flow, including links and table cells. Source-less HTML images display their alternative text as literal text nodes, without reparsing it as Markdown; targeted tests cover formatting, dimensions, link ownership and code lookalikes.

## Native HTML export AST

`src/text/export_ast.rs` projects the existing native HTML reader into neutral
Markdown AST nodes for CPU share-image layout. It combines overlapping style
ranges without dropping surrounding text and preserves embedded image positions,
links, tables and breaks. The HTML parser also retains empty table cells so
columns do not shift. Callers supply static HTML already bounded and sanitized
by `wisp-app`; this API performs no IO and needs no app/window. GPUI share tests
exercise mixed Markdown/HTML, formulas, Unicode styles, images, tables and literal
code. It deliberately does not use the test-only lossy Markdown serializer.
Remove this adapter when upstream exposes an equivalent renderer-independent
native HTML tree. Browser CSS and metadata absent from that tree are not supplied
by this projection.

## Native ordered-list ordinals

The native list node retains the first ordinal from Markdown and HTML `ol start`.
Rendering and the neutral export AST preserve zero and large unsigned starts;
ordinal arithmetic widens before incrementing. Nested ordered lists stay decimal,
matching Wisp's legacy `chat.css` and `share-export.css`, rather than wrapping
through alphabetic labels. Unordered bullets and checkbox behavior stay intact.
Pure parser/projection/prefix tests cover nested lists, invalid/default starts,
zero, large values and literal code. Wisp CPU-export tests compare HTML and
Markdown list pixels in long and paged PNGs. Negative/reversed HTML counters,
per-item `value` and CSS counter styles are outside this unsigned AST contract.
Remove this part when upstream preserves equivalent list ordinals.

## Native HTML image sizing in exports

`html_to_mdast_with_images` exposes each native HTML image's pixel/fraction
dimensions through a caller-owned mapper. The returned AST key identifies that
occurrence, so repeated images can keep different sizes without copying their
pixels or changing their source URL in the saved content. The original
`html_to_mdast` wrapper keeps its URL-preserving behavior. Links, alternative
text and table placement retain the existing projection path; no resource is
loaded by the adapter. Wisp sanitizes first and now uses the typed export tree
below, resolving only prepared image attachments. Pure projection tests cover repeated images,
percentage/pixel dimensions, table nesting and image-link ownership. Remove
this mapper when upstream exposes equivalent per-occurrence image metadata.

## Native HTML table metadata and grids

The HTML reader retains cell spans, header flags, explicit/inherited alignment,
captions and row-group ends. `table_grid.rs` supplies bounded, IO-free placement
to both the GPUI merged-cell view and Wisp's CPU exporter; overlapping cells
fail rather than shifting their data. Zero rowspans end at their row group,
positive rowspans are clamped to explicit group rows, and merged TSV output
keeps covered coordinates blank. Ordinary tables retain their existing renderer
with cell alignment; merged tables use explicit GPUI grid placement. Both paths
preserve the existing paragraph/link/selection state.
Explicit `br` elements remain line breaks inside paragraphs, inline wrappers
and table cells; a parser regression covers this previously discarded content.

`ExportNode` adds typed image-size and table metadata to Markdown kinds and
positions, owning container children separately. `html_for_export` supplies this
tree to Wisp's share layout. This replaces production use of temporary image
keys and avoids discarding cell metadata that plain mdast cannot express.
The AST-only and image-mapper adapters retain their prior contract. Parsing,
placement, group boundaries, captions, image association and AST roundtrips
have pure tests; Wisp verifies cell coordinates, merged borders, wrapped lines,
pixel areas and paged export. No browser or runtime dependency is introduced.
Remove this part when upstream supplies equivalent native table semantics and
a renderer-independent metadata-preserving tree.

## Native reader image sizing

`src/text/image.rs` provides a measured flow wrapper around the existing GPUI
`Img`. It measures intrinsic size through the active ancestor cache, resolves
declared width in the containing layout and then computes height. This fixes
ignored HTML height and premature auto-height resolution for percentage/max
widths. `ImageSizing` is shared with Wisp's CPU PNG renderer. It preserves one-
axis aspect ratio, explicit rectangles, bounded percentage widths and auto
percentage heights; invalid dimensions fall back to intrinsic size. The same
image element retains loading, animation, links, tooltip and paint behavior.
No alternate resource loader or browser is added. Pure geometry tests cover
narrow cells, repeated resolution, intrinsic measurements, invalid lengths and
loading-to-decoded dimensions; Wisp share tests cover complete raster output.
Remove this wrapper when upstream offers equivalent constraint-aware flow
image dimensions with the same image-cache and interaction behavior.

## Signed and reversed native HTML list counters

HTML list items carry their resolved ordinal, including negative starts,
boolean `reversed`, default reversed counts and per-item `value` resets.
Nested lists count independently; unordered lists ignore counter attributes.
Empty items retain a marker. Attribute parsing follows HTML integer-prefix
rules within signed 64-bit bounds, and progression uses 128-bit arithmetic to
avoid wrapping at either boundary. Markdown retains its existing unsigned
start/index behavior.

The native marker and text-copy paths use the same resolved values. Typed
`ExportNode` metadata carries them to Wisp's CPU export because plain mdast
cannot express this HTML numbering. The old mdast-only adapters retain their
unsigned representational limit. Pure parser/projection/prefix tests cover
nesting, resets, empty items, invalid attributes and both numeric boundaries;
Wisp covers sanitization, HTML export and long/paged PNG output. Remove this
patch when upstream supplies equivalent native list semantics and a typed
export representation. No WebView or dependency is added.

## Removal

Remove this directory, the patch section in `apps/gpui/Cargo.toml` and the
root workspace exclusion once a published `gpui-component` provides the
paragraph-gap fixes and equivalent hooks for links, selection, table copying,
excerpt marks, rendered-passage coordinates, nested HTML images and native math with equivalent
selection/wrapping behavior. Preserve Wisp's font weights
and script-selection behavior through upstream APIs. Keep
`surfaces::text_style` and its test.
