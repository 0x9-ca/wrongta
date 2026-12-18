# Windows integration

This document describes how the Rust driver stack makes Rongta USB printers
appear in Windows as ordinary printers, and where the vendor-specific settings
live.

## What gets installed

| Component | Installed by | Location |
|-----------|--------------|----------|
| Port monitor | `AddMonitorW` | `%SystemRoot%\System32\rongta_mon.dll` |
| Driver (UniDrv + GPD) | `AddPrinterDriverExW` | Windows driver store |
| Print queues | `AddPrinterW` | one per connected printer |
| Per-port settings | `RegSetValueExW` | `HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor\Ports\<port>\Settings` |
| OEM UI plug-in | `AddPrinterDriverExW` | `rongta_ui.dll`, loaded from `RONGTA_*.INI` |

The Microsoft UniDrv files (`UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL`) are
inbox components and are copied from the running Windows installation. No
Rongta binary from the vendor package is used.

## Driver variants

A UniDrv GPD is generated for each combination of paper width and dot density
found in the vendor tree:

| Driver | Paper | DPI | Printable dots |
|--------|-------|-----|----------------|
| Rongta Receipt 58mm | 58 mm | 203 | 384 |
| Rongta Receipt 76mm | 76 mm | 203 | 512 |
| Rongta Receipt 80mm | 80 mm | 203 | 576 |
| Rongta Receipt 80mm 180dpi | 80 mm | 180 | 512 |

The model is read from the IEEE-1284 ID string (`MDL:`); unknown models use
the 80 mm/203 dpi driver. A queue uses the variant that matches its printer.

## Settings in the Windows UI

The GPD is generated from the same table as the GUI
(`rongta-settings::SETTING_DEFS`). Every setting marked with
`Gpd::PrinterProperty` appears on the printer property sheet and every
`Gpd::DocumentProperty` setting appears in printing preferences. Settings that
have a standard ESC/POS encoding include:

* paper size and paper width,
* print density and speed,
* code page, font and Chinese mode,
* feed lines, cut mode, alignment, inverse and line spacing,
* buzzer, cash drawer and panel buttons,
* left margin.

Because the options send plain ESC/POS commands, no OEM render DLL is needed:
UniDrv rasterizes the page and the port monitor forwards the bytes to the
printer.

Device-only settings (black mark geometry, heat time, serial/Wi-Fi/Ethernet
parameters, logo slots) are not print-job settings. They are stored per port in
the monitor registry key and edited in the GUI or with
`rongta-tool settings set`. The port monitor exposes them through its XcvData
interface (`PortSettings`, or one setting id at a time).

The same values are also available in the normal Windows UI: `rongta_ui.dll`
implements the UniDrv OEM UI interface (`IPrintOemUI`) and adds a **Rongta**
page to the printer property sheet. The page lists every setting from the
shared table, reads the stored value from the monitor registry key and writes
changes back. It is listed in the generated `RONGTA_*.INI` as
`OEMConfigFile1=rongta_ui.dll`, so Unidrv loads it together with the driver.

## Usage

Run an elevated prompt with the `rongta-tool.exe` matching the Windows
architecture (x64 on 64-bit Windows):

```text
rongta-tool install --dll rongta_mon.dll
rongta-tool queues
rongta-tool uninstall            # remove the queues
rongta-tool uninstall --monitor  # also remove the port monitor
```

The first `install` needs `--dll`; later runs can update the driver and create
queues for newly connected printers without it. Restart the Print Spooler
service after installing or removing the monitor so the DLL is loaded or
released.

## Verification status

The GPD generator, settings model, queue naming, dialog template and the
setting list of the OEM UI page are covered by host tests, and the whole
workspace cross-compiles for `i686-pc-windows-gnu`, `x86_64-pc-windows-gnu` and
`aarch64-pc-windows-msvc`. The Win32 installation and property-page calls
require a real Windows machine with a printer and are not validated in this
repository's Linux environment.
