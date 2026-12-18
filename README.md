# Rongta receipt-printer driver - Rust reimplementation

This repository contains a clean-room Rust reimplementation of the Rongta
thermal receipt-printer driver stack and its `PrinterTool` companion app, plus
the tooling used to reverse engineer the original binaries.

The most important behavioral change is that **several identical printers can
be used over USB at the same time**. The original stack addressed a device by
its VID/PID pair and always opened the first match, so a second printer of the
same model was unreachable.

## Layout

```
crates/
  rongta-usb/       USB printer discovery + I/O with stable per-device identity
  rongta-escpos/    ESC/POS command builder and status parser
  rongta-settings/  Settings model shared by the GUI, CLI and driver
  rongta-app/       Application state shared by the GUI and CLI
  rongta-monreg/    Monitor registry layout, port-name/setting validators (shared rlib)
  rongta-mon/       Port monitor DLL (replaces RongtaUSBMon.dll; cdylib only)
  rongta-driver/    UniDrv GPD generation, driver + queue installation
  rongta-ui/        OEM UI plug-in: Rongta settings page in Windows printer properties
  rongta-tool/      CLI (replaces PrinterTool.exe / ToolUseDll.dll workflows)
  rongta-gui/       GUI (replaces the PrinterTool.exe windows)
tools/
  inno_extract.py Inno Setup payload extractor used to unpack the vendor installers
vendor/           Original package, as shipped (extracted from the zip)
work/             Reverse-engineering output (decompiled functions, device tables)
docs/             Reverse-engineering notes and design documentation
```

## Supported targets

| Platform          | Rust target                 | Toolchain                        |
|-------------------|-----------------------------|----------------------------------|
| Windows x86       | `i686-pc-windows-msvc`       | `cargo xwin` (MSVC libs from Microsoft) |
| Windows x86_64    | `x86_64-pc-windows-msvc`     | `cargo xwin` (MSVC libs from Microsoft) |
| Windows ARM64     | `aarch64-pc-windows-msvc`    | `cargo xwin` (MSVC libs from Microsoft) |

The `i686-pc-windows-gnu` and `x86_64-pc-windows-gnu` targets (mingw-w64)
also build and are handy for development, but they lack the hardening
described below, so releases are built for the MSVC targets only.

The ARM64 target is what the `DriverInstallArm64` package ships; the x86
package contains both 32-bit and 64-bit drivers. Install the package whose
architecture matches Windows: the installer refuses an x86 build on x64
Windows and an x64 build on ARM64 Windows.

The minimum supported Rust version is 1.95 (required by eframe/egui 0.38;
at least 1.81 is needed anyway for abort-on-unwind at the FFI boundary). CI
uses Rust 1.100.1.

## Building

```sh
# Windows 32-bit, 64-bit and ARM64 (downloads the MSVC CRT/SDK on first use)
cargo xwin build --workspace --target i686-pc-windows-msvc --release
cargo xwin build --workspace --target x86_64-pc-windows-msvc --release
cargo xwin build --workspace --target aarch64-pc-windows-msvc --release

# Host tests (Linux/macOS run the platform-independent parts)
cargo test --workspace
```

Do not set `RUSTFLAGS` or `CARGO_ENCODED_RUSTFLAGS`: they replace the
hardening flags in `.cargo/config.toml`. For the MSVC targets those flags
link the C runtime statically (no VC++ Redistributable is needed, and the
binaries import no `VCRUNTIME140.dll`/`api-ms-win-crt-*`), enable Control
Flow Guard and set `DependentLoadFlags` to `LOAD_LIBRARY_SEARCH_SYSTEM32` (static
imports resolve from System32 only, on Windows 10 1607 and later). GNU ld
cannot emit CFG tables or `DEPENDENTLOADFLAG`: a GNU build of the GUI or the
tool loads some of its imports (`dwmapi.dll`, `uxtheme.dll`, `USERENV.dll`,
...) from its own folder before any code runs, so never run a GNU build
elevated from a folder other users can write.

