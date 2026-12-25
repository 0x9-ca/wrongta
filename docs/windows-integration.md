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
reuse an existing backup folder and keeps the backup if the add fails. The
design document describes
[how changed files are restored](design.md#restoring-shared-files).

Only one installation or removal can run at a time. A second one changes
nothing and says that another is running.

The installer selects each Microsoft UniDrv file (`UNIDRV.DLL`,
`UNIDRVUI.DLL`, `UNIRES.DLL` and `STDNAMES.GPD`) separately. It prefers a
verified Microsoft copy in `spool\drivers\<env>\3`. Otherwise it selects the
highest available verified version from the `ntprint.inf` driver store and
System32. The DLLs must match the native architecture. No Rongta binary from
the vendor package is used.

## Driver variants

The installer generates a UniDrv GPD for each paper width and dot density
needed by the connected printers it handles. If there are none, it installs
all four variants. The impact printers RP76, RP76II and RP76III get no driver
and no queue, because the drivers send commands for thermal printers. Use
Rongta's driver for them.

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
then its `MFG:` field, case-insensitively. An exact model name comes first,
then the longest alias contained in the field and not followed by a digit. The
RP332 has no entry of its own. It reports `80Series2`, an alias of the RP80,
and gets the 80 mm/203 dpi driver. An unknown model gets the same driver, and
`install` prints a warning. `wrongta-tool driver models` lists the models and
variants, and `wrongta-tool driver gpd --paper 80 --dpi 203` prints a
generated GPD.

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
  and sets the raster width), code page, font, Chinese mode, alignment,
  inverse, panel buttons and left margin. (Bold and underline are not options:
  the GPD only defines the `CmdBoldOn/Off` and `CmdUnderlineOn/Off`
  device-font commands, which UniDrv sends for device-font text.) These mode
  settings are sent at the start of every document (`DOC_SETUP`). Every
  variant offers all three paper sizes (58, 76 and 80 mm), whatever the
  printer's head width.
* Every paper size is 26182 dots long, which is 3.28 m at 203 dpi and 3.69 m
  at 180 dpi. Longer output continues on a new page.
* Orientation: portrait or landscape.
* Paper Source: only "Automatic". Windows cannot create a queue for a driver
  without this feature.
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
property page save device settings in the user's profile. Black mark, paper
save, print width mode, Ethernet address, Ethernet MAC address and the sound
and light alarm are six groups that the printer stores itself. Each has an
Apply button in the GUI, and `wrongta-tool settings send-group GROUP` sends one
from the command line. Both show the values, the exact bytes and a warning and
then ask. The groups go out over USB only, never through a queue or the network.

`settings set --apply` rejects any setting or value it cannot send before
saving or sending anything. This includes actions, unsupported settings,
settings stored only in the profile and single settings of a group, for which it
names `send-group`.

Density, speed, heat, page mode, the TCP port and Wi-Fi are not supported
on the RP332 and never sent. The user's INI profile stores the Wi-Fi key
in plain text.

Tests on an RP332 confirmed that paper save and print width mode each
affected the printed output even after `ESC @`. For each setting, the
restore command worked in the same job.

### Stored logos

The profile setting `logo_slot` selects the slot for "Print stored logo".
To change the images on the selected printer, open "Logo / firmware" in the
printer settings and use "Upload to printer" or "Clear all logos" under "Stored
logos", or run `wrongta-tool logos upload` and `logos clear`. Clearing writes one
blank image measuring 8 by 8 dots.

Uploading or clearing replaces every stored logo, including logos saved by
other programs. Wrongta cannot read them back to save a copy first. Rongta
recommends at most 10 writes per day, counting both uploads and clears.

