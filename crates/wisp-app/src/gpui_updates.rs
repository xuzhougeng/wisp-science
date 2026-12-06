//! Authentication and selection for native GPUI updates. No renderer,
//! platform installer, process, filesystem or network access lives here.
//!
//! Sign the entire manifest, including version, architecture, URL, size and
//! digest. A package signature alone would let changed feed metadata pair an
//! old signed binary with a new version number. The GPUI feed cannot select
//! a WebView bundle even though both feeds use Wisp's release signing key.
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use wisp_dto::native_updates::{Manifest, Package, SCHEMA};

pub mod download;
pub mod install;

pub const FEED: &str =
    "https://github.com/xuzhougeng/wisp-science/releases/latest/download/gpui-latest.json";
pub const PUBLIC_KEY: &str = include_str!("../../../contracts/gpui-updates/update.pub");
pub const MAX_MANIFEST_BYTES: usize = 128 * 1024;
pub const MAX_SIGNATURE_BYTES: usize = 4096;
pub const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;
const RELEASE_DOWNLOAD: &str = "https://github.com/xuzhougeng/wisp-science/releases/download";

/// Only authenticated metadata can produce an installable candidate.
#[derive(Clone, Debug)]
pub struct VerifiedUpdate {
    version: String,
    target: String,
    notes: String,
    package: Package,
}

/// Immutable bytes whose digest and size match the signed manifest.
#[derive(Clone, Debug)]
pub struct VerifiedPackage {
    update: VerifiedUpdate,
    bytes: Arc<[u8]>,
}

impl VerifiedUpdate {
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn target(&self) -> &str {
        &self.target
    }
    pub fn notes(&self) -> &str {
        &self.notes
    }
    pub fn package(&self) -> &Package {
        &self.package
    }

    pub fn verify_package(&self, bytes: Vec<u8>) -> Result<VerifiedPackage> {
        ensure!(
            bytes.len() as u64 == self.package.size,
            "The update package size does not match its signed manifest"
        );
        ensure!(
            hex::encode(Sha256::digest(&bytes)) == self.package.sha256,
            "The update package digest does not match its signed manifest"
        );
        Ok(VerifiedPackage {
            update: self.clone(),
            bytes: bytes.into(),
        })
    }
}

