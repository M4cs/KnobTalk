"""Fetch verified local models and optionally register per-user Windows shortcuts."""

import argparse
import hashlib
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def verified(path, digest):
    if not path.is_file():
        return False
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest() == digest


def fetch_models(check_only):
    for name, entry in json.loads((ROOT / "models.json").read_text()).items():
        target = (ROOT / name).resolve()
        if not target.is_relative_to(ROOT) or not entry["url"].startswith("https://"):
            raise ValueError("Unexpected manifest entry")
        if not verified(target, entry["sha256"]):
            if check_only:
                raise SystemExit(f"Run setup to download or repair {name}")
            target.parent.mkdir(exist_ok=True)
            temp = target.with_name(target.name + ".part")
            print(f"Downloading {name}", flush=True)
            subprocess.run(
                [
                    "curl.exe",
                    "--fail",
                    "--location",
                    "--proto",
                    "=https",
                    "--retry",
                    "3",
                    "--output",
                    str(temp),
                    entry["url"],
                ],
                check=True,
            )
            if not verified(temp, entry["sha256"]):
                raise SystemExit(
                    f"Hash mismatch for {name}. The download has not been installed."
                )
            temp.replace(target)
        print(f"OK  {name}")


def shortcuts(startup):
    import winreg

    import pythoncom
    from alerts import APP_ID
    from win32com.client import Dispatch
    from win32com.propsys import propsys, pscon
    from win32com.shell import shell, shellcon

    ws = Dispatch("WScript.Shell")
    destinations = [shellcon.CSIDL_PROGRAMS]
    if startup:
        destinations.append(shellcon.CSIDL_STARTUP)
    for group in destinations:
        link = Path(shell.SHGetFolderPath(0, group, 0, 0)) / "KnobTalk.lnk"
        shortcut = ws.CreateShortcut(str(link))
        script = ROOT / "knobtalk.pyw"
        if link.exists() and str(script).lower() not in shortcut.Arguments.lower():
            raise SystemExit(
                f"Another installation owns {link}. Remove its shortcut before switching."
            )
        shortcut.TargetPath = str(Path(sys.executable).with_name("pythonw.exe"))
        shortcut.Arguments = f'-I "{script}"'
        shortcut.WorkingDirectory = str(ROOT)
        shortcut.IconLocation = str(ROOT / "KnobTalk.ico") + ",0"
        shortcut.Description = "KnobTalk local dictation"
        shortcut.Save()
        store = propsys.SHGetPropertyStoreFromParsingName(
            str(link), None, 2, propsys.IID_IPropertyStore
        )
        store.SetValue(
            pscon.PKEY_AppUserModel_ID,
            propsys.PROPVARIANTType(APP_ID, pythoncom.VT_LPWSTR),
        )
        store.Commit()
        del store
    with winreg.CreateKey(
        winreg.HKEY_CURRENT_USER, "Software\\Classes\\AppUserModelId\\" + APP_ID
    ) as key:
        for name, val in [
            ("DisplayName", "KnobTalk"),
            ("IconUri", str(ROOT / "KnobTalk.png")),
            ("IconBackgroundColor", "transparent"),
        ]:
            winreg.SetValueEx(key, name, 0, winreg.REG_SZ, val)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--verify-only",
        action="store_true",
        help="Check files without installing or registering anything.",
    )
    parser.add_argument(
        "--startup",
        action="store_true",
        help="Also add a shortcut to the current user Startup folder.",
    )
    parser.add_argument(
        "--models-only",
        action="store_true",
        help="Skip registration of Windows shortcuts and notifications.",
    )
    args = parser.parse_args()
    fetch_models(args.verify_only)
    if not args.verify_only and not args.models_only:
        shortcuts(args.startup)
    print("KnobTalk files verified.")


if __name__ == "__main__":
    main()
