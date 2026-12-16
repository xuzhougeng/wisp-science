import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { PACKAGES, assetName, contentType, validDownloadKey, validateManifest, detectOS } from "../assets/download-catalog.mjs";
import { loadFallbackReleases, selectAssets, syncRelease } from "../scripts/sync-downloads.mjs";

const release = () => ({ tagName: "v1.12.0", isDraft: false, isPrerelease: false,
  assets: PACKAGES.map(pkg => ({ id: "github-asset-id", name: assetName("v1.12.0", pkg), size: 7 })) });

test("selects supported installers and excludes retired desktops and updater/source archives", () => {
  const data = release();
  data.assets.push({ name: "latest.json", size: 123 }, { name: "wisp-science_1.12.0_x64.app.tar.gz", size: 123 });
  data.assets.push({ name: "Wisp-Science-SwiftUI_1.12.0_x86_64.dmg", size: 7 },
    { name: "Wisp-Science-WinUI_1.12.0_x64-setup.exe", size: 7 });
  assert.equal(selectAssets(data).length, PACKAGES.length);
  assert.equal(selectAssets(data).some(asset => /SwiftUI|WinUI/.test(asset.name)), false);
  data.assets.pop();
  data.assets.shift();
  assert.throws(() => selectAssets(data), /Missing/);
  assert.throws(() => selectAssets({ ...release(), isPrerelease: true }), /stable/);
  const duplicate = release();
  duplicate.assets.push(duplicate.assets[0]);
  assert.throws(() => selectAssets(duplicate), /ambiguous/);
});

test("optional mobile builds never block desktop installers, but published ones are validated", () => {
  const desktop = release();
  desktop.assets = desktop.assets.filter(asset => PACKAGES.some(pkg => !pkg.optional && asset.name === assetName(desktop.tagName, pkg)));
  assert.equal(selectAssets(desktop).length, 8);
  assert.equal(selectAssets(desktop).some(asset => asset.os === "android"), false);
  const missingDesktop = release();
  missingDesktop.assets = missingDesktop.assets.filter(asset => !asset.name.endsWith(".dmg"));
  assert.throws(() => selectAssets(missingDesktop), /Missing/);
  const duplicate = release();
  duplicate.assets.push(duplicate.assets.find(asset => asset.name.endsWith(".apk")));
  assert.throws(() => selectAssets(duplicate), /ambiguous/);
  const empty = release();
  empty.assets.find(asset => asset.name.endsWith(".apk")).size = 0;
  assert.throws(() => selectAssets(empty), /wisp-science_1.12.0_android.apk/);
});

test("cached manifests hide retired desktops while immutable download URLs stay valid", async t => {
  const { deps } = await fixture(t);
  const manifest = await syncRelease(release(), deps);
  const native = { id: "windows-x64-winui-self-contained", tag: manifest.tag,
    name: "Wisp-Science-WinUI_1.12.0_x64-setup.exe", sha256: "a".repeat(64), size: 7 };
  native.key = `releases/${native.tag}/${native.sha256}/${native.name}`;
  manifest.packages.push(native);
  const validated = validateManifest(manifest);
  assert.equal(validated.packages.length, PACKAGES.length);
  assert.equal(validated.packages.some(asset => asset.id === native.id), false);
  assert.equal(validDownloadKey(native.key), true);
  const legacyName = "Wisp-Science-WinUI-Preview_1.12.0_x64-self-contained-setup.exe";
  native.key = native.key.replace(native.name, legacyName);
  native.name = legacyName;
  assert.equal(validateManifest(manifest).packages.length, PACKAGES.length);
  native.key += "/extra";
  assert.throws(() => validateManifest(manifest), /Invalid package/);
});

test("Mac detection chooses only OS, Android is its own target, other mobile and unknown platforms are not guessed", () => {
  assert.equal(detectOS("MacIntel", "Macintosh"), "macos");
  assert.equal(detectOS("Win32", "Windows NT"), "windows");
  assert.equal(detectOS("Linux aarch64", "Mozilla/5.0 (Linux; Android 14; Pixel 8)"), "android");
  assert.equal(detectOS("Linux x86_64", "X11; Linux x86_64"), "linux");
  assert.equal(detectOS("iPhone", "iPhone"), "");
  assert.equal(detectOS("", ""), "");
});

test("download paths reject traversal, unknown files and updater manifests", () => {
  const key = `releases/v1.12.0/${"a".repeat(64)}/wisp-science_1.12.0_x64.dmg`;
  assert.ok(validDownloadKey(key));
  assert.ok(validDownloadKey(key.replace("x64.dmg", "android.apk")));
  assert.equal(validDownloadKey(key.replace("x64.dmg", "android-debug.apk")), false);
  for (const name of ["Wisp-Science-SwiftUI_1.12.0_aarch64.dmg", "Wisp-Science-SwiftUI_1.12.0_x86_64.dmg",
    "Wisp-Science-WinUI-Preview_1.12.0_x64-framework-dependent-setup.exe", "Wisp-Science-WinUI_1.12.0_x64-setup.exe"]) {
    assert.ok(validDownloadKey(key.replace("wisp-science_1.12.0_x64.dmg", name)));
    assert.equal(validDownloadKey(key.replace("wisp-science_1.12.0_x64.dmg", name + ".sha256")), false);
  }
  for (const value of ["latest.json", "../secret", key + "/extra", key.replace("1.12.0_x64", "1.11.0_x64"), key.replace("x64.dmg", "x64.app.tar.gz")]) {
    assert.equal(validDownloadKey(value), false);
  }
});

