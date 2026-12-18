# Windows integration

This document describes how the Rust driver stack makes Rongta USB printers
appear in Windows as ordinary printers, and where the vendor-specific settings
live. The README covers the same install, upgrade and uninstall steps in
short form (it is the only document in the release zip).

## What gets installed

| Component | Installed by | Location |
|-----------|--------------|----------|
| GUI, tool, OEM UI DLL, monitor DLL copy | `install_program_files` | `%ProgramFiles%\Rongta` (owner Administrators, protected DACL: SYSTEM/Administrators full control, Users and ALL APPLICATION PACKAGES read/execute) |
| `ToolPath` | `install_program_files` | `HKLM\...\Monitors\RongtaUSB Printer Monitor\ToolPath` = `%ProgramFiles%\Rongta\rongta-gui.exe`. Written when `rongta-gui.exe` was copied into `%ProgramFiles%\Rongta` by this install, or was already there and none ships next to the installer; nothing in this project reads it |
| Port monitor | `AddMonitorW` | `%SystemRoot%\System32\rongta_mon.dll` (owner Administrators) |
| Driver (UniDrv + GPD) | `AddPrinterDriverExW` | Windows driver directory, as four drivers "Rongta Receipt 58mm/76mm/80mm/80mm 180dpi". Staged from an admin-only `%ProgramFiles%\Rongta\staging-<pid>-<nanoseconds>` folder that is deleted afterwards (left behind with a warning if the delete fails) |
| Print queues | `AddPrinterW` | one per printer connected at install time, on its own `RongtaUSB PORT:` port |
| Port records | `rongta-monreg` | `HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor\Ports\<port>` (`Identity`, `DevicePath`, `Timeout`) |
| Per-port settings | `rongta-monreg` | `...\Ports\<port>\Settings` (validated, canonical, never secrets) |
| OEM UI plug-in | `AddPrinterDriverExW` | `rongta_ui.dll`, loaded from `RONGTA_*.INI` |

The staging folder name is predictable, not random. It is safe because
creating it fails if it already exists, and only administrators can create
folders in `%ProgramFiles%\Rongta`.

The Microsoft UniDrv files (`UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL`) are
inbox components. They are taken from the `ntprint.inf` driver-store package
(`SetupGetInfDriverStoreLocationW`, then a `DriverStore\FileRepository`
scan), then `spool\drivers\<env>\3`, then System32. All three must come from
one folder and match the native architecture. No Rongta binary from the
vendor package is used.

`%ProgramData%\Rongta`, used by v0.2.0 and earlier, is no longer used. Those
versions staged GPDs and UniDrv copies in `%ProgramData%\Rongta\driver` and
copied `rongta-gui.exe` to `%ProgramData%\Rongta`, with `ToolPath` pointing
there. Nothing in this version references the folder, and it is safe to
delete. It is user-writable, so the installer does not delete it (an elevated
recursive delete there could be redirected); remove it by hand. Until an
install finds `rongta-gui.exe` in `%ProgramFiles%\Rongta` (copied by that
run, or already there and none shipped next to the installer), `ToolPath`
keeps pointing at the user-writable copy (nothing in this project starts it from there). Install
also deletes stored secrets (old plaintext `wifi_key` values) from the port
registry, and the monitor does the same at every spooler start.

## Driver variants

A UniDrv GPD is generated for each combination of paper width and dot density
found in the vendor tree:

| Driver | Paper | DPI | Printable dots |
|--------|-------|-----|----------------|
| Rongta Receipt 58mm | 58 mm | 203 | 384 |
| Rongta Receipt 76mm | 76 mm | 203 | 512 |
| Rongta Receipt 80mm | 80 mm | 203 | 576 |
| Rongta Receipt 80mm 180dpi | 80 mm | 180 | 512 |

The model is matched from the IEEE-1284 ID string, first its `MDL:` field and
then its `MFG:` field, case-insensitively, by the exact model name or an alias
contained in the field and not followed by a digit (e.g. `rp8`); anything else uses the 80 mm/203 dpi driver. A queue uses the variant that matches its printer.
`rongta-tool driver models` lists the models and variants, and `rongta-tool
driver gpd --paper 80 --dpi 203` prints a generated GPD.

