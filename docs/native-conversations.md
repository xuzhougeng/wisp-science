# Shared conversation protocol

The SwiftUI, WinUI and GPUI desktop views have been retired; the Tauri WebView
is the desktop. Previous platform walkthroughs remain in Git history. This does
not retire the shared Rust conversation boundary.

`crates/wisp-dto/src/native_conversations.rs` defines
`wisp.native-conversations.v1`. The server, mobile clients and Tauri host use
its snapshots, send requests, approval requests, and transcript items.
Snapshots replace the current view; sequence orders replies within an epoch.
Clients must also verify project/session identity and reject replies from an
obsolete selection. Pagination uses `before_seq` / `next_before_seq`.

A send uses a unique request ID and clears the draft only after durable
acceptance. Completion arrives through snapshots. Stop requests cancel a turn;
approvals apply only to the exact pending ID and supported scope.
Host-specific capabilities must be checked before presenting additional
actions; the server does not implement every Tauri command.

Fixtures in `contracts/native-conversations/` are shared protocol coverage,
not evidence that every client implements every surface.
