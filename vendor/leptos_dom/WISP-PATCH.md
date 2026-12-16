# Temporary keyed-list prepend override

This directory contains the published `leptos_dom 0.6.15` crate, under its MIT
license. It is used only by the standalone `ui/` workspace, selected through
`[patch.crates-io]` in `ui/Cargo.toml`. No root-workspace crate depends on it,
so it needs no root `exclude` entry.

## Provenance

- Registry: <https://crates.io/crates/leptos_dom/0.6.15>
- Published `.crate` SHA-256 (from `ui/Cargo.lock` before the override):
  `8401c46c86c1f4c16dcb7881ed319fcdca9cda9b9e78a6088955cb423afcf119`
- `Cargo.toml`, `Cargo.toml.orig`, `Makefile.toml` and `src/` other than the
  local change below are unchanged. Registry markers and the fully commented
  `.cargo/config.toml` are omitted.
- The published crate ships no license file. `LICENSE` is the MIT text of the
  upstream repository, <https://github.com/leptos-rs/leptos>.

## Local change

Only `diff` in `src/components/each.rs` is changed. For each kept row it
decided whether the row must move in the DOM by comparing how far its index
shifted with the number of additions seen *so far*. When several rows are added
above the kept ones, the first kept row is compared before those additions have
been counted, is marked as moving, and `group_adjacent_moves` extends that mark
to every kept row after it. All of them were then removed from the DOM and
inserted again in the same place.

The patch first checks whether the kept rows are still in the same relative
order. If they are, none of them moves. A real reorder takes the published path
unchanged.

Why it matters here: the transcript adds earlier turns above the ones on screen
(`fill_transcript_tail` after a conversation switch, "Load earlier messages").
A row that leaves the DOM loses its layout, its focus and selection, and any
iframe in it reloads. Filling a 20-turn window of 32 KB replies laid out every
row again on each step and kept the page busy for 27 s instead of 7 s.

## Removal

Remove this directory and the `ui/Cargo.toml` patch when the UI moves off
Leptos 0.6 and the replacement keeps rows mounted when others are added above
them. `ui-tests/tests/session-switch-first-paint.spec.ts` checks that.