Queue names are `Rongta <model> (<serial or device token>)`, restricted to
ASCII letters, digits, space and `- _ . + # ( )` (as a character class,
`[A-Za-z0-9 _.+#()-]`) and at most 128 characters. Printers that share a
serial number use their device token. A ` (n)` suffix is added if the name
is taken.

## Settings in the Windows UI

The GPD is generated from the same table as the GUI
(`rongta-settings::SETTING_DEFS`). Every command byte in the GPD is written as
`<XX>`. Printer properties and printing preferences offer:

* Paper Size (sends `GS W` with the dot count for the variant's resolution
  and sets the raster width), print density and speed, code page, font,
  Chinese mode, alignment, inverse, line spacing, panel buttons and left
  margin. (Bold and underline are not options: the GPD only defines the
  `CmdBoldOn/Off` and `CmdUnderlineOn/Off` device-font commands, which
  UniDrv sends for device-font text.) These mode settings are sent at the start of every
  document (`DOC_SETUP`). Every variant offers all three paper sizes (58, 76
  and 80 mm), whatever the printer's head width.
* Paper Cut: "Partial cut after each page" or "Full cut after each page"
  (`PAGE_FINISH`), "Partial cut at end of document" (there is no full cut
  at the end; `DOC_FINISH`), or "Do not cut" (sends nothing). The default comes from the
  built-in `auto_cut`/`cut_mode` defaults.
* Feed Lines (0-10): at the end of every page, before the cut, also when the
  cut is at the end of the document or off.
* Buzzer and Cash drawer: at the end of the document, after the
  end-of-document cut.

Cut, feed, buzzer and drawer are end-of-job *actions*. They are never sent at
document setup and never by "Apply settings" in the GUI/CLI. There is no
separate paper-width feature, because Paper Size controls the width, and
ESC/POS has no italic command.

Because the options send plain ESC/POS commands, no OEM render DLL is needed:
UniDrv rasterizes the page (`GS v 0`, 24-row bands, blank bands skipped with
`ESC J`), and the port monitor forwards the bytes to the printer.

### Two separate stores

The queue's print settings above and the Rongta per-port settings (the
**Rongta** page, `rongta-tool settings`, the GUI) are separate:

* Queues are created with no initial DEVMODE, and the GPDs are generated
  from the built-in defaults plus the paper width. A queue's defaults
  therefore never come from a user's profile or the port's values.
* Every Windows print job sends the queue's mode settings at `DOC_SETUP`. A
  density set on the Rongta page or with `rongta-tool settings set density
  12 --apply` lasts on the printer only until the next Windows job.
* The port monitor never sends the per-port values; it only exposes them
  through XcvData.

To change how Windows jobs print, change the queue's printing preferences.

### Device-only settings

Device-only settings (black mark geometry, heat time, serial/Wi-Fi/Ethernet
parameters, logo slot, paper save, auto reprint, print mode) are not
print-job settings. They are stored per port in the monitor registry key and
edited in the GUI, with `rongta-tool settings set`, or on the property page.
The port monitor exposes them through its XcvData interface (`PortSettings`,
or one setting id at a time; sets need `SERVER_ACCESS_ADMINISTER`).
**This version has no ESC/POS encoding for them, so neither the GUI nor the
CLI can send them to the printer**: they are stored only. The Wi-Fi key is a
secret and is never stored in the registry; it is kept only in the user's
own INI profile, in plain text.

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
* Writes go straight to the registry (not through XcvData), so they are
  protected by the ACL the `Ports\<port>` keys inherit from the spooler's
  `Monitors` key: only an elevated administrator can write. Under UAC an
  administrator's unelevated process (the usual case when printer
  properties are opened from Settings or Control Panel) gets the permission
  error too; open the printer properties elevated (for example through
  "Change Properties" or `printui` from an elevated prompt). A permission
  error gets a specific message. This has not been verified on Windows. Values are validated and stored in canonical form.