async function fixture(t, overrides = {}) {
  const directory = await mkdtemp(path.join(tmpdir(), "wisp-sync-test-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const uploads = [];
  const deps = { directory, download: async (_name, file) => writeFile(file, "package"),
    upload: async (key, file) => uploads.push({ key, body: await readFile(file) }), currentTag: async () => "v1.12.0", ...overrides };
  return { uploads, deps };
}

test("publishes validated, checksummed manifest after every installer", async t => {
  const { uploads, deps } = await fixture(t);
  const manifest = await syncRelease(release(), deps);
  assert.equal(uploads.length, PACKAGES.length + 1);
  assert.equal(uploads.at(-1).key, "latest.json");
  assert.deepEqual(JSON.parse(uploads.at(-1).body), validateManifest(manifest));
  assert.ok(uploads.slice(0, -1).every(({ key }) => validDownloadKey(key)));
  assert.throws(() => validateManifest({ ...manifest, packages: manifest.packages.slice(1) }));
  manifest.packages[0].key = "https://evil.example/installer.exe";
  assert.throws(() => validateManifest(manifest));
});

test("manifest without the APK stays valid; unknown or duplicate packages do not", async t => {
  const { deps } = await fixture(t);
  const manifest = await syncRelease(release(), deps);
  const apk = manifest.packages.find(asset => asset.id === "android-universal-apk");
  const desktop = manifest.packages.filter(asset => asset !== apk);
  assert.equal(validateManifest({ ...manifest, packages: desktop }).packages.length, PACKAGES.length - 1);
  assert.throws(() => validateManifest({ ...manifest, packages: [...manifest.packages, apk] }));
  assert.throws(() => validateManifest({ ...manifest, packages: [...desktop, { ...apk, id: "ios-universal-ipa" }] }), /Invalid download manifest/);
  assert.throws(() => validateManifest({ ...manifest, packages: [...desktop, { ...apk, name: "wisp-science_1.12.0_x64.dmg" }] }), /android-universal-apk/);
});

test("incomplete latest builds retain the newest published package, regardless of release-list order", () => {
  const previous = release();
  const older = { ...release(), tagName: "v1.9.0", assets: PACKAGES.map(pkg => ({ name: assetName("v1.9.0", pkg), size: 7 })) };
  const latest = { ...release(), tagName: "v1.20.0", assets: [{ name: "wisp-science_1.20.0_android.apk", size: 7 }] };
  const selected = selectAssets(latest, [older, previous, { ...previous, tagName: "v1.21.0" }, { ...previous, isDraft: true }]);
  assert.equal(selected.length, PACKAGES.length);
  assert.equal(selected.find(asset => asset.os === "android").tag, "v1.20.0");
  assert.equal(selected.find(asset => asset.id === "macos-x64-dmg").name, "wisp-science_1.12.0_x64.dmg");
  assert.equal(selected.find(asset => asset.id === "windows-x64-exe").tag, "v1.12.0");
  latest.assets.push({ name: "wisp-science_1.20.0_x64-setup.exe", size: 0 });
  assert.throws(() => selectAssets(latest, [previous]), /Missing or ambiguous/);
});

test("mixed-version synchronization downloads and links each package from its actual release", async t => {
  const calls = [];
  const latest = { ...release(), tagName: "v1.20.0", assets: [{ name: "wisp-science_1.20.0_android.apk", size: 7 }] };
  const { uploads, deps } = await fixture(t, {
    fallbackReleases: [release()], currentTag: async () => "v1.20.0",
    download: async (name, file, tag) => { calls.push({ name, tag }); await writeFile(file, "package"); },
  });
  const manifest = await syncRelease(latest, deps);
  const apk = manifest.packages.find(asset => asset.id === "android-universal-apk");
  const native = manifest.packages.find(asset => asset.id === "windows-x64-exe");
  assert.equal(manifest.tag, "v1.20.0");
  assert.equal(apk.tag, "v1.20.0");
  assert.equal(native.tag, "v1.12.0");
  assert.match(native.key, /^releases\/v1\.12\.0\//);
  assert.ok(calls.some(item => item.tag === "v1.12.0" && item.name === native.name));
  assert.equal(uploads.at(-1).key, "latest.json");
  assert.equal(validateManifest(manifest), manifest);
  const future = { ...native, tag: "v1.21.0" };
  assert.throws(() => validateManifest({ ...manifest, packages: manifest.packages.map(item => item === native ? future : item) }));
  const wrongPath = { ...native, key: native.key.replace("v1.12.0", "v1.20.0") };
  assert.throws(() => validateManifest({ ...manifest, packages: manifest.packages.map(item => item === native ? wrongPath : item) }));
  const legacy = await syncRelease(release(), (await fixture(t)).deps);
  legacy.packages.forEach(asset => delete asset.tag);
  assert.equal(validateManifest(legacy), legacy);
});

const androidRelease = (version, assets = [{ name: `wisp-science_${version}_android.apk`, size: 7 }]) =>
  ({ tagName: `android-v${version}`, isDraft: false, isPrerelease: false, assets });

test("Android's own release supplies the APK whether it is ahead of or behind the desktop version", async t => {
  for (const version of ["1.11.0", "2.0.0"]) {
    const calls = [];
    const { deps } = await fixture(t, {
      fallbackReleases: [androidRelease("1.10.5"), androidRelease(version), { ...androidRelease("3.0.0"), isPrerelease: true }],
      download: async (name, file, tag) => { calls.push({ name, tag }); await writeFile(file, "package"); },
    });
    const manifest = await syncRelease(release(), deps);
    const apk = manifest.packages.find(asset => asset.id === "android-universal-apk");
    assert.equal(manifest.tag, "v1.12.0");
    assert.equal(apk.tag, `android-v${version}`);
    assert.equal(apk.name, `wisp-science_${version}_android.apk`);
    assert.ok(validDownloadKey(apk.key));
    assert.ok(calls.some(item => item.tag === apk.tag && item.name === apk.name));
    assert.ok(manifest.packages.every(asset => asset === apk || asset.tag === "v1.12.0"));
    assert.equal(validateManifest(manifest), manifest);
  }
});

test("only the APK may come from an Android release", async t => {
  const key = `releases/android-v1.12.0/${"a".repeat(64)}/wisp-science_1.12.0_android.apk`;
  assert.ok(validDownloadKey(key));
  assert.equal(validDownloadKey(key.replace("android.apk", "x64.dmg")), false);
  assert.equal(validDownloadKey(key.replace("android-v", "ios-v")), false);
  const { deps } = await fixture(t);
  const manifest = await syncRelease(release(), deps);
  assert.throws(() => validateManifest({ ...manifest, tag: "android-v1.12.0" }), /Invalid download manifest/);
  const [first, ...rest] = manifest.packages;
  const moved = { ...first, tag: "android-v1.12.0", key: first.key.replace("v1.12.0", "android-v1.12.0") };
  assert.throws(() => validateManifest({ ...manifest, packages: [moved, ...rest] }), /Invalid package/);
  assert.throws(() => selectAssets(androidRelease("1.12.0")), /stable/);
});

test("release lookup reads the newest Android release and only as many desktop ones as needed", () => {
  const latest = { ...release(), tagName: "v1.20.0",
    assets: PACKAGES.filter(pkg => pkg.os !== "android").map(pkg => ({ name: assetName("v1.20.0", pkg), size: 7 })) };
  const releases = new Map([androidRelease("1.30.0", []), androidRelease("1.29.0"), androidRelease("1.28.0"), latest, release()]
    .map(item => [item.tagName, item]));
  const listed = [...releases.values()].map(({ tagName, isDraft, isPrerelease }) => ({ tagName, isDraft, isPrerelease }));
  const read = items => {
    const tags = [];
    loadFallbackReleases(latest, items, tag => { tags.push(tag); return releases.get(tag); });
    return tags;
  };
  // An Android release without its APK yet falls back to the previous one.
  assert.deepEqual(read(listed), ["android-v1.30.0", "android-v1.29.0"]);
  // Before the first Android release the APK still comes from an older desktop one.
  assert.deepEqual(read(listed.filter(item => item.tagName.startsWith("v"))), ["v1.12.0"]);
});

test("the APK is uploaded with the Android package type, installers as octet streams", async t => {
  const types = new Map();
  const { deps } = await fixture(t, { upload: async (key, _file, type) => types.set(key.split("/").at(-1), type) });
  await syncRelease(release(), deps);
  assert.equal(types.get("wisp-science_1.12.0_android.apk"), "application/vnd.android.package-archive");
  assert.equal(types.get("wisp-science_1.12.0_x64.dmg"), "application/octet-stream");
  assert.equal(contentType("wisp-science_1.12.0_x64-setup.exe"), "application/octet-stream");
});

test("failed installer upload leaves the existing manifest untouched", async t => {
  const uploaded = [];
  const { deps } = await fixture(t, { upload: async key => {
    uploaded.push(key);
    if (uploaded.length === 3) throw new Error("R2 unavailable");
  } });
  await assert.rejects(syncRelease(release(), deps), /R2 unavailable/);
  assert.equal(uploaded.includes("latest.json"), false);
});

test("size mismatch and a newly published release never switch the manifest", async t => {
  const badSize = await fixture(t, { download: async (_name, file) => writeFile(file, "partial") });
  const data = release();
  data.assets[0].size = 100;
  await assert.rejects(syncRelease(data, badSize.deps), /Size mismatch/);
  assert.equal(badSize.uploads.length, 0);
  const changed = await fixture(t, { currentTag: async () => "v1.13.0" });
  await assert.rejects(syncRelease(release(), changed.deps), /Latest release changed/);
  assert.equal(changed.uploads.some(({ key }) => key === "latest.json"), false);
});
