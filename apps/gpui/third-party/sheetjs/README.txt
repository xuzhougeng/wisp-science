SheetJS Community Edition 0.20.3, full build; Apache-2.0 (see the accompanying license file).
Upstream: https://cdn.sheetjs.com/xlsx-0.20.3/package/dist/xlsx.full.min.js
SHA256: cc015130aa8521e7f088f88898eba949ccdcbfb38df0bd129b44b7273c3a6f41
The asset is an unmodified upstream distribution. The legacy UI pins the same
version but uses the mini build, which omits XLS/XLSB support.

This is only a binary file-format decoder in a fresh bounded QuickJS runtime.
The GPUI renderer receives wisp-dto data. No WebView, DOM, filesystem, network
or module-loader APIs are exposed. Source, memory, stack, time and output are
bounded. Do not enable rquickjs rust-alloc/allocator (would bypass memory cap).
Remove this dependency when native Rust readers provide equivalent bounded
XLS/XLSB values, shared formulas, number formats, merges and hyperlink coverage.
