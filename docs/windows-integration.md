# Windows integration

This document describes how the Rust driver stack makes Rongta USB printers
appear in Windows as ordinary printers, and where the vendor-specific settings
live. The README covers the same install, upgrade and uninstall steps in
short form (it is the only document in the release zip).

## What gets installed

| Component | Installed by | Location |
|-----------|--------------|----------|
| GUI, tool, OEM UI DLL | `install_program_files` | `%ProgramFiles%\Wrongta` (owner Administrators, protected DACL: SYSTEM/Administrators full control, Users and ALL APPLICATION PACKAGES read/execute) |
| Driver (UniDrv + GPD) | `AddPrinterDriverW` | The installer stages files in `spool\drivers\<env>` and Windows installs them in `<env>\3`. The installer deletes only files it wrote that remain unchanged. |
| Print queues | `install` | The installer keeps an existing Rongta queue on the printer's USB port, moves a compatible queue there with confirmation, or creates one with `AddPrinterW`. |
| Settings | the GUI, the tool and the OEM UI page | each user's INI files in `%APPDATA%\Wrongta` |
| OEM UI plug-in | `AddPrinterDriverW` (only with `install --ui-plugin`) | UniDrv loads `wrongta_ui.dll` as specified in `WRONGTA_*.INI`. |

Before adding a driver, the installer backs up the existing version-3 files
that the driver names in
`%ProgramFiles%\Wrongta\driver-backup-<pid>-<nanoseconds>`. It refuses to
reuse an existing backup folder and keeps the backup if the add fails.
If the installer stops the Print Spooler to restore driver files in use,
it always tries to restart the service, even if the stop times out or
the restore fails.

The installer selects each Microsoft UniDrv file (`UNIDRV.DLL`,
`UNIDRVUI.DLL`, `UNIRES.DLL` and `STDNAMES.GPD`) separately. It prefers a
verified Microsoft copy in `spool\drivers\<env>\3`. Otherwise it selects the
highest available verified version from the `ntprint.inf` driver store and
System32. The DLLs must match the native architecture. No Rongta binary from
the vendor package is used.

## Driver variants

The installer generates a UniDrv GPD for each paper width and dot density
needed by the connected printers it handles. If there are none, it installs
all four variants.

Each GPD starts with `*Include: "StdNames.gpd"`, and the driver registers
Microsoft's `STDNAMES.GPD` as a dependent file. Without the
include, Windows cannot build the queue's print capabilities:
`Get-PrintConfiguration` and `PTGetPrintCapabilities` fail with 0x80004005,
and apps that ask for them (WPF and XPS printing, the modern print dialog)
may fail too.

| Driver | Paper | DPI | Printable dots |
|--------|-------|-----|----------------|
| Rongta Receipt 58mm | 58 mm | 203 | 384 |
| Rongta Receipt 76mm | 76 mm | 203 | 512 |
| Rongta Receipt 80mm | 80 mm | 203 | 576 |
| Rongta Receipt 80mm 180dpi | 80 mm | 180 | 512 |