The release profile keeps `overflow-checks = true` and `panic = "unwind"`:
an arithmetic overflow becomes a panic that every exported entry point
catches, instead of a silently wrapped length inside `spoolsv.exe`.

Artifacts:

* `target/<target>/release/rongta_mon.dll` - the port monitor
* `target/<target>/release/rongta-tool.exe` - the command-line tool
* `target/<target>/release/rongta-gui.exe` - the graphical tool
* `target/<target>/release/rongta_ui.dll` - the Windows printer-properties plug-in

`rongta_mon.dll` exports only `InitializePrintMonitor2`; `rongta_ui.dll`
exports only `DllGetClassObject` and `DllCanUnloadNow`.

### Releases

CI (`.github/workflows/build.yml`) pins every action to a commit SHA, builds
with `--locked`, and checks every shipped PE: no non-OS runtime DLL imports
and, on every target, CFG plus `DependentLoadFlags` 0x800. Each zip contains a
`SHA256SUMS.txt`; tagged releases also carry a top-level `SHA256SUMS.txt` and
a GitHub build-provenance attestation (`gh attestation verify <zip> -R
OWNER/REPO`). Non-tag artifacts are named `rongta-<12-char sha>-<arch>.zip`.
Binaries are unsigned unless the protected `release-signing` environment
defines the `WINDOWS_SIGNING_PFX_BASE64` secret (base64 PKCS#12, optionally
with `WINDOWS_SIGNING_PFX_PASSWORD` and a `SIGNING_TIMESTAMP_URL` variable).
Then tagged releases are Authenticode-signed and timestamped by a separate
`sign` job that never checks out or builds code, so build scripts,
dependencies and pull-request code never run next to the key. That job
treats the build's packages as untrusted: it accepts only the expected
files (regular files, no links, matching checksums), never extracts them
with `unzip`, keeps the secrets out of every command but the one that
decodes the key, and writes the released zips from a fixed file list. Keep the
secrets in that environment (with required reviewers), not in the repository
secrets. Branch and pull-request artifacts are never signed.

## Using the tool

```text
rongta-tool list                      # connected printers with stable IDs
rongta-tool info                      # details of the selected printer
rongta-tool status                    # paper/cover/error status
rongta-tool test                      # self-test receipt
rongta-tool cut --feed 3               # feed and cut
rongta-tool send --hex "1b 40 0a"      # raw ESC/POS (hex digit pairs only)
rongta-tool ports                     # ports known to the monitor
rongta-tool ports delete "RongtaUSB PORT:ID-5_2a5d1e1_0_2"  # remove an unused port
rongta-tool monitor install --dll rongta_mon.dll   # register the port monitor
rongta-tool monitor uninstall         # unregister and delete System32\rongta_mon.dll
rongta-tool gui                       # start the graphical tool
rongta-tool settings list             # every setting with its value
rongta-tool settings set density 12 --apply
rongta-tool settings export --file rp80.ini
rongta-tool settings import --file rp80.ini
```

Selecting a printer:

* `--port "RongtaUSB PORT:SN-..."` must be the exact (case-sensitive) port
  name that `list` shows.
* `--id` accepts `serial:X`, `instance:Y` or a port token (`SN-X`, `ID-Y`).
* Both options may appear before or after the subcommand, and cannot be
  combined.
* Without either, device and settings commands only run when exactly one
  printer is connected; otherwise they fail and list the candidates. With no
  printer connected, the `settings` commands use `default.ini`.
* When two printers report the same USB serial number (or serials that
  differ only in letter case), both are identified by their USB port
  (`instance:...`, shown by `list`), because a cloned serial must never steer
  one printer's jobs to another.

