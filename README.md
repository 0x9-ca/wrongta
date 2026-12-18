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
  rongta-mon/       Port monitor DLL (replaces RongtaUSBMon.dll)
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
| Windows x86       | `i686-pc-windows-gnu`        | mingw-w64                        |
| Windows x86_64    | `x86_64-pc-windows-gnu`      | mingw-w64                        |
| Windows ARM64     | `aarch64-pc-windows-msvc`    | `cargo xwin` (MSVC libs from Microsoft) |

The ARM64 target is what the `DriverInstallArm64` package ships; the x86
package contains both 32-bit and 64-bit drivers.

## Building

```sh
# Windows 32-bit and 64-bit
cargo build --workspace --target i686-pc-windows-gnu --release
cargo build --workspace --target x86_64-pc-windows-gnu --release

# Windows ARM64 (downloads the MSVC CRT/SDK on first use)
cargo xwin build --workspace --target aarch64-pc-windows-msvc --release

# Host tests (Linux/macOS run the platform-independent parts)
cargo test --workspace
```

Artifacts:

* `target/<target>/release/rongta_mon.dll` - the port monitor
* `target/<target>/release/rongta-tool.exe` - the command-line tool
* `target/<target>/release/rongta-gui.exe` - the graphical tool
* `target/<target>/release/rongta_ui.dll` - the Windows printer-properties plug-in

## Using the tool

```text
rongta-tool list                      # connected printers with stable IDs
rongta-tool info                      # details of the selected printer
rongta-tool status                    # paper/cover/error status
rongta-tool test                      # self-test receipt
rongta-tool cut --feed 3               # feed and cut
rongta-tool send --hex "1b 40 0a"      # raw ESC/POS
rongta-tool ports                     # ports known to the monitor
rongta-tool monitor install --dll rongta_mon.dll   # register the port monitor
rongta-tool monitor uninstall
rongta-tool gui                       # start the graphical tool
rongta-tool settings list             # every setting with its value
rongta-tool settings set density 12 --apply
rongta-tool settings export --file rp80.ini
rongta-tool settings import --file rp80.ini
```

Every device command accepts `--port "RongtaUSB PORT:SN-..."` or
`--id serial:...` to select one of several identical printers.

## Installing the printers in Windows

`rongta-tool install --dll rongta_mon.dll` (administrator) registers the port
monitor, installs the UniDrv-based Rongta driver and creates one normal
Windows print queue per connected USB printer. Every printer then appears in
Settings > Bluetooth & devices > Printers & scanners, with its settings in the
standard printer property sheets. `rongta-tool queues` lists the queues and
`rongta-tool uninstall` removes them. See `docs/windows-integration.md`.

## What was reimplemented

| Original component                | Replacement                | Notes |
|-----------------------------------|----------------------------|-------|
| `ToolUseDll.dll` device layer     | `rongta-usb`               | USB transport, enumeration, identity |
| `PrinterTool.exe` ESC/POS logic   | `rongta-escpos` + `rongta-tool` | Commands, status, test pages |
| `RongtaUSBMon.dll` port monitor   | `rongta-mon`               | All three architectures |
| `RongtaUSBMonUI.dll` add-port UI  | `rongta-tool monitor/ports` | Scriptable instead of a dialog |
| OEM UI DLL (`*UI*.DLL`)           | `rongta-ui`                | Settings page in the normal Windows printer properties |
| `DriverInstall.exe` / `RongTaDriverInstall.exe` | `rongta-driver` + `rongta-tool install` | Port monitor, UniDrv driver and one queue per printer |
| `PrinterTool.exe` GUI             | `rongta-gui` + `rongta-tool` | Native GUI and a scriptable CLI |

Microsoft's `UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL` and the GPD data files
are not Rongta code and are kept as-is; see `docs/design.md` for the reasoning.

## Documentation

* `docs/reverse-engineering.md` - per-binary findings from the decompilation
* `docs/design.md` - Rust architecture and how the multi-printer defect was fixed
* `docs/windows-integration.md` - how the driver, queues and settings are exposed to Windows
