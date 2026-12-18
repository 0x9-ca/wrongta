# Windows integration

This document describes how the Rust driver stack makes Rongta USB printers
appear in Windows as ordinary printers, and where the vendor-specific settings
live.

## What gets installed

| Component | Installed by | Location |
|-----------|--------------|----------|
| GUI, tool, OEM UI DLL, monitor DLL copy | `install_program_files` | `%ProgramFiles%\Rongta` (owner Administrators, protected DACL: SYSTEM/Administrators full control, Users read/execute) |
| Port monitor | `AddMonitorW` | `%SystemRoot%\System32\rongta_mon.dll` |
| Driver (UniDrv + GPD) | `AddPrinterDriverExW` | Windows driver store, staged from a random admin-only `%ProgramFiles%\Rongta\staging-*` folder that is deleted afterwards |
| Print queues | `AddPrinterW` | one per connected printer, on its own `RongtaUSB PORT:` port |
| Port records | `rongta-monreg` | `HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor\Ports\<port>` (`Identity`, `DevicePath`, `Timeout`) |
| Per-port settings | `rongta-monreg` | `...\Ports\<port>\Settings` (validated, canonical, never secrets) |
| OEM UI plug-in | `AddPrinterDriverExW` | `rongta_ui.dll`, loaded from `RONGTA_*.INI` |

The Microsoft UniDrv files (`UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL`) are
inbox components. They are taken from the `ntprint.inf` driver-store package
(`SetupGetInfDriverStoreLocationW`, then a `DriverStore\FileRepository`
scan), then `spool\drivers\<env>\3`, then System32. All three must come from
one folder and match the native architecture. No Rongta binary from the
vendor package is used.

`%ProgramData%\Rongta`, used by earlier versions, is no longer used. It is
user-writable, so the installer does not delete it (an elevated recursive
delete there could be redirected); remove it by hand. Install also deletes
stored secrets (old plaintext `wifi_key` values) from the port registry, and
the monitor does the same at every spooler start.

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

Queue names are `Rongta <model> (<serial or device token>)`, restricted to
ASCII `[A-Za-z0-9 -_.+#()]` and at most 128 characters. Printers that share a
serial number use their device token. A ` (n)` suffix is added if the name
is taken.

## Settings in the Windows UI

The GPD is generated from the same table as the GUI
(`rongta-settings::SETTING_DEFS`). Every command byte in the GPD is written as
`<XX>`. Printer properties and printing preferences offer:

* Paper Size (sends `GS W` and sets the raster width), print density and
  speed, code page, font, Chinese mode, alignment, inverse, line spacing,
  bold/underline, panel buttons and left margin. These mode settings are
  sent at the start of the document (`DOC_SETUP`).
* Paper Cut: partial or full after each page, at the end of the document, or
  none. The default comes from `auto_cut`/`cut_mode`.
* Feed Lines (0-10): at the end of each page, before the cut.
* Buzzer and Cash drawer: at the end of the document.

Cut, feed, buzzer and drawer are end-of-job *actions*. They are never sent at
document setup and never by "Apply settings" in the GUI/CLI. There is no
separate paper-width feature, because Paper Size controls the width, and
ESC/POS has no italic command.

Because the options send plain ESC/POS commands, no OEM render DLL is needed:
UniDrv rasterizes the page (`GS v 0`, 24-row bands, blank bands skipped with
`ESC J`), and the port monitor forwards the bytes to the printer.

Device-only settings (black mark geometry, heat time, serial/Wi-Fi/Ethernet
parameters, logo slots) are not print-job settings. They are stored per port
in the monitor registry key and edited in the GUI, with `rongta-tool settings
set`, or on the property page. The port monitor exposes them through its
XcvData interface (`PortSettings`, or one setting id at a time; sets need
`SERVER_ACCESS_ADMINISTER`). The Wi-Fi key is a secret and is never stored in
the registry. Send it to the printer with the GUI or the CLI.

### The Rongta property page

`rongta_ui.dll` implements the UniDrv OEM UI interface (`IPrintOemUI`) and
adds a **Rongta** page to the printer property sheet. It is listed in the
generated `RONGTA_*.INI` as `OEMConfigFile1=rongta_ui.dll`, so Unidrv loads it
together with the driver.

* The page lists every setting from the shared table and shows the stored
  value from the monitor registry key.
* It edits only when the queue has exactly one well-formed `RongtaUSB PORT:`
  port registered with the monitor. Pooled queues, foreign ports (`USB001`,
  `LPT1:`, TCP), printer connections (`\\server\queue`) and unregistered
  ports are shown read-only with an explanation.
* Writes need administrator rights; a permission error gets a specific
  message. Values are validated and stored in canonical form.
