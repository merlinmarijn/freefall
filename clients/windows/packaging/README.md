# The Windows installer

`build-msi.ps1` builds `Freefall-<version>-x64.msi`. How the bundled Python,
the locked dependencies and the console client are packaged is in
[`../README.md`](../README.md) ("Packaging"); this page is about the desktop
app in it.

## What goes where

| Installed file | What it is |
|---|---|
| `app\Freefall.exe` | The desktop app (`clients/windows-app`). The Start menu entry "Freefall" starts it. |
| `brain\python\python.exe` | The brain's Python, which the app starts by itself. |
| `bin\` | The commands `freefall`, `freefall-windows` and `freefall-brain.cmd`. The only folder on PATH. |
| `freefall.cmd` | Freefall in a console window, dry-run only. No Start menu entry; double-click it in the install folder. |
| `freefall-brain.cmd` | Starts the brain alone, in a terminal. |

`Freefall.exe` is not in `bin\`: to Windows it has the same name as the
`freefall` command there. `check_msi.py tables` fails when `app\` gets on PATH.

The icon is `clients/windows-app/packaging/freefall.ico`, drawn by
`make_icon.py` next to it. `clients/windows-app/build.rs` puts it, the manifest
and the version info into the program with the Windows SDK's `rc.exe`.

## Speech on this PC

The brain ships with the engine for on-device speech-to-text, the `local-stt`
extra of `pyproject.toml` (ONNX Runtime, onnx-asr, NumPy), hash-locked in
`scripts/brain-lock-windows.txt` like everything else. No speech model ships:
the app, or `freefall speech-model install parakeet:v3`, downloads one.

ONNX Runtime needs `msvcp140.dll` and `msvcp140_1.dll`, which neither
python.org's Python nor a clean Windows has. The build unpacks them from
Microsoft's Visual C++ redistributable (pinned by SHA-256, never run, signature
checked) into `brain\python`. `check_msi.py runtime` then fails the build if any
program or module there needs a runtime DLL that does not ship, and the build
checks that the engine loads the shipped copies.

## Updating and removing

The upgrade code is the one of the official build, so this fork's installer
replaces an installed official Freefall, and the other way round. Windows only
does that for a different version: raise the version for every release, above
the official one it should replace.

When Freefall runs during an update or uninstall, Windows Installer finds the
programs that use its files (the app and its brain), asks them to close and
ends the ones that do not (`MSIRMSHUTDOWN` in `Freefall.wxs`). Opened by a
double-click, the installer asks first.

Uninstalling leaves what belongs to the user, so a new version finds it again:

- **Settings:** `%APPDATA%\Freefall\settings.json`. Delete the folder to
  remove them.
- **API keys:** Windows Credential Manager, "Windows Credentials", "Generic
  Credentials", names starting with `Freefall/`. Remove them there, or in
  Freefall before uninstalling.
- **Start at sign-in:** the value `Freefall` under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, if it was switched on.
  Without the program Windows skips it. Switch it off in Freefall before
  uninstalling, or delete it.

## Building it outside the checkout

```powershell
$env:CARGO_TARGET_DIR = "C:\ft-msi\target"
clients\windows\packaging\build-msi.ps1 -OutDir C:\ft-msi\out -HostPython <a Python 3.13>
```

It needs Rust, the Visual Studio C++ build tools with a Windows SDK, a .NET SDK
(for WiX) and a Python 3.13 with pip. It installs nothing: WiX goes in
`<OutDir>\tools`. `check-msi.ps1` does install the MSI, so it is for a
throwaway machine or CI only.
