# Native GPUI update contract

`wisp.gpui.update.v1` describes GPUI macOS ZIP packages only. The DTO lives in
`crates/wisp-dto/src/native_updates.rs`; authentication, version/architecture
selection and the cancellable download lifecycle live in `wisp-app`.
`wisp-server` supplies bounded HTTPS reads and local desktop entry points.
Neither service depends on GPUI, Tauri or an embedded WebView.

The release assets are `gpui-latest.json` and `gpui-latest.json.sig`. The latter
is base64 encoding of the full textual minisign signature (the format emitted
by `tauri signer sign`). Verify the signature over the **exact manifest bytes**
before parsing JSON. `update.pub` is the public half of the existing Wisp
release signing key. No private key belongs in this directory or an app bundle.
The release-time signer is a CLI, not an application runtime dependency.

The authenticated manifest binds the canonical semantic version, target,
exact GitHub GPUI asset URL, byte count and SHA-256 of each final archive.
Only a higher semantic version is offered; build metadata does not change
precedence. Intel binaries under Rosetta keep the `darwin-x86_64` target.
Legacy WebView archives, different versions/architectures, unexpected URLs,
empty/oversized packages and malformed digests are rejected. A package becomes
`VerifiedPackage` only after both its byte count and digest match.

Limits: 128 KiB manifest, 4 KiB signature file, 512 MiB compressed package;
8,000 Unicode characters of release notes reach the client. These are resource
bounds, not instructions to reserve those amounts of memory.

The release workflow reads the two final notarized/stapled GPUI ZIPs, generates
one manifest, signs it, verifies it against `update.pub`, then attaches the
manifest and signature to the existing release. It never edits release notes.
Dry runs keep the files as workflow artifacts. Pull requests run the offline
generator tests and never receive signing secrets.

`manifest.json` is an unsigned, non-installable fixture: version `9.8.7`, with
package bytes equal to each target name. Python generation tests and Rust
verification/lifecycle tests share it. Rust tests sign only with a deterministic
test key, which the production verifier rejects. `test.pub` and
`manifest.test.sig` also cover the prehashed minisign format: Ed25519 over the
64-byte BLAKE2b digest, with the `ED` algorithm marker, key ID `[42; 8]`,
and the same public test seed `[7; 32]` as the Rust signer. The manifest fixture
uses LF bytes, as required by `.gitattributes`. It is never signed by the
production key. Tests use fake network sources;
no release lookup, package download, installation or signing secret is required.

Progress snapshots use monotonically increasing `revision` and `operation`.
Clients discard older revisions and bind Cancel to the displayed operation.
Checking never downloads an archive. Download requires the offered version,
which prevents stale UI actions from selecting a different version. Cancellation
drops the fetch future and invalidates its completion. Failed downloads keep the
offer for an explicit retry. Checks from other windows observe the in-flight
operation or verified package without replacing it. Verified bytes stay in
memory and are lost at host exit. The native APIs are
absent from the remote command allowlist.

The shared macOS installer validates the ZIP, extracts with `ditto`, verifies
the code signature/developer identity, bundle identity/version, Mach-O
architecture and minimum OS, then replaces the original bundle. A failed
replacement rolls back; a failed rollback retains the previous app and reports
its path. Host admission blocks turns, approvals, reviews, interpreter requests,
active persisted jobs and toolchain installation. Install reservations cannot be
cancelled or replaced by another window; failure keeps verified bytes for retry.
A successful replacement seals new work and records the original relaunch path.

The macOS GPUI window now shows native release notes, explicit Download,
progress/cancellation/retry, and a second Install and restart confirmation.
One app-owned state serves every window and rejects old progress/confirmations.
All windows are checked for file edits, unsent drafts/references and pending
sends before installation; the work views are then replaced until restart or
failure. A failed install restores the views and preserves the verified package.
If successful installation retains update files, the frozen status shows a
copyable backup location and waits for Restart Wisp instead of restarting
automatically. A failed restart retains that location for manual recovery.
When staging or replacement is denied by permissions, the installer now invokes
macOS's one-shot administrator authorization dialog after validation. Wisp never
receives the password. Canceling keeps the verified package for retry. The
privileged transaction copies the ZIP into a private root-owned folder under
the sticky system temporary directory (`/private/var/tmp`),
checks its signed size/digest again, extracts it and rechecks the Developer ID,
bundle identity/version and minimum OS. Rust also checks the immutable ZIP entry's
Mach-O architecture and passes its digest for verification in the protected copy.
No developer tools, permanent privileged service or WebView are needed.

Authorized replacement requires a canonical installation path whose ancestors
are root-owned and writable only by root/admin. User-owned or broadly writable
ancestors are refused; move the app to Applications or a writable per-user folder.
The protected staging directory and app must be on the same filesystem. The
transaction uses POSIX rename, which cannot follow a destination symlink or
silently nest the app inside a newly created destination directory. It launches
with an empty environment and a fixed system PATH. The unprivileged path can
still update a writable app on another volume.
Normal and authorized installers share a per-bundle directory lock. A crash or
power loss may leave that lock and a recovery backup; remove a stale lock only
after confirming no updater is running. Failed rollback preserves the old app
and reports its path. Real macOS authorization/replacement/relaunch, native
window acceptance and signing CI acceptance remain pending.

The implementation follows Apple's [shell-command authorization and quoting
documentation](https://developer.apple.com/library/archive/documentation/LanguagesUtilities/Conceptual/MacAutomationScriptingGuide/CallCommandLineUtilities.html)
and [code-signing requirement checks](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements/).
Windows/Linux continue to use the release-page/manual installer flow.