* The Wi-Fi key row shows "(not stored)" and cannot be edited.
* The GUI and CLI read these values: they are laid over the user's INI when
  a printer is selected, and are applied to the printer by "Apply settings".
  The GUI and CLI write back only changed values. The GUI does not overwrite
  a value that was changed on the page since it was loaded; it asks the user
  to press Load.
* "Open full tool" starts only `%ProgramFiles%\Rongta\rongta-gui.exe`. It
  refuses if the folder or exe is a link or junction, is not owned by
  SYSTEM/Administrators/TrustedInstaller, or can be written by any other
  account.

## Ports

The monitor lists one port per connected printer plus every port recorded in
the registry, so queues keep their port while a printer is unplugged. Port
names are `RongtaUSB PORT:SN-<serial>` when the printer reports a unique
serial, otherwise `RongtaUSB PORT:ID-<USB instance>` (for example
`RongtaUSB PORT:ID-5&2a5d1e1&0&2`). Names are compared exactly. Because
registry keys are case-insensitive, serials that differ only in letter case
are treated as a conflict and use the instance form.

The Windows Add/Configure/Delete Port dialogs are not supported for this
monitor: those `MONITOR2` slots are obsolete and NULL, and no monitor UI DLL
is shipped. Ports appear automatically. Administration goes through
`rongta-tool` (`ports delete <name>` removes a configured port no queue
uses) or XcvData (`AddPort`, `DeletePort`, administrator only).

When a job starts, the monitor finds the printer by its serial, then its USB
instance, then the recorded device path (only if that device still has one
of the port's identities), then by port name (including the name versions
before 0.2 gave it). A port named after a serial (`SN-...`) is only used
with a device that reports that serial: a device in the same USB socket
that reports another serial, or none (for example while its 1284 query
fails), is never used through the socket alone; the job is retried. The monitor holds a
cross-process device lock until the job ends, so the GUI and CLI never
interleave bytes with a print job. They wait for the job, up to their
timeout, and then report "busy". The lock is advisory: if another program
keeps it for two 15 s waits, or it cannot be opened, the job prints without
it. After the job the monitor tells the spooler the job was sent to the
printer (`JOB_CONTROL_SENT_TO_PRINTER`), through the spooler router
(`spoolss.dll`).

Upgrading from a version before 0.2: re-run `rongta-tool install`. A queue on
an old-style port (`ID-5_2a5d1e1_0_2`) is moved to the printer's current port
and the old port is removed when no other queue uses it, so no second queue
is created. The move needs the new port monitor to be running: when
`install` had to replace a loaded `rongta_mon.dll` (it asks for a Print
Spooler restart), or the running monitor does not report the new port, the
queue stays on its old port for now (the new monitor still prints to it)
and `install` warns; restart the Print Spooler and run `install` again to
finish the move.

## Usage

Run an elevated prompt with the `rongta-tool.exe` matching the Windows
architecture (x64 on 64-bit Windows, ARM64 on ARM64 Windows). Mismatched
builds, including x86 under WOW64, are refused. Run it from a folder that
only administrators can modify, such as the unpacked release under
`%ProgramFiles%`:

```text
rongta-tool install              # uses rongta_mon.dll next to the tool
rongta-tool install --dll rongta_mon.dll
rongta-tool queues
rongta-tool uninstall            # remove the queues
rongta-tool uninstall --monitor  # also remove the port monitor
```

* `--dll` is needed only when `rongta_mon.dll` is not next to the tool and
  the monitor is not registered yet.
* Re-running `install` is idempotent: existing queues are kept, and new
  printers get queues.
* If `install` replaces a `rongta_mon.dll` that the spooler has loaded, the
  old file is renamed aside and deleted at the next reboot. The tool then
  asks you to restart the Print Spooler (`net stop spooler && net start
  spooler`, or reboot).
* Remove the queues before removing the monitor. `uninstall --monitor`
  deletes `System32\rongta_mon.dll`, or schedules the deletion for the next
  reboot if the spooler still has it loaded. Removing a monitor that is not
  registered is not an error.
* Ports whose names differ only in letter case get no queue, and `install`
  exits non-zero.

The GUI's Windows page performs the same steps. "Install port monitor" copies
the shipped files to `%ProgramFiles%\Rongta` and registers the DLL from there.
The monitor status is cached and refreshed with the Check button, and
removing all queues asks for confirmation.

## Verification status

* Host tests cover the GPD generator (every command byte, feature
  placement), the settings model, queue naming, the dialog template, the OEM
  UI port policy and page ownership, and the monitor's port resolution and
  XcvData handling.
* The whole workspace cross-compiles and passes clippy for
  `i686-pc-windows-gnu`, `x86_64-pc-windows-gnu` and
  `aarch64-pc-windows-msvc`.
* The Win32 installation, spooler and property-page calls require a real
  Windows machine with a printer. They are not validated in this
  repository's Linux environment. In particular, the raster layout (vertical
  spacing of skipped blank bands) needs a print test on real hardware.
