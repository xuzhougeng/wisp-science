# East Asian line breaking in GPUI

This directory contains the published `gpui 0.2.2` crate, under its original
Apache-2.0 license. It is excluded from the root workspace and selected
through the `[patch.crates-io]` section of `apps/gpui/Cargo.toml`, so the
GPUI desktop and the vendored `gpui-component` both build against it.

## Provenance

- Registry: <https://crates.io/crates/gpui/0.2.2>
- Published `.crate` SHA-256 (the `cksum` in the crates.io index):
  `979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707`
- Everything other than the local change below is unchanged from the
  published crate. The registry's `.cargo-ok` marker is omitted.

## Local change

`src/text_system/line_wrapper.rs` and `src/text_system/line_layout.rs`:
`LineWrapper::wrap_line` and its copy for shaped text,
`LineLayout::compute_wrap_boundaries` (what text views and labels use),
offer a break before every character that is not a word character. Chinese
text could therefore break right before `，`, `。` or `：` and right after `（`
or `“`: a line could start with a comma or a colon, and a lone full stop
could sit on a line of its own (seen in the first-run guide and in sent
messages).

- `LineWrapper::may_break_between(prev, c)` is checked before such a break,
  in both places:
  no break before punctuation a line may not start with
  (`LineWrapper::may_not_start_line`: Chinese and Japanese closing and
  pausing punctuation, small kana and the half-width `! ? ; ) ] }`), and none
  after punctuation a line may not end with (`LineWrapper::may_not_end_line`:
  opening brackets and quotes). The character before the closing mark, or
  after the opening one, moves to the next line with it.
- Breaks after a space, before elements, and the fallback break when a line
  has no allowed break at all are unchanged.
- Tests: `test_wrap_line_keeps_cjk_punctuation_with_its_text` and
  `test_may_break_between` in `line_wrapper.rs`,
  `shaped_lines_keep_cjk_punctuation_with_its_text` in `line_layout.rs`, and
  `cjk_lines_do_not_start_with_closing_punctuation` in
  `apps/gpui/src/workspace/surfaces.rs`, which also fails to build against
  the unpatched crate.

## Removal criteria

Drop this copy and the `gpui` entry under `[patch.crates-io]` when a
published GPUI release applies East Asian line-breaking rules (or offers a
hook to supply them), after checking the first-run guide and a long Chinese
message in the transcript.
