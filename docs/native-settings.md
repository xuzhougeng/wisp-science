# Desktop settings boundary

The separate SwiftUI, WinUI and GPUI settings screens and packaging helpers are
retired.

The existing Tauri settings host, `wisp-dto` settings contracts, and keyring
storage remain for current desktop and remote consumers. Do not delete these
Rust services merely because their modules begin with `native_`.
Secrets must remain in the existing keyring path or process environment, never
in SQLite.