`--timeout` (1 to 3600000 ms, default 3000) bounds every read and write and
the wait for the device lock: while a spooled job is printing, a device
command waits for it and fails with "busy" after the timeout. `status` exits
non-zero unless the printer gives a valid answer to all four `DLE EOT`
requests. `settings apply` sends configuration only; it never feeds, cuts,
beeps or opens the cash drawer.

Settings live in a per-user INI (`%APPDATA%\Rongta`) and, for ports the
monitor knows, in the per-port registry store edited on the printer's
property page. A registry value wins over your INI when it was changed after
you last saved that printer's settings (or when you never did), so property
page edits are picked up while a user without administrator rights keeps
their own changes. Profiles written by earlier versions are loaded value by
value; values that no longer validate are skipped with a warning. `settings
save/set/import/reset` write the INI and then the changed values to the
registry (administrator rights needed; without them the command exits 1 after
saving the INI). The Wi-Fi key is never written to the registry.

## Installing the printers in Windows

`rongta-tool install` (administrator, run from the unpacked release folder)
copies the GUI, the tool, `rongta_ui.dll` and `rongta_mon.dll` into an
administrator-only `%ProgramFiles%\Rongta`, registers the port monitor,
installs the UniDrv-based Rongta driver and creates one normal Windows print
queue per connected USB printer. Every printer then appears in Settings >
Bluetooth & devices > Printers & scanners, with its settings in the standard
printer property sheets. Re-running `install` is idempotent. If it replaced a
monitor DLL the spooler had loaded, it asks you to restart the Print Spooler.
`rongta-tool queues` lists the queues, `rongta-tool uninstall` removes them,
and `uninstall --monitor` also removes the monitor. See
`docs/windows-integration.md`.

Upgrading from a version before 0.2: those versions named ports
`RongtaUSB PORT:ID-5_2a5d1e1_0_2`; the same printer is now
`ID-5&2a5d1e1&0&2` or `SN-<serial>`. `install` moves an existing queue from
the old port to the new one instead of adding a second queue, keeps the old
port's property-page settings and removes the old port when nothing else
uses it. When `install` asks for a Print Spooler restart (the updated
monitor is not loaded yet), the queue stays on its old port, which keeps
working; restart the spooler and run `install` again to move it. The old
per-user settings files are still read. A leftover port can
be removed with `rongta-tool ports delete <name>`.

Run the installer only from a folder that only administrators can modify:
the elevated program copies its files from the folder it was started from.
Releases are unsigned unless the maintainers configure signing (see
Releases), so check the published `SHA256SUMS.txt` or attestation.

## What was reimplemented

| Original component                | Replacement                | Notes |
|-----------------------------------|----------------------------|-------|
| `ToolUseDll.dll` device layer     | `rongta-usb`               | USB transport, enumeration, identity |
| `PrinterTool.exe` ESC/POS logic   | `rongta-escpos` + `rongta-tool` | Commands, status, test pages |
| `RongtaUSBMon.dll` port monitor   | `rongta-mon`               | All three architectures |
| `RongtaUSBMonUI.dll` add-port UI  | `rongta-tool monitor/ports` | Scriptable instead of a dialog (`ports delete`, XcvData `AddPort`/`DeletePort`) |
| OEM UI DLL (`*UI*.DLL`)           | `rongta-ui`                | Settings page in the normal Windows printer properties |
| `DriverInstall.exe` / `RongTaDriverInstall.exe` | `rongta-driver` + `rongta-tool install` | Port monitor, UniDrv driver and one queue per printer |
| `PrinterTool.exe` GUI             | `rongta-gui` + `rongta-tool` | Native GUI and a scriptable CLI |

Microsoft's `UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL` and the GPD data files
are not Rongta code and are kept as-is; see `docs/design.md` for the reasoning.

## Documentation

* `docs/reverse-engineering.md` - per-binary findings from the decompilation
* `docs/design.md` - Rust architecture and how the multi-printer defect was fixed
* `docs/windows-integration.md` - how the driver, queues and settings are exposed to Windows