The model is matched from the IEEE-1284 ID string, first its `MDL:` field and
then its `MFG:` field, case-insensitively, by the exact model name or an alias
contained in the field and not followed by a digit (e.g. `rp8`). If no model
matches, the queue uses the 80 mm/203 dpi driver.
`wrongta-tool driver models` lists the models and variants, and `wrongta-tool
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
  and sets the raster width), code page, font,
  Chinese mode, alignment, inverse, panel buttons and left
  margin. (Bold and underline are not options: the GPD only defines the
  `CmdBoldOn/Off` and `CmdUnderlineOn/Off` device-font commands, which
  UniDrv sends for device-font text.) These mode settings are sent at the start of every
  document (`DOC_SETUP`). Every variant offers all three paper sizes (58, 76
  and 80 mm), whatever the printer's head width.
* Paper Cut: "Partial cut after each page" or "Full cut after each page"
  (`PAGE_FINISH`), "Partial cut at end of document" (`DOC_FINISH`),
  or "Do not cut" (sends nothing). The default comes from the
  built-in `auto_cut`/`cut_mode` defaults.
* Feed after print (none, or 1 to 30 mm, default 11 mm): an exact feed with
  `ESC J` at the end of every page, before the cut, also when the cut is at
  the end of the document or off.
* Buzzer and Cash drawer: at the end of the document, after the
  end-of-document cut.

Cut, feed, buzzer and drawer are end-of-job *actions*. They are never sent at
document setup, by "Send now (lasts until the next job)" in the GUI or by
`wrongta-tool settings apply`. There is no separate paper-width feature,
because Paper Size controls the width, and ESC/POS has no italic command.

Because the options send plain ESC/POS commands, no OEM render DLL is needed:
UniDrv rasterizes the page (`GS v 0`, 24-row bands, blank bands skipped with
`ESC J`), and Windows sends the data through the printer's USB port.

### Two separate stores

Windows keeps print settings in the queue. The GUI, `wrongta-tool settings`
and the optional **Rongta** page share the current user's INI profiles in
`%APPDATA%\Wrongta`.

* Queues are created with no initial DEVMODE, and the GPDs are generated
  from the built-in defaults plus the paper width.
* Each Windows job starts with `ESC @` and sends the queue's mode settings
  at `DOC_SETUP`. This can reset changes sent directly to the printer.

The GUI's "Send now (lasts until the next job)" button and
`wrongta-tool settings apply` send only the ESC/POS mode settings in the
profile. They omit `ESC @` and all queue settings. For a queue mode,
`wrongta-tool settings set <id> <value> --apply` sends the profile's mode
settings followed by that one mode. It does not save the queue value.
To change how Windows jobs print, change the queue's printing preferences.

### Device-only settings

Device-only settings (black mark, paper save, print width mode,
serial/Ethernet parameters, alarm, logo slot, auto reprint) are not
print-job settings. The GUI, `wrongta-tool settings set` and the optional
property page save device settings in the user's profile. The GUI has
separate Apply buttons for black mark, paper save, print width mode,
Ethernet address, Ethernet MAC address and the sound and light alarm.

`settings set --apply` rejects any setting or value it cannot send before
saving or sending anything. This includes actions, unsupported settings,
settings stored only in the profile and individual settings in configuration
groups. Check all values in the group first, then use its Apply button
in the GUI, which shows the exact bytes and a warning before sending
anything.

Density, speed, heat, page mode, the TCP port and Wi-Fi are not supported
on the RP332 and never sent. The user's INI profile stores the Wi-Fi key
in plain text.

Tests on an RP332 confirmed that paper save and print width mode each
affected the printed output even after `ESC @`. For each setting, the
restore command worked in the same job.

### Stored logos

The profile setting `logo_slot` selects the slot for "Print stored logo".
To change the images on the selected printer, open "Logo / firmware" in
Settings and use "Upload to printer" or "Clear all logos" under "Stored
logos". Clearing writes one blank image measuring 8 by 8 dots.

Uploading or clearing replaces every stored logo, including logos saved by
other programs. Wrongta cannot read them back to save a copy first. Rongta
recommends at most 10 writes per day, counting both uploads and clears.

Wrongta sends an upload or clear command only after the printer reports
that it is online. If either operation is interrupted, switch the printer
off and on before anything is printed because it may still be waiting for
image data. This risk is inferred from the data length specified by the
`FS q` image dimensions, and such a wait has not been observed.

Wrongta accepts up to 64 logos, matching Rongta's own tool. Rongta's
manual specifies a maximum width of 576 dots for 80 mm paper. Rongta's
RP80 command set limits height to 288 units of eight dots each (2,304
dots). Because the RP332's logo memory capacity is untested, Wrongta
limits the total image data to 65,536 bytes, including padding.

The PNG copies in the settings folder show the last upload that Wrongta
completed and saved. For example, `logos/<printer>/01-of-03.png` holds
the first of three logos. The printer may hold different logos if a
later upload or clear did not finish or if another program changed
them. A successful clear also deletes the saved copies on this PC.

### The Rongta property page

`wrongta_ui.dll` implements the UniDrv OEM UI interface (`IPrintOemUI`) and
adds a **Rongta** page to the printer property sheet. It is listed in the
generated `WRONGTA_*.INI` (only with `install --ui-plugin`) as `OEMConfigFile1=wrongta_ui.dll`, so Unidrv loads it
together with the driver.

* The page omits queue settings and actions. When the page is editable,
  it directs users to the **Windows queue settings** tab in the Wrongta
  Printer Tool. It loads the printer's profile, falling back to the user's
  default profile and then to built-in defaults. It validates changes and
  saves them in the user's printer profile.
* A local queue on a single Windows USB port is editable when exactly one
  connected Rongta printer matches that port. The page also accepts a
  single valid legacy `RongtaUSB PORT:` name. Pooled queues, remote
  connections and queues with unresolved ports are read-only.
* The Wi-Fi key row shows "(not stored)" and cannot be edited.
* "Open full tool" starts only `%ProgramFiles%\Wrongta\wrongta-gui.exe`.
  The page refuses to launch the program if the folder or executable is a
  link or junction, or if any account outside SYSTEM, Administrators and
  TrustedInstaller owns either item or has write access to it.

## Ports

Queues use the USB ports Windows assigns to printers, such as `USB001` and
`USB003`. The design document explains
[why Wrongta removed its port monitor](design.md#printing-through-windows-usb-ports).

`wrongta-tool ports` lists connected printers, their Windows USB ports and
the queues using those ports. Use the exact Wrongta port name shown in the
list with `--port`. Windows queue matching ignores letter case.

If Windows cannot distinguish printers by USB serial number, their queues
follow the USB sockets. Keep each printer in its assigned socket.

Before opening a printer directly, the GUI and CLI check local queues on
its USB port. Wrongta decides once per queue. A printing flag,
an unknown status flag or any other active state blocks all direct access
because even a status query could insert bytes into print data.
Otherwise, finished jobs, paused jobs and jobs in paused queues allow
direct access. A job marked as deleted, printed or complete counts as
finished unless it is spooling or restarting. Windows can mark a job as
retained while it is still printing, so a job marked only as retained
blocks both commands and status queries in an unpaused queue. If such a
job remains in the queue after it has printed, remove it to restore
access. Wrongta ignores the retained flag when other flags are set.

If the printer option "Hold mismatched documents" is on, Windows holds
a job whose settings do not match the printer. A held job alone allows
a real-time status query, as does a job stopped by a printer fault. A
spooling or restarting job counts as stopped if Windows reports a
fault for it. Windows can skip a held job and start the next one.

A waiting job (status exactly `0`) blocks the query even behind a held
job unless a printer fault has stopped an earlier job that Windows
does not hold. In a queue with one port, this exception lets you check
whether the printer has run out of paper while later jobs wait. In a
queue with several ports, any waiting job blocks the query because
Windows can send it to this port.
Any held, stopped, waiting or active job blocks all other commands.

Wrongta does not query the printer while a job has the printing flag
set. Windows may have sent only part of the job, so a query could
corrupt it. Without a query, Wrongta cannot read the paper status from
the printer and can identify an out-of-paper condition only if Windows
reports it for the job. The rule for stopped jobs applies only after
Windows clears the printing flag.

In an RP332 test with the paper out and more jobs waiting, Windows kept
the printing flag set on the first job for the full 150 seconds of
observation and reported no fault for the job or printer. Wrongta refused
the status query, and the slips printed intact after the paper was
replaced.

If a queue blocks access and Windows is not printing normally in that
queue, the message lists each cause Windows reports for the stopped job.
The printer may be out of paper or offline, user action may be needed, a
printer error may have occurred, or the printer driver may be unable to
print the job. If Windows reports no such cause, the busy message gives
the port, queue and job count. Because Windows does not always report
these problems, the busy message also advises users to check the paper,
cover and power if the printer has stopped and to remove any printed
document that remains in the queue. For a queue with several ports, the
message names the queue because the stopped job can belong to another
port.

If the spooler is unreachable, Wrongta treats the port as idle only when
Windows confirms that the Print Spooler service has stopped. Windows
printing does not take Wrongta's device lock, so a job that starts or
resumes after the check can overlap with a command.

## Upgrading from v0.3.0 and earlier

Run `wrongta-tool install` with the printers connected to the same USB
sockets. Before checking the drivers, `install` offers to move queues
when both standard input and standard output are terminals. For each
connected printer without a queue on its USB port, `install` asks whether
to move a compatible Rongta queue there if the spooler lists the port.
It offers only queues that use the printer's driver variant and a single USB port
that Windows cannot match to any connected printer.

Accept the default answer of no if the queue's own printer is only
switched off or unplugged, because moving the queue would redirect its
jobs to another printer. To confirm a move, enter `y` or `yes`.

Without a terminal, `install` moves no queues. With or without a terminal,
it warns about each remaining unmatched queue because its printer may be
off or Windows may have assigned it another port.

Confirmed moves remain in effect if the driver check fails. The driver
from an earlier version differs from the current one, so `install` names
it and stops before creating queues. Windows requires the removal of all
queues that use a driver before the driver can be removed, so note their
names, sharing options and settings first. Remove those queues, then
remove the drivers named in the error using Print Management or
`printui /s /t2`.

Run `install` again to create new queues for connected printers. The
installer keeps any remaining Rongta queues on Windows USB ports or
legacy `RongtaUSB PORT:` ports.

Versions before v0.3.0 could store a Wi-Fi key in plain text below the old
monitor's registry key, which every user of the PC can read. `install` deletes
only that value, because the vendor's driver uses the same key. It does so
before the driver step, so the value is deleted even when a driver from
another version stops the installation. If the deletion fails, `install` names the location in
a warning and continues.

After the driver step succeeds, `install` removes the
`HKLM\SOFTWARE\wrongta\Ports` key, which only development builds after v0.3.0
used. The records of published versions are under the old monitor's registry
key, which `install` leaves in place. The removal uses the 64-bit registry view, refuses
links and preserves the parent key. If removal fails, installation continues with a warning. Wrongta
no longer writes port records. It neither reads nor writes the legacy
`ToolPath` value.

The `%ProgramData%\Rongta` folder used by Wrongta v0.2.0 and earlier is
no longer in use. The installer leaves it in place because users can
write to it. You can delete the folder by hand.

Installation leaves any existing "RongtaUSB Printer Monitor" registration
in place. Run `wrongta-tool monitor status` to check which DLL is registered.
Once no queue uses the old monitor, run `wrongta-tool monitor uninstall`
to remove an earlier Wrongta registration without removing the new queues.
If the vendor's driver registered a different DLL, use the vendor's
uninstaller.

## Usage

Neither the GUI nor the CLI has an application manifest, so Windows does
not automatically prompt for elevation.

Run an elevated prompt with the `wrongta-tool.exe` matching the Windows
architecture (x64 on 64-bit Intel/AMD Windows, ARM64 on ARM64 Windows, x86 on
32-bit Windows). Run it from a folder that only administrators can
modify, such as the unpacked release under `%ProgramFiles%`.

```text
wrongta-tool install
wrongta-tool queues
wrongta-tool ports
wrongta-tool monitor status
wrongta-tool monitor uninstall
wrongta-tool uninstall
wrongta-tool uninstall --monitor
```

* `install` copies the program files to `%ProgramFiles%\Wrongta`, installs
  the drivers and sets up queues for connected printers. It handles USB ID
  `0FE6:811E` automatically. Use `install --include-id VID:PID` to allow
  another known receipt printer ID for this and future runs.
* If the tool offers to set `IgnoreHWSerNum` and you agree, it sets the
  flag for that USB ID and revision and stops before installing drivers
  or queues. Unplug and reconnect the printers, then run `install` again.
* If Windows has yet to assign a USB port, check that the printer uses
  "USB Printing Support" in Device Manager and run `install` again.
  Repeat `install` after connecting another printer.
* On a repeated run, `install` keeps an installed driver when its
  registration and files match the ones this version would install, and goes
  on to the queues. If a driver differs, `install` stops after copying the
  program files and before installing any drivers or creating any queues.
  The error names each difference. Use Print Management or `printui /s /t2`
  to remove that driver before retrying. Windows may require you to remove
  the queues that use it first. `wrongta-tool uninstall` leaves the drivers
  installed.
* The CLI skips printers whose Wrongta port names differ only in letter
  case and reports an installation error.
* If a program file is in use during replacement, the installer renames
  the old copy to `<name>.<pid>-<ns>.old` and requests deletion at the
  next reboot. A running program uses the old copy until restarted.
* `queues`, `ports` and `monitor status` work unelevated. Installation and
  monitor removal require a native build. A mismatched build warns on
  `monitor status` and can remove queues with `uninstall --monitor` before
  failing at the monitor step.

Uninstalling:

* `uninstall` asks for no confirmation and removes only queues whose driver
  is a "Rongta Receipt ..." driver. If any removal fails, it stops before the
  `--monitor` step.
* `uninstall --monitor` then performs the same cleanup as `monitor uninstall`.
  Windows can return `ERROR_PRINT_MONITOR_IN_USE` if any queue still uses
  the old monitor, including a queue with another driver.
* Both commands remove the registration only if the DLL name matches
  `rongta_mon.dll`. If another DLL is registered, they leave it registered,
  attempt to delete `System32\rongta_mon.dll` and report an error.
  They also delete that file after successful removal or if the registration
  is absent. If the file is in use, they schedule deletion at the next reboot.
* Uninstalling leaves the drivers, `%ProgramFiles%\Wrongta`, per-user
  `%APPDATA%\Wrongta` profiles and any `IgnoreHWSerNum` flag in place.

Run the GUI elevated to manage queues on the **Windows printers** tab.

* "Install driver + create queues" copies the program files, installs
  the drivers and uses the printer list from the last refresh.
* "List queues" shows the Rongta queues. "Remove all Rongta queues" asks
  for confirmation.
* "Check" refreshes the status of the old Wrongta monitor. Use the CLI
  to remove it.
* In `--demo` mode these controls still act on the real Windows system.

## Verification status

Tests on Windows 11 26H2 (x64) with two Rongta RP332 printers connected by
USB covered driver installation, creation of one queue per printer on its
Windows USB port and printing through those queues. The tests also covered
the settings app, saving Windows queue settings for the current user and
for every user, and saving the cash drawer and panel button settings.
The paper save and print width mode groups were also tested.

In a GUI test on Windows 11 26H2 (x64), a USB RP332 accepted two logos
(200 x 96 and 200 x 128 dots) in one `FS q` command via "Upload to
printer". With "Print stored logo", both images printed complete and
upright from slots 1 and 2. The RP332 stored and printed the second
logo unchanged even though its data contained byte sequences matching
ESC/POS real-time commands for drawer pulse, buffer clear, recovery,
status and power-off.

After Wrongta restarted, the list showed both logos again. "Clear all
logos" emptied the list and deleted the saved copies. "Print stored logo"
then printed no logo. With the cover open, the GUI refused an upload
and reported that the printer was not ready and nothing was sent.

Interrupted uploads and larger logos remain untested.

With the RP332 queue empty, the status query (`DLE EOT` 1
through 4) reported "online" with paper loaded and "offline, paper out"
after the roll was removed. With the cover open, `DLE EOT 1` reported
"offline". Replies to requests 2 through 4 with the cover open and
replies for other states, such as an error, remain unverified.

CI runs the host tests on Linux, builds the x86, x64 and ARM64 packages
and tests the removal of the old `Ports` key and of old Wi-Fi keys against
the real registry on an elevated Windows runner. The x86 and ARM64 packages have been built and
have never been run.

Moving a queue to another USB port has not been verified on hardware.
The following items also remain unverified.

* The IEEE-1284 ID IOCTL (`0x220034`) and its response format, overlapped
  I/O, cancellation, partial writes, the device lock across sessions and
  its DACL.
* The Rongta property page and its GUI launch,
  UniDrv raster band spacing, per-page feed and cut order, and paper sizes.
* Whether paper save and print width mode persist after power-off.
* Whether the other configuration groups work on the printer.

## Queue settings

Wrongta keeps these 11 settings in the Windows queue and omits them from the user's INI profile.

* Document settings (paper cut, feed after print, buzzer, code page, font, Chinese mode, left margin, alignment, inverse) are part of the queue's print ticket. Each user can have their own (GetPrinter level 9, kept in the user's registry), and the queue has a default for every user (GetPrinter level 8). A user's own settings win over the default for that user's jobs.
* The GUI's Settings page has a tab of its own for them, "Windows queue settings", next to the tabs of the saved settings. "Show and edit" picks the scope: "Your own settings" or "Default for every user". The drop-downs show the values of that scope, and a change is counted against them. "Save for me" changes your own. "Save for every user (administrator)" changes the queue default through `wrongta-tool queue-settings QUEUE --set ... --all-users`, started as administrator.
  The GUI launches only `%ProgramFiles%\Wrongta\wrongta-tool.exe` after
  the folder and executable pass the same checks as "Open full tool".
* Cash drawer and panel buttons are printer properties of the queue, the same for every user. They are read and written through the PrintManagement provider (`MSFT_PrinterProperty`, the class behind Get-PrinterProperty and Set-PrinterProperty) and never through the registry. Changing them needs the Manage Printers right, so they can be changed only in the "Default for every user" view. Values are V0 (off) and V1 (on).
* Every write is read back by the GUI itself from the scope it wrote (the default for every user after an administrator save). A value that did not take is reported, and the outcome stays under the buttons until the next save. When the elevated wrongta-tool fails, the message gives the exact command to run in an administrator window to see the reason.
* `wrongta-tool queue-settings QUEUE` lists your own settings (or the default when you have none, as its heading says). `wrongta-tool queue-settings QUEUE --all-users` lists the default for every user and needs no administrator rights. Both list the printer properties and the options.