Both send `ESC @` and `FS q` in one write. `ESC @` discards text that another
program left in the printer without a line feed, and it resets the print
modes, so a receipt that is printing at that moment can be affected. If an
upload is interrupted, switch the printer off and on before anything is
printed. The design document has the
[reasons, limits and test results](design.md#stored-logos).

The PNG copies in the settings folder show the last upload that Wrongta
completed and saved. For example, `logos/<printer>/01-of-03.png` holds
the first of three logos. The printer may hold different logos if a
later upload or clear did not finish or if another program changed
them. A successful clear also deletes the saved copies on this PC.

### The Rongta property page

`wrongta_ui.dll` implements the UniDrv OEM UI interface (`IPrintOemUI`) and
adds a **Rongta** page to the printer property sheet. It is listed in the
generated `WRONGTA_*.INI` (only with `install --ui-plugin`) as
`OEMConfigFile1=wrongta_ui.dll`, so Unidrv loads it together with the driver.

* The page omits queue settings and actions. When the page is editable,
  it directs users to the **Windows queue settings** tab in the Wrongta
  Printer Tool. It loads the printer's profile, falling back to the user's
  default profile and then to built-in defaults. It validates changes and
  saves them in the user's printer profile.
* A local queue on a single Windows USB port is editable when exactly one
  connected Rongta printer matches that port. The page also accepts a
  single valid legacy `RongtaUSB PORT:` name. For pooled queues, remote
  connections and unresolved ports the page gives the reason and shows no
  settings, because defaults would look like the printer's settings.
* If the connected printer's USB ID is not allowed yet, the page names the
  command that allows it. It also says when the printer did not answer its ID
  request, because its settings can then be under another name.
* The Wi-Fi key row shows "(not stored)" and cannot be edited. Neither can
  settings the RP332 has no working command for.
* "Set" stores a typed value. OK and Apply store it as well and keep the
  property sheet open if the value is invalid.
* A profile that could not be read whole cannot be changed from this page.
* "Open full tool" starts only `%ProgramFiles%\Wrongta\wrongta-gui.exe`.
  The page refuses to launch the program if the folder or executable is a
  link or junction, or if any account outside SYSTEM, Administrators and
  TrustedInstaller owns either item or has write access to it. It passes the
  printer's port name, so the GUI opens with this printer selected. An installed
  GUI of v0.4.0 opens without a selection.

## Ports

Queues use the USB ports Windows assigns to printers, such as `USB001` and
`USB003`. The design document explains
[why Wrongta removed its port monitor](design.md#printing-through-windows-usb-ports).

`wrongta-tool ports` lists connected printers, their Windows USB ports and
the queues using those ports. Use the exact Wrongta port name shown in the
list with `--port`. Windows queue matching ignores letter case.

If Windows cannot distinguish printers by USB serial number, their queues
follow the USB sockets. Keep each printer in its assigned socket.

Before a direct command, the GUI and CLI check the local queues that print to
the printer:

* A job that is printing, or whose state is unclear, blocks everything, also
  the status query, because a single extra byte could damage the receipt.
* A waiting, held or stopped job blocks every command. The status query is
  still possible if a printer fault stopped the job or if Windows only holds
  it, so you can check for missing paper.
* Finished jobs, paused jobs and paused queues block nothing.
* The message names the port, the queues and the cause if Windows reports one.
  Windows does not always notice missing paper or an open cover, so check both
  if the printer has stopped.
* If a printed document stays in the queue because it is kept after printing,
  remove it there.

The [design document](design.md#concurrency-the-device-lock) has the exact
rules and the results of a test without paper. Windows printing does not take
Wrongta's device lock, so a job that starts or resumes after the check can
overlap with a command.

A program can also hand its data to the queue as a document of its own
(`wrongta-tool text ... --queue "Front counter"`). Windows then prints one
document after the other, and none of these checks is needed. Nothing can be
read from the printer this way. The GUI shows the waiting documents of a printer
under **Windows printers > Waiting documents**, where one of them can be
cancelled, paused, resumed or printed again, and `wrongta-tool jobs` does the
same. Windows decides whether a user may do that with a document of another user.

## Upgrading from v0.4.0

Close the GUI and run `wrongta-tool install` from the new package. It replaces
the program files and keeps the queues with their settings. The drivers stay as
well, because the generated GPDs are the same as in v0.4.0. Profiles are used
as they are. This upgrade has not been tested on Windows yet.

`install` also keeps the driver of an older published version when the
generated driver has changed since then. The queues keep working, and a warning
says that the changes are not active. To get the new driver, remove the queues
that use the old one and the driver itself, then run `install` again. The
design document explains [which drivers are
kept](design.md#installed-drivers) and [what a changed driver
costs](design.md#changing-a-generated-driver).

## Upgrading from v0.3.0 and earlier

Run `wrongta-tool install` with the printers connected to the same USB
sockets. Before checking the drivers, `install` offers to move queues
when both standard input and standard output are terminals. For each
connected printer without a queue on its USB port, `install` asks whether
to move a compatible Rongta queue there if the spooler lists the port.
It offers only queues that use the printer's driver variant and a single USB
port that Windows cannot match to any connected printer.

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
another version stops the installation. If the deletion fails, `install`
names the location in a warning and continues.

After the driver step succeeds, `install` removes the
`HKLM\SOFTWARE\wrongta\Ports` key, which only development builds after v0.3.0
used. The records of published versions are under the old monitor's registry
key, which `install` leaves in place. The removal uses the 64-bit registry
view, refuses links and preserves the parent key. If removal fails,
installation continues with a warning. Wrongta no longer writes port records.
It neither reads nor writes the legacy `ToolPath` value.

Versions up to v0.3.0 used other names:

| Up to v0.3.0 | Now | What to do |
|--------------|-----|------------|
| `rongta-gui.exe`, `rongta-tool.exe` in `%ProgramFiles%\Rongta` | `wrongta-gui.exe`, `wrongta-tool.exe` in `%ProgramFiles%\Wrongta` | Change scripts and shortcuts, then delete the old folder. |
| Profiles in `%APPDATA%\Rongta` | `%APPDATA%\Wrongta` | Wrongta does not read the old folder. Each user can copy the `.ini` files to the new one. The file names stay the same. The old files can contain the Wi-Fi key in plain text, so delete them afterwards. |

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

The manifest of the GUI and the CLI asks for no more rights than the caller
has (`asInvoker`), so Windows does not prompt for elevation.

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

The [README](../README.md) covers the other commands.

* `install` copies the program files to `%ProgramFiles%\Wrongta`, installs
  the drivers and sets up queues for connected printers. It handles USB ID
  `0FE6:811E` automatically. Use `install --include-id VID:PID` to allow
  another known receipt printer ID for this and future runs. The allowed IDs are
  in the value `IncludeUsbIds` of `HKLM\SOFTWARE\wrongta`. If the value has the
  wrong type or is too long, or if other accounts can change the key, it is not
  used and `usb-ids add` changes nothing. An administrator then has to delete it
  and allow the IDs again.
* `install` needs administrator rights and checks for them before it does
  anything (exit status 5). It ends with 0 when every connected, supported printer
  has a queue, or when no printer is connected and the drivers were added. It ends
  with 1 after any error, when supported printers are connected and no queue was
  created, and after it has set `IgnoreHWSerNum`.
* `install --non-interactive` answers every question with no, also in a terminal.
  `--expect-printers N` fails when fewer than N printers have a queue at the end.
  What was installed stays.
* If the tool offers to set `IgnoreHWSerNum` and you agree, it sets the
  flag for that USB ID and revision and stops before installing drivers
  or queues. Unplug and reconnect the printers, then run `install` again.
* If Windows has yet to assign a USB port, check that the printer uses
  "USB Printing Support" in Device Manager and run `install` again.
  Repeat `install` after connecting another printer.
* On a repeated run, `install` keeps an installed driver when its registration
  and files match the ones this version would install, or when it is an
  unchanged driver of an [older published
  version](design.md#installed-drivers). It then goes on to the queues. If a
  driver differs in any other way, `install` stops after copying the program
  files and before installing any drivers or creating any queues. The error
  names each difference and the queues that use the driver. Use Print
  Management or `printui /s /t2` to remove that driver before retrying.
  Windows may require you to remove the queues that use it first.
  `wrongta-tool uninstall` leaves the drivers installed.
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

* `uninstall` removes only queues whose driver is a "Rongta Receipt ..." driver.
  It lists them and asks first, or needs `--yes` where it cannot ask. If a
  removal fails, it tries the other queues and ends with an error.
* It cancels no print job. Windows removes a queue with jobs only when they
  are gone, and `uninstall` reports such a queue as not finished. Queues that
  Remote Desktop brings from another PC are left alone.
* `uninstall --monitor` then performs the same cleanup as `monitor uninstall`,
  also when the removal of a queue has failed.
  Windows can return `ERROR_PRINT_MONITOR_IN_USE` if any queue still uses
  the old monitor, including a queue with another driver.
* Both commands remove the registration only if the DLL name matches
  `rongta_mon.dll`. If another DLL is registered, they leave it registered,
  attempt to delete `System32\rongta_mon.dll` and report an error.
  They also delete that file after successful removal or if the registration
  is absent. If the file is in use, they schedule deletion at the next reboot.
* Uninstalling leaves the drivers, `%ProgramFiles%\Wrongta`, per-user
  `%APPDATA%\Wrongta` profiles and any `IgnoreHWSerNum` flag in place.

Run the GUI elevated to manage queues under **Windows printers > Driver and
queues**.

* "Install driver + create queues" does the same as `install`, but asks nothing.
  It stops when the connected printers have changed since the last refresh. It
  explains problems with serial numbers and leaves the Windows flag unchanged.
* "List queues" shows the Rongta queues. "Remove all Rongta queues" asks
  for confirmation.
* The page mentions the old port monitor only when one is registered. Use the CLI
  to remove it.
* In `--demo` mode these controls still act on the real Windows system.

## Verification status

v0.4.0 was tested successfully on Windows 11 26H2 (x64) with two Rongta RP332
printers connected by USB at the same time:

* The driver installed, each printer got one queue on its own Windows USB port
  and both queues printed. A repeated `install` kept the driver and the queues.
* The GUI saved the Windows queue settings for the current user and
  for every user, and the cash drawer and panel button settings.
* The paper save and print width mode groups worked and could be undone.
* The status query (`DLE EOT` 1 through 4) reported "online" with paper loaded
  and "offline, paper out" after the roll was removed, with the queue empty.
  With the cover open, `DLE EOT 1` reported "offline".
* Stored logos uploaded, printed and cleared, both in the GUI and with the
  `ESC @` that uploads and clears send first. See
  [design.md](design.md#stored-logos) for the sizes and the exact results.

The README lists [what has not been tested
yet](../README.md#not-tested-yet). In the Windows integration this is mainly
the x86 and ARM64 packages, moving a queue to another USB port, the Rongta
property page and its GUI launch, the device lock across sessions, and exact
raster spacing, cut order and paper sizes. Installing over v0.4.0, keeping an
older published driver, restoring shared driver files and the lock against two
installations at once have not been tried on a PC with a printer either. The
same is true for everything that the GUI and the CLI gained after v0.4.0, such as
RAW documents through a queue, the list of waiting documents and restoring queue
settings from a file.

The design document says [what CI checks](design.md#continuous-integration)
and [what the tests cover](design.md#testing). No test installs a driver or
creates a queue.

## Queue settings

Wrongta keeps these 11 settings in the Windows queue and omits them from the
user's INI profile. Scripts can rely on the names of the options and on what
they send ([why](design.md#settings-rongta-settings)).

* Document settings (paper cut, feed after print, buzzer, code page, font, Chinese mode, left margin, alignment, inverse) are part of the queue's print ticket. Each user can have their own (GetPrinter level 9, kept in the user's registry), and the queue has a default for every user (GetPrinter level 8). A user's own settings win over the default for that user's jobs.
* The GUI has a tab for them, "Windows queue settings", next to the tabs of the saved settings under **Settings > Printer settings**. "Show and edit" picks the scope: "Your own settings" or "Default for every user". The drop-downs show the values of that scope, and a change is counted against them. "Save for me" changes your own. "Save for every user (administrator)" changes the queue default through `wrongta-tool queue-settings QUEUE --set ... --all-users`, started as administrator.
  The GUI launches only `%ProgramFiles%\Wrongta\wrongta-tool.exe` after
  the folder and executable pass the same checks as "Open full tool".
* Cash drawer and panel buttons are printer properties of the queue, the same for every user. They are read and written through the PrintManagement provider (`MSFT_PrinterProperty`, the class behind Get-PrinterProperty and Set-PrinterProperty) and never through the registry. Changing them needs the Manage Printers right, so they can be changed only in the "Default for every user" view. Values are V0 (off) and V1 (on).
* Every write is read back by the GUI itself from the scope it wrote (the default for every user after an administrator save). A value that did not take is reported, and the outcome stays under the buttons until the next save. When the elevated wrongta-tool fails, the message gives the exact command to run in an administrator window to see the reason.
* `wrongta-tool queue-settings QUEUE` lists your own settings (or the default when you have none, as its heading says). `wrongta-tool queue-settings QUEUE --all-users` lists the default for every user and needs no administrator rights. Both list the printer properties and the options. `--export` writes the settings of a queue to a file, and `--import` takes them from one, from a backup too. An import writes only the differences and changes nothing when the queue lacks one of the options.