impl VerifiedPackage {
    pub fn update(&self) -> &VerifiedUpdate {
        &self.update
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Selects the running binary's architecture (including an Intel binary
/// under Rosetta). Windows/Linux retain the release-page flow for parity.
pub fn target(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("darwin-aarch64"),
        ("macos", "x86_64") => Some("darwin-x86_64"),
        _ => None,
    }
}

pub fn verify_manifest(
    bytes: &[u8],
    signature: &str,
    current: &str,
    target: &str,
) -> Result<Option<VerifiedUpdate>> {
    verify_with_key(bytes, signature, current, target, PUBLIC_KEY)
}

fn verify_with_key(
    bytes: &[u8],
    signature: &str,
    current: &str,
    target: &str,
    key: &str,
) -> Result<Option<VerifiedUpdate>> {
    ensure!(
        bytes.len() <= MAX_MANIFEST_BYTES,
        "The update manifest is too large"
    );
    ensure!(
        signature.len() <= MAX_SIGNATURE_BYTES,
        "The update signature is too large"
    );
    let key = PublicKey::decode(key).context("The update public key is invalid")?;
    // tauri signer sign writes a base64-encoded minisign signature. This is
    // solely a signing-file format; it does not link Tauri into native clients.
    let decoded = STANDARD
        .decode(signature.trim())
        .context("The update signature is not base64")?;
    let signature = Signature::decode(std::str::from_utf8(&decoded)?)
        .context("The update signature is invalid")?;
    key.verify(bytes, &signature, true)
        .context("The update manifest signature did not verify")?;
    let manifest: Manifest =
        serde_json::from_slice(bytes).context("The signed update manifest is invalid")?;
    ensure!(
        manifest.schema == SCHEMA,
        "The update manifest is not a GPUI feed"
    );
    let current = semver::Version::parse(current).context("The running version is invalid")?;
    let next =
        semver::Version::parse(&manifest.version).context("The update version is invalid")?;
    ensure!(
        next.to_string() == manifest.version,
        "The update version is not canonical"
    );
    let suffix = match target {
        "darwin-aarch64" => "aarch64.app.zip",
        "darwin-x86_64" => "x64.app.zip",
        _ => anyhow::bail!("In-app update installation is currently available on macOS only"),
    };
    if !next.cmp_precedence(&current).is_gt() {
        return Ok(None);
    }
    let package = manifest
        .platforms
        .get(target)
        .context("The update has no package for this architecture")?;
    let expected = format!("{RELEASE_DOWNLOAD}/v{next}/wisp-science-gpui_{next}_{suffix}");
    let url = url::Url::parse(&package.url).context("The update package URL is invalid")?;
    ensure!(
        url.as_str() == expected && package.url == expected,
        "The update URL does not name this GPUI version and architecture"
    );
    ensure!(
        package.size > 0 && package.size <= MAX_PACKAGE_BYTES,
        "The update package size is invalid"
    );
    ensure!(
        package.sha256.len() == 64
            && package
                .sha256
                .bytes()
                .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)),
        "The update package digest is invalid"
    );
    Ok(Some(VerifiedUpdate {
        version: manifest.version,
        target: target.into(),
        notes: manifest.notes.chars().take(8000).collect(),
        package: package.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    // A deterministic test key, never a production release credential.
    fn sign(bytes: &[u8]) -> (String, String) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let key_id = [42; 8];
        let mut public = b"Ed".to_vec();
        public.extend(key_id);
        public.extend(key.public_key().as_ref());
        let signed = key.sign(bytes);
        let mut signature = b"Ed".to_vec();
        signature.extend(key_id);
        signature.extend(signed.as_ref());
        let comment = "timestamp:0\tfile:gpui-latest.json";
        let mut global = signed.as_ref().to_vec();
        global.extend(comment.as_bytes());
        let signature = format!(
            "untrusted comment: test only\n{}\ntrusted comment: {comment}\n{}\n",
            STANDARD.encode(signature),
            STANDARD.encode(key.sign(&global).as_ref())
        );
        (
            format!(
                "untrusted comment: test only\n{}\n",
                STANDARD.encode(public)
            ),
            STANDARD.encode(signature),
        )
    }

    fn manifest(version: &str) -> Manifest {
        let package = |suffix| Package {
            url: format!("{RELEASE_DOWNLOAD}/v{version}/wisp-science-gpui_{version}_{suffix}"),
            size: 4,
            sha256: hex::encode(Sha256::digest(b"test")),
        };
        Manifest {
            schema: SCHEMA.into(),
            version: version.into(),
            notes: "Notes".into(),
            platforms: [
                ("darwin-aarch64".into(), package("aarch64.app.zip")),
                ("darwin-x86_64".into(), package("x64.app.zip")),
            ]
            .into(),
        }
    }

    fn check(manifest: &Manifest, current: &str, target: &str) -> Result<Option<VerifiedUpdate>> {
        let bytes = serde_json::to_vec(manifest).unwrap();
        let (key, signature) = sign(&bytes);
        verify_with_key(&bytes, &signature, current, target, &key)
    }

    #[test]
    fn signed_version_and_architecture_select_only_a_newer_gpui_package() {
        let newer = check(&manifest("1.28.0"), "1.27.0", "darwin-aarch64")
            .unwrap()
            .unwrap();
        assert_eq!(newer.target(), "darwin-aarch64");
        assert_eq!(newer.version(), "1.28.0");
        assert_eq!(newer.notes(), "Notes");
        assert!(newer.package().url.ends_with("_aarch64.app.zip"));
        assert!(check(&manifest("1.28.0"), "1.28.0", "darwin-aarch64")
            .unwrap()
            .is_none());
        assert!(check(&manifest("1.27.9"), "1.28.0", "darwin-aarch64")
            .unwrap()
            .is_none());
        assert!(check(&manifest("1.28.0"), "1.28.0-rc.1", "darwin-aarch64")
            .unwrap()
            .is_some());
        assert!(check(&manifest("1.28.0-rc.1"), "1.28.0", "darwin-aarch64")
            .unwrap()
            .is_none());
        // Build labels do not make an equal semantic version newer.
        assert!(check(
            &manifest("1.28.0+build.2"),
            "1.28.0+build.1",
            "darwin-aarch64"
        )
        .unwrap()
        .is_none());
        assert!(check(&manifest("1.28.0"), "1.27.0", "darwin-x86_64")
            .unwrap()
            .unwrap()
            .package()
            .url
            .ends_with("_x64.app.zip"));
        assert_eq!(target("macos", "x86_64"), Some("darwin-x86_64"));
        assert_eq!(target("macos", "aarch64"), Some("darwin-aarch64"));
        assert_eq!(target("windows", "x86_64"), None);
        assert_eq!(target("linux", "aarch64"), None);
        assert!(check(&manifest("1.28.0"), "1.27.0", "windows-x86_64").is_err());
    }

    #[test]
    fn metadata_changes_bad_signatures_and_package_tampering_never_verify() {
        let bytes = serde_json::to_vec(&manifest("1.28.0")).unwrap();
        let (key, signature) = sign(&bytes);
        let altered = serde_json::to_vec(&manifest("9.99.0")).unwrap();
        assert!(verify_with_key(&altered, &signature, "1.27.0", "darwin-aarch64", &key).is_err());
        assert!(verify_manifest(&bytes, &signature, "1.27.0", "darwin-aarch64").is_err());
        assert!(verify_with_key(&bytes, "bad", "1.27.0", "darwin-aarch64", &key).is_err());
        let update = verify_with_key(&bytes, &signature, "1.27.0", "darwin-aarch64", &key)
            .unwrap()
            .unwrap();
        assert!(update.verify_package(b"nope".to_vec()).is_err());
        assert!(update.verify_package(b"tes".to_vec()).is_err());
        let verified = update.verify_package(b"test".to_vec()).unwrap();
        assert_eq!(verified.bytes(), b"test");
        assert_eq!(verified.update().version(), "1.28.0");
    }

    #[test]
    fn even_signed_metadata_must_have_the_native_schema_and_exact_asset() {
        let mut input = manifest("1.28.0");
        input.schema = "tauri".into();
        assert!(check(&input, "1.27.0", "darwin-aarch64").is_err());
        input = manifest("1.28.0");
        input.platforms.remove("darwin-aarch64");
        assert!(check(&input, "1.27.0", "darwin-aarch64").is_err());
        for bad in [
            "https://github.com/xuzhougeng/wisp-science/releases/download/v1.28.0/wisp-science_1.28.0_aarch64.app.tar.gz",
            "https://github.com/xuzhougeng/wisp-science/releases/download/v1.28.0/wisp-science-gpui_1.28.0_x64.app.zip",
            "https://github.com/xuzhougeng/wisp-science/releases/download/v1.27.0/wisp-science-gpui_1.27.0_aarch64.app.zip",
            "https://example.test/wisp-science-gpui_1.28.0_aarch64.app.zip",
        ] {
            let mut input = manifest("1.28.0");
            input.platforms.get_mut("darwin-aarch64").unwrap().url = bad.into();
            assert!(check(&input, "1.27.0", "darwin-aarch64").is_err(), "{bad}");
        }
        for size in [0, MAX_PACKAGE_BYTES + 1] {
            let mut input = manifest("1.28.0");
            input.platforms.get_mut("darwin-aarch64").unwrap().size = size;
            assert!(check(&input, "1.27.0", "darwin-aarch64").is_err());
        }
        for digest in ["", "ABCD", &"F".repeat(64)] {
            let mut input = manifest("1.28.0");
            input.platforms.get_mut("darwin-aarch64").unwrap().sha256 = digest.into();
            assert!(check(&input, "1.27.0", "darwin-aarch64").is_err());
        }
    }

    #[test]
    fn native_feed_uses_the_release_key_with_a_separate_endpoint() {
        // contracts/gpui-updates/update.pub is the source of truth for the
        // release key. The WebView desktop's copy in its Tauri config is
        // compared with this file by that crate's own tests, so the check
        // goes away together with the config.
        assert!(PublicKey::decode(PUBLIC_KEY).is_ok());
        let mut lines = PUBLIC_KEY.lines();
        let comment = lines.next().unwrap();
        let id = comment
            .strip_prefix("untrusted comment: minisign public key: ")
            .expect("minisign public key comment");
        // Pin the release key's identity: replacing it (or swapping in the
        // test fixture key) must be a deliberate change to this test too.
        assert_eq!(id, "B478109317095172");
        let raw = STANDARD.decode(lines.next().unwrap().trim()).unwrap();
        assert_eq!(raw.len(), 2 + 8 + 32, "Ed25519 minisign public key");
        assert_eq!(&raw[..2], b"Ed");
        let embedded: String = raw[2..10]
            .iter()
            .rev()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        assert_eq!(embedded, id, "the comment names the embedded key id");
        assert!(lines.all(|line| line.trim().is_empty()));
        assert_ne!(
            PUBLIC_KEY.trim(),
            include_str!("../../../contracts/gpui-updates/test.pub").trim()
        );
        assert!(FEED.ends_with("/gpui-latest.json"));
    }

    #[test]
    fn the_release_script_fixture_is_understood_by_the_shared_verifier() {
        let bytes = include_bytes!("../../../contracts/gpui-updates/manifest.json");
        // A prehashed (ED / BLAKE2b) minisign fixture, wrapped like the
        // release-time signer. Other tests also cover the legacy Ed format.
        let key = include_str!("../../../contracts/gpui-updates/test.pub");
        let signature = include_str!("../../../contracts/gpui-updates/manifest.test.sig");
        assert!(verify_manifest(bytes, signature, "9.8.6", "darwin-aarch64").is_err());
        for target in ["darwin-aarch64", "darwin-x86_64"] {
            let update = verify_with_key(bytes, &signature, "9.8.6", target, &key)
                .unwrap()
                .unwrap();
            assert_eq!(update.version(), "9.8.7");
            assert_eq!(update.notes(), "Release notes");
            assert_eq!(
                update
                    .verify_package(target.as_bytes().to_vec())
                    .unwrap()
                    .bytes(),
                target.as_bytes()
            );
        }
        assert!(verify_with_key(
            &vec![0; MAX_MANIFEST_BYTES + 1],
            &signature,
            "9.8.6",
            "darwin-aarch64",
            &key
        )
        .is_err());
        assert!(verify_with_key(
            bytes,
            &"A".repeat(MAX_SIGNATURE_BYTES + 1),
            "9.8.6",
            "darwin-aarch64",
            &key
        )
        .is_err());
    }
}
