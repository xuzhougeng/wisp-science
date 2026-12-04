"""Build a per-user x64 MSI from the same staged files as the Windows ZIP."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import uuid
import xml.etree.ElementTree as ET

from package_gpui import PRODUCT, check, staged_path, workspace_version


APP_NAME = "Wisp Science GPUI"
APP_ID = "science.wisp.gpui"
# Keep this product family independent of the WebView desktop across upgrades.
UPGRADE_CODE = uuid.UUID("5bf255e6-1cb8-46bf-bc22-e1c58c26714f")
WIX_NS = "http://schemas.microsoft.com/wix/2006/wi"


def wix_tools(directory=None):
    if directory:
        candidates = [Path(directory)]
    else:
        candidates = []
        if os.getenv("WIX"):
            candidates.append(Path(os.environ["WIX"]) / "bin")
        if candle := shutil.which("candle.exe"):
            candidates.append(Path(candle).parent)
        if local := os.getenv("LOCALAPPDATA"):
            candidates.append(Path(local) / "tauri" / "WixTools314")
    for folder in candidates:
        if all((folder / tool).is_file() for tool in ("candle.exe", "light.exe", "WixUIExtension.dll")):
            return folder.resolve()
    raise SystemExit("Install WiX Toolset 3.14 or pass its bin folder with --wix-bin")


def write_payload(staged, dest):
    """Give each installed path a stable MSI identity, independent of the checkout."""
    root = ET.Element("Wix", xmlns=WIX_NS)
    fragment = ET.SubElement(root, "Fragment")
    group = ET.SubElement(fragment, "ComponentGroup", Id="Payload")
    directories = {staged: ET.SubElement(fragment, "DirectoryRef", Id="INSTALLFOLDER")}
    for folder, subdirs, files in os.walk(staged):
        folder = Path(folder)
        directory = directories[folder]
        subdirs.sort()
        for name in subdirs:
            path = folder / name
            key = uuid.uuid5(UPGRADE_CODE, path.relative_to(staged).as_posix().lower())
            directories[path] = ET.SubElement(directory, "Directory", Id=f"D{key.hex}", Name=name)
        # One component per directory. A changed member set gets a new component
        # identity. Major upgrades remove the old version inside the transaction.
        files.sort()
        rel = folder.relative_to(staged).as_posix().lower()
        identity = uuid.uuid5(UPGRADE_CODE, "\n".join([rel, *[name.lower() for name in files]]))
        component_id = f"C{identity.hex}"
        component = ET.SubElement(directory, "Component", Id=component_id, Guid=str(identity), Win64="yes")
        ET.SubElement(group, "ComponentRef", Id=component_id)
        for name in files:
            path = folder / name
            file_key = uuid.uuid5(UPGRADE_CODE, path.relative_to(staged).as_posix().lower())
            ET.SubElement(component, "File", Id=f"F{file_key.hex}", Name=name, Source=str(path))
        if not files:
            ET.SubElement(component, "CreateFolder")
        ET.SubElement(component, "RemoveFolder", Id=f"R{identity.hex}", On="uninstall")
        # Per-user MSI components use HKCU key paths for repair and uninstall.
        ET.SubElement(component, "RegistryValue", Root="HKCU", Key=rf"Software\{APP_ID}\Installer",
                      Name=component_id, Type="integer", Value="1", KeyPath="yes")
    ET.ElementTree(root).write(dest, encoding="utf-8", xml_declaration=True)


def build_msi(repo, out, wix_bin=None):
    repo, out = Path(repo).resolve(), Path(out).resolve()
    staged = staged_path(out, "windows")
    check(staged, "windows")
    version = workspace_version(repo)
    tools = wix_tools(wix_bin)
    installer = out / f"{PRODUCT}_{version}_x64_en-US.msi"
    with tempfile.TemporaryDirectory(prefix="wisp-msi-") as tmp:
        work = Path(tmp)
        payload = work / "payload.wxs"
        write_payload(staged, payload)
        license_rtf = work / "license.rtf"
        license_text = (staged / "LICENSE").read_text(encoding="utf-8")
        escaped = license_text.replace("\\", r"\\").replace("{", r"\{").replace("}", r"\}")
        license_rtf.write_text(r"{\rtf1\ansi " + escaped.replace("\n", "\\par\n") + "}", encoding="ascii")
        template = Path(__file__).with_name("gpui-windows.wxs").resolve()
        subprocess.run([tools / "candle.exe", "-nologo", "-arch", "x64",
                        f"-dVersion={version}", f"-dAppId={APP_ID}", f"-dAppName={APP_NAME}",
                        f"-dUpgradeCode={UPGRADE_CODE}", f"-dShortcutGuid={uuid.uuid5(UPGRADE_CODE, 'shortcut')}",
                        f"-dIcon={repo / 'src-tauri' / 'icons' / 'icon.ico'}", f"-dLicense={license_rtf}",
                        template, payload], cwd=work, stdout=sys.stderr, check=True)
        # ICE91 checks whether a per-machine install reaches *every* profile.
        # This package has only a per-user install context.
        subprocess.run([tools / "light.exe", "-nologo", "-sice:ICE91", "-ext", tools / "WixUIExtension.dll",
                        "-spdb", "-out", work / "desktop.msi",
                        "gpui-windows.wixobj", "payload.wixobj"], cwd=work, stdout=sys.stderr, check=True)
        shutil.copyfile(work / "desktop.msi", installer)
    return installer


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", default=".")
    parser.add_argument("--out", required=True)
    parser.add_argument("--wix-bin")
    args = parser.parse_args()
    print(build_msi(args.repo, args.out, args.wix_bin).as_posix())