* The Wi-Fi key row shows "(not stored)" and cannot be edited.
* The GUI and CLI read these values: they are laid over the user's INI when
  a printer is selected (see "How a profile is loaded" in the README for the
  `.lastsync` rules). The GUI and CLI write back only changed values: the
  CLI on `settings save/set/import/reset`, the GUI on Save **and** after a
  successful "Apply to printer". The GUI does not overwrite a value that was
  changed on the page since it was loaded; it asks the user to press Load.
* "Open full tool" starts only `%ProgramFiles%\Rongta\rongta-gui.exe`. It
  refuses if the folder or exe is a link or junction, is not owned by
  SYSTEM/Administrators/TrustedInstaller, or can be written by any other
  account. `ToolPath` is not used.

## Ports

The monitor lists one port per connected printer plus every port recorded in
the registry, so queues keep their port while a printer is unplugged. Port
names are `RongtaUSB PORT:SN-<serial>` when the printer reports a unique
serial, otherwise `RongtaUSB PORT:ID-<USB instance>` (for example
`RongtaUSB PORT:ID-5&2a5d1e1&0&2`).

Which devices get a port: every `usbprint` device whose VID/PID is in the
table inherited from the original driver (`rongta-usb::usb_ids`). That table
includes some IDs of other brands (for example `04B8:0202`, `0A5F:00DC`), so
such a device also gets a RongtaUSB port, and `install` creates a Rongta
queue for it.

Name comparison:

* Exact (case-sensitive): `--port` in the CLI, port-name lookups in the
  GUI/CLI application layer, and the monitor's port-name match when
  resolving a device.
* Case-insensitive: registry lookups (stored ports, their settings, `ports
  delete`, the property page's "registered" check), `EnumPorts`
  de-duplication, recognising v0.2.0-style names, matching queues to ports
  during install, and checking whether the spooler lists a port. XcvData
  `AddPort` of a name that differs only in case from a stored port gives
  `ERROR_ALREADY_EXISTS`.

Because registry keys are case-insensitive, serials that differ only in
letter case are treated as a conflict and use the instance form. That check
only sees printers connected at the same time: a printer reporting serial
`AB12` connected while `SN-ab12` is only a stored record gets port `SN-AB12`,
which opens the same registry key, and `install` then overwrites that
record's identity.

The Windows Add/Configure/Delete Port dialogs are not supported for this
monitor: those `MONITOR2` slots are obsolete and NULL, and no monitor UI DLL
is shipped (the client asks the monitor for its UI DLL through XcvData
`MonitorUI`, which gives `ERROR_INVALID_PARAMETER`). What the dialogs then
show has not been observed on Windows. Ports appear automatically. Instead:

* No command adds a port. Ports for printers that are not connected exist
  only if `install` recorded them. XcvData `AddPort` (administrator) works,
  but needs a custom client.
* `rongta-tool ports delete <name>` removes a recorded port and its settings.
  It refuses while a queue uses the port and edits the registry directly, so
  the spooler may keep listing the port until it restarts. XcvData
  `DeletePort` (administrator) deletes the port **even while queues use it**.
* XcvData sets (`DevicePath`, `Identity`, `Timeout`, `PortSettings`, single
  settings) create the port's key if it does not exist yet.
* To move a queue to another port, use the Ports tab of the printer's
  properties.

When a job starts, the monitor finds the printer by its serial, then its USB
instance, then the recorded device path (only if that device still has one
of the port's identities), then by port name (including the name v0.2.0 and
earlier gave it). A port named after a serial (`SN-...`) is only used with a
device that reports that serial: a device in the same USB socket that reports
another serial, or none (for example while its 1284 query fails), is never
used through the socket alone, and `StartDocPort` fails so that the spooler
retries (the retry behaviour has not been observed on Windows). An `ID-`
port has no serial to check: it prints to whatever known printer is in that
USB socket, including a different unit.

The monitor holds a cross-process device lock until the job ends, so the GUI
and CLI never interleave bytes with a print job. They wait for the job, up to
their timeout, and then report "busy". The lock is advisory:

* If another program holds it, `StartDocPort` waits 15 s and fails with
  `ERROR_BUSY`; the second consecutive 15 s timeout on the same port handle
  prints the job without the lock. While the lock stays held, every later job
  on that handle waits 15 s once and then prints unlocked. The count is reset
  when the lock is taken, and also when the spooler opens the port again
  (`OpenPort`); if the spooler reopened the port between retries, a job
  would keep failing with `ERROR_BUSY`. Each wait blocks a spooler thread.
* If the lock cannot be opened at all (access denied, the name taken by
  another object type), the job prints without it at once.
* The GUI and CLI do not fall back: while someone holds or squats the lock
  they fail with "busy" or "cannot lock".

After the job the monitor tells the spooler the job was sent to the printer
(`JOB_CONTROL_SENT_TO_PRINTER`), through the spooler router (`spoolss.dll`).

## Upgrading from v0.2.0 and earlier

Re-run `rongta-tool install` with the printers connected in the same USB
sockets. A Rongta queue on an old-style port (`ID-5_2a5d1e1_0_2`) is moved to
the printer's current port and the old port is removed when no other queue
uses it, so no second queue is created. Limits:

* Only connected printers are matched, through their current USB instance. A
  queue whose printer is unplugged, or now in another socket, is not moved
  and keeps an old port that no device matches; the moved printer gets a
  second queue.
* The move needs the new port monitor to be running. When `install` had to
  replace a loaded `rongta_mon.dll` (it asks for a Print Spooler restart), or
  the running monitor does not report the new port, the queue stays on its
  old port for now (the new monitor still prints to it) and `install` warns.
* New printers can get no queue in that state too: the queue would be
  created on a port the running (old) monitor does not report, which is
  expected to fail.

In both cases restart the Print Spooler and run `install` again. Then delete
`%ProgramData%\Rongta` (see above).

## Usage

Run an elevated prompt with the `rongta-tool.exe` matching the Windows
architecture (x64 on 64-bit Intel/AMD Windows, ARM64 on ARM64 Windows, x86 on
32-bit Windows). Neither program has a manifest, so Windows does not prompt
for elevation by itself. Run it from a folder that only administrators can
modify, such as the unpacked release under `%ProgramFiles%`. Remove the
vendor's Rongta driver first: its monitor has the same name,
"RongtaUSB Printer Monitor", and while it is registered `install` leaves it
in place (see the README).

```text
rongta-tool install              # uses rongta_mon.dll next to the tool
rongta-tool install --dll rongta_mon.dll
rongta-tool queues
rongta-tool uninstall            # remove the queues
rongta-tool uninstall --monitor  # also remove the port monitor
```

* `install` copies the program files to `%ProgramFiles%\Rongta`, but
  registers the monitor from the `rongta_mon.dll` next to the tool or from
  `--dll`, which it copies into System32. `--dll` is needed only when
  `rongta_mon.dll` is not next to the tool and the monitor is not registered
  yet. The file is loaded by the spooler as SYSTEM and checked only for its
  architecture, so it must come from an administrator-only folder.
* Without administrator rights, `install` reports errors for the
  program-files copy, the System32 copy, the monitor and the driver, and
  creates no queue. `queues`, `ports` and `monitor status` work unelevated.
* Architecture check: `install`, `monitor install/uninstall` and the GUI's
  install buttons refuse a mismatched build (including x86 under WOW64 and
  x64 on ARM64). `uninstall` and `queues` do not check, so a mismatched
  `uninstall --monitor` removes the queues and is then refused at the monitor
  step; `ports delete` does not check either, and `monitor status` only
  prints a warning.
* Queues are created only for printers connected at install time; with none
  connected, `install` succeeds without creating a queue. Run it again after
  connecting another printer.
* Re-running `install` keeps existing Rongta queues and adds queues for new
  printers. For every connected printer it also rewrites the port record
  (`Identity`, `DevicePath`, `Timeout` reset to 3000 ms) and the port's
  settings from the user's profile merged with the stored values, except
  for a printer whose old queue's move to its new port is postponed until a
  spooler restart: its port record and settings are left unchanged until
  the next `install` run.
* If `install` replaces a file that is in use, the old file is renamed to
  `<name>.<pid>-<ns>.old` and its deletion is scheduled for the next reboot.
  If scheduling fails, the `.old` file stays (for the System32 monitor DLL
  without a warning). For `rongta_mon.dll` the tool then asks you to restart
  the Print Spooler (`net stop spooler && net start spooler`, or reboot); it
  asks whenever a registered monitor's DLL changed. A running
  `rongta-gui.exe`/`rongta-tool.exe` in `%ProgramFiles%\Rongta` is replaced
  the same way (with a warning) and keeps running the old version until
  restarted.
* Ports whose names differ only in letter case get no queue, and `install`
  exits non-zero.

Uninstalling:

* `uninstall` asks for no confirmation and removes only queues whose driver
  is a "Rongta Receipt ..." driver. If any removal fails, it stops before the
  `--monitor` step.
* Remove every queue that prints to a `RongtaUSB PORT:` port before removing
  the monitor, whatever its driver (a Generic/Text queue an administrator
  pointed at the port, vendor queues), and let pending jobs drain: Windows
  only marks a queue with jobs for deletion. Otherwise `uninstall --monitor`
  fails with `ERROR_PRINT_MONITOR_IN_USE` ("remove the Rongta queues first")
  even though it has just removed the Rongta queues.
* `uninstall --monitor` deletes `System32\rongta_mon.dll`, or schedules the
  deletion for the next reboot if the spooler still has it loaded. Removing a
  monitor that is not registered is not an error.
* Left behind: the four "Rongta Receipt ..." drivers (no code calls
  `DeletePrinterDriver`; remove them in Print Management or `printui /s /t2`),
  `%ProgramFiles%\Rongta`, the monitor's registry key with `ToolPath`, port
  records and Rongta-page settings (whether the spooler deletes it on
  `DeleteMonitor` has not been verified), per-user `%APPDATA%\Rongta`
  profiles, and any `*.old` files. Delete them by hand if needed.

The GUI's Windows page (run the GUI elevated) offers the same building
blocks, with these differences:

* "Install port monitor" copies the shipped files to `%ProgramFiles%\Rongta`
  and registers the DLL from there. It is the only button that installs or
  updates the monitor: press it first, also after an upgrade.
* "Install driver + create queues" requires an already registered monitor
  (otherwise it records "the Rongta port monitor is not installed" and still
  installs the drivers and tries the queues), uses the printer list from the
  last Refresh, and does not skip ports that differ only in letter case.
* There is no monitor removal. Removing all queues asks for confirmation.
* The monitor status is cached and refreshed with the Check button.
* In `--demo` mode the page still acts on the real system: it creates real
  queues and port records for the simulated printers.

## Verification status

* Host tests cover the GPD generator (every command byte, feature
  placement), the settings model, queue naming, the dialog template, the OEM
  UI port policy and page ownership, and the monitor's port resolution and
  XcvData handling.
* CI builds the whole workspace for the release targets
  `i686-pc-windows-msvc`, `x86_64-pc-windows-msvc` and
  `aarch64-pc-windows-msvc` with `cargo xwin`, and runs the host tests. The
  `*-windows-gnu` targets also build but are for development only. CI runs no
  clippy; `cargo clippy --workspace --locked --target <target>` is a manual
  step.
* Nothing has been run on a Windows machine with a printer. Not verified:
  the 1284 ID IOCTL (`0x220034`) and its response format; overlapped I/O,
  cancellation and partial writes; the device lock across sessions and its
  DACL; the monitor as loaded by `spoolsv.exe` (including the x86 calling
  convention), `SetJob` through `spoolss.dll` and the spooler's retries after
  `ERROR_BUSY`/`ERROR_DEVICE_NOT_CONNECTED`; `AddMonitorW`,
  `AddPrinterDriverExW`, UniDrv file discovery and queue migration; the
  property page and its GUI launch; `DLE EOT` answers from Rongta firmware;
  and the GPD on a real UniDrv (raster band spacing, per-page feed/cut order,
  paper sizes).
