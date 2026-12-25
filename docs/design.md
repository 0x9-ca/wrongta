# Design

## Goals

1. Implement the Rongta printer driver and settings tools in Rust for
   Windows on x86, x64 and ARM64.
2. Support multiple identical USB printers with a separate queue for each.
3. Use Microsoft's UniDrv and the USB printing components supplied with Windows.

This document describes v0.4.0. References to v0.2.0 and earlier cover
releases through the `v0.2.0` tag.

## Why no custom kernel driver is needed

Windows already exposes the USB printer interface through `usbprint.sys`.
The GUI and CLI open it from user mode with `CreateFileW` for direct
commands. Windows handles queued printing through UniDrv and its USB ports.

## Crate map

```
rongta-usb       device enumeration, identity, overlapped I/O, device lock
rongta-escpos    ESC/POS encoding and status decoding
rongta-settings  settings table, ESC/POS encoding, INI persistence, GPD model
rongta-app       application state shared by the front ends (backend trait)
rongta-monreg    legacy monitor names, validators and USB ID opt-in store
rongta-driver    UniDrv GPD generation and Windows driver/queue installation
rongta-ui        OEM UI plug-in for Windows properties -> wrongta_ui.dll
rongta-tool      CLI + driver/queue management       -> wrongta-tool.exe
rongta-gui       egui desktop application            -> wrongta-gui.exe
```

Wrongta removed the `rongta-mon` crate in v0.4.0. `rongta-monreg` retains
the name `RongtaUSB Printer Monitor` and the DLL name `rongta_mon.dll`
so the tool can recognise and remove an old registration.

`wrongta_ui.dll` exports only `DllGetClassObject` and `DllCanUnloadNow`.

## Stable device identity (`rongta-usb`)

The original code addressed printers by VID/PID, then took the first matching
device interface path. The replacement computes an identity per device:

1. Serial field (`SN`, `SERN`, `SERIALNUMBER` or `SERIAL NUMBER`)
   of the IEEE-1284 device ID, queried from `usbprint.sys` with
   `IOCTL_USBPRINT_GET_1284_ID` = `0x00220034`
   (`CTL_CODE(FILE_DEVICE_UNKNOWN, USBPRINT_IOCTL_INDEX + 13,
   METHOD_BUFFERED, FILE_ANY_ACCESS)` in `usbprint.h`). Identity:
   `DeviceId::Serial("...")`.
2. Fallback: the USB instance path from the device interface path
   (`\\?\usb#vid_0dd4&pid_0285#5&2a5d1e1&0&2#{...}` -> `5&2a5d1e1&0&2`).
   Identity: `DeviceId::Instance("...")`.

The 1284 query:

* opens the device overlapped with access 0 and issues the IOCTL with a
  1.5 s bound (cancel and reap on timeout), retrying once;
* strips the response's 2-byte big-endian length prefix. Both conventions
  (length including or excluding the prefix) are accepted: the declared
  length is counted from after the prefix and clamped to the bytes
  returned. When the length includes the prefix and the device returned more
  bytes than that, up to 2 bytes after the ID's end are therefore read too;
  NULs and control characters among them are stripped, but other bytes can
  end up in the last field. Similar to CUPS (which byte-swaps when the
  length exceeds its buffer or is below 14), a big-endian length larger than
  the whole response is re-read as little-endian; only when neither fits and
  the buffer starts like `KEY:` is it taken to have no prefix;
* takes values literally (IEEE 1284 defines no hex encoding), removes all
  control characters including NUL, and caps each field at 256 characters;
* caches successful replies by normalised interface path and
  `DEVPKEY_Device_LastArrivalDate`. Each process reuses a cached reply
  without querying the device again while the arrival time matches.
  Enumeration prunes paths that have disappeared. Without a valid FILETIME,
  every enumeration queries the device and a failed query can change the
  identity to Instance.

An uncached device that does not answer can add about 3 s to enumeration.
The CLI enumerates printers for selection and the GUI uses its last Refresh.
Both enumerate again after opening the device to check its identity.

`usb_ids::is_handled` limits enumeration to the RP332 (`0FE6:811E`) and
other IDs from `KNOWN_USB_PRINTER_IDS` that an administrator has allowed.
The table includes devices from other brands, so allowing an ID also
enables direct commands and queue creation for those devices.

Wrongta uses `RongtaUSB PORT:SN-<token>` or `RongtaUSB PORT:ID-<token>`
for printer selection and profile names. Windows assigns the USB port
used by the queue independently (see [Ports](windows-integration.md#ports)).

* A value made only of `[A-Za-z0-9-_.&]` and within the bound (serial 64,
  instance 128 characters) is used unchanged. Instance port names therefore
  keep `&`: `RongtaUSB PORT:ID-5&2a5d1e1&0&2`.
* Any other value has the offending characters replaced by `_`, is
  truncated, and gets `~` plus the 16 hex digits of the FNV-1a-64 hash of the
  raw value. A value that already has that shape (`<token chars>~<16
  lowercase hex>`) is kept unchanged, so the mapping is idempotent but not
  strictly injective: a raw serial that is literally `A_~<hash of "A:">`
  gets the same token as the serial `A:`. Values without `~` collide only if
  their hashes do. Tokens never contain `\`, `,`, `:`, whitespace or control
  characters.
* Identity matching and the CLI's `--port` selector are case-sensitive.
  The installer compares queue ports and legacy names case-insensitively.

If connected printers have the same serial token after ASCII case folding,
`enumerate()` flags each with `serial_conflict` and uses its Instance
identity. This also covers collisions after sanitising. The check covers
only connected printers.

## I/O

The GUI and CLI use `Connection` for direct USB commands. It opens the
device with `FILE_FLAG_OVERLAPPED` and resets a manual-reset event before
each request. The wait timeout is clamped to `[1 ms, INFINITE - 1]`.
On timeout the helper calls `CancelIoEx`. It reaps each pending request
with `GetOverlappedResult(bWait = TRUE)` and waits for completion before
returning so the kernel can safely finish using the buffers and stack
`OVERLAPPED`. This final wait can extend beyond the timeout.

A single `write` or `read` returns the count if any bytes transferred,
even on error. `write_all_counted` retries short writes and returns the
total byte count together with the first error or a successful result.

## Concurrency: the device lock

The GUI and CLI use `DeviceLock` to serialise direct operations on the
same device because `usbprint.sys` allows concurrent opens. The mutex
name is `Global\RongtaUSB-Device-<hash>`, where the hash is the 16-digit
hexadecimal FNV-1a-64 hash of the normalised interface path.

The DACL `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;IU)(A;;0x00100001;;;AU)`
allows non-elevated front ends to open the mutex with `SYNCHRONIZE |
MUTEX_MODIFY_STATE`. A helper thread owns the mutex so any thread can drop
the guard. `WAIT_ABANDONED` counts as acquisition and `Duration::ZERO`
requests a single attempt without waiting.

The GUI and CLI wait up to their I/O timeout for the lock. They report
"busy" on timeout or "cannot lock" on other errors and abandon the operation.

Windows' USB port monitor does not take this lock. After acquiring it,
`UsbBackend` calls `rongta_app::spooler::check_idle` before opening the
device. For a known USB port, the check examines jobs in every local
queue that uses the port and decides once per queue.

* A job with the printing flag or any unknown status flag blocks both
  commands and status queries. If Windows still marks a stopped job as
  printing, even a status query could insert bytes into the job's raster
  data.
* In the absence of those flags, finished jobs, paused jobs and jobs in
  paused queues allow direct access. A job marked as deleted, printed or
  complete counts as finished unless it is spooling or restarting.
  Windows can mark a job as retained while it is still printing, so a
  job marked only as retained blocks both commands and status queries in
  an unpaused queue. If such a job remains in the queue after it has
  printed, remove it to restore access. Wrongta ignores the retained
  flag when other flags are set. Jobs in any other active state always
  block access.
* If the printer option "Hold mismatched documents" is on, Windows holds
  a job whose settings do not match the printer. A held job alone allows
  a status query, as does a job stopped by a printer fault. A spooling or
  restarting job counts as stopped if Windows reports a fault for it.
  Windows can skip a held job and start the next one.
* A waiting job (status exactly `0`) blocks the query even behind a held
  job unless a printer fault has stopped an earlier job that Windows
  does not hold. In a queue with one port, this exception lets users
  check whether the printer has run out of paper while later jobs wait.
  In a queue with several ports, any waiting job blocks the query
  because Windows can send it to this port.
  Any held, stopped, waiting or active job blocks all other commands.
* If queue enumeration reports that the RPC server is unavailable and
  Windows confirms that the Print Spooler has stopped, the check treats
  the port as idle. Other failures to read queues or jobs block access.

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
queue, the refusal message lists each cause Windows reports for the
stopped job, even if its printing flag remains set. The printer may be
out of paper or offline, user action may be needed, a printer error may
have occurred, or the printer driver may be unable to print the job.
When Windows reports no such cause, the busy message gives the queue
name and job count. Because Windows does not always report these
problems, the busy message also advises users to check the paper, cover
and power if the printer has stopped and to remove any printed document
that remains in the queue. For a queue with several ports, the message
names the queue because the stopped job can belong to another port.

A job that starts or resumes after the check can still interleave with a
command.

## Printing through Windows' USB ports

Windows loads a port monitor into the Print Spooler as SYSTEM, so a fault
in the monitor can stop printing for the whole PC. Windows' own USB port
monitor already provides the ports that queues need, such as `USB001` and
`USB003`. Wrongta uses these ports with its generated GPD and Microsoft's
UniDrv. Installation registers no port monitor.

* `rongta-usb` reads `Port Number` and `Base Name` from the USB printer
  interface's `Device Parameters` key with `SetupDiOpenDeviceInterfaceRegKey`
  and sets `UsbPrinter::usb_port`. The optional Rongta property page
  enumerates USB devices to find the printer on the queue's port.
  Installation writes no settings records or `UsbPort` value.
* `wrongta-tool usb-ids add` and `install --include-id` persist additional
  USB IDs in `IncludeUsbIds` (REG_MULTI_SZ) under `HKLM\SOFTWARE\wrongta`
  in the 64-bit view. A new key grants full access to SYSTEM and
  Administrators and read access to Users and ALL APPLICATION PACKAGES.
  Wrongta accepts the list only when ownership and write access are
  limited to SYSTEM, Administrators and TrustedInstaller.
* Without a unique USB serial number, a queue can follow the USB socket.
  `serials::check_serials` checks for missing or shared serials only on
  the RP332. When all connected units have the same known revision, the
  CLI can offer to set `IgnoreHWSerNum` (REG_BINARY 01 under
  `HKLM\SYSTEM\CurrentControlSet\Control\usbflags\<vvvvpppprrrr>`).
  On confirmation it sets the flag and exits so the user can reconnect
  the printers or restart Windows and run `install` again.
  After the installation attempt, the CLI offers an identification receipt
  for each queue on an affected port and asks before printing each one.

Two RP332 printers connected at the same time each got their own USB port
and queue, and both queues printed on Windows 11 26H2 (x64). Several details
remain unverified on hardware. These include whether USB ports follow
printers with distinct serials across reconnections and restarts, how
socket-based instances behave when printers move and when
Windows applies `IgnoreHWSerNum`. The forms of `pDLLName` and port values
across Windows versions also remain unverified, as does whether
`UNIDRVUI.DLL` loads `wrongta_ui.dll` inside `spoolsv.exe` for some calls.

## Settings (`rongta-settings`)

The original configuration dialogs pushed commands through `ToolUseDll`. The
settings are now one data table (`SETTING_DEFS`) with a type, range, default,
GPD exposure and ESC/POS encoder per entry. The same table drives:

* the GUI widgets and the INI file,
* the ESC/POS stream sent by "Send now (lasts until the next job)" and
  `settings apply`,
* the GPD features installed into Windows,
* the profile settings shown on the Rongta property page.

Rules:

* **Stored-only settings** (`Apply::Stored`) have no encoder in the
  configuration stream. "Print stored logo" uses `logo_slot` separately
  to select the image for `FS p n 0`. The GPD derives its cut option from
  the built-in defaults. Changing `auto_cut` in a profile has no effect on
  the queue.
* **Configuration groups** (`Apply::Config`, `ConfigGroup`: black mark,
  paper save, print width mode, Ethernet, MAC, alarm) use the frames of
  Rongta's PrinterTool (`rongta_escpos::rp332`). They are sent only by an
  explicit Apply of the whole group, every frame is built and checked before
  the first write, and no frame may start with `1F 77`. Paper save and
  print width mode are confirmed on the RP332 (`ConfigGroup::confirmed`).
  Persistence after power-off is untested.
* **Unsupported settings** (`Apply::Unsupported`: density, speed, heat,
  `print_mode`, the old `paper_save`, `network_port`, Wi-Fi) have no working
  command on the RP332 and are never sent. The `1F 68` frame writes the
  printer's heat ON value, as shown on the self-test page's HEAT line.
  Changing heat had no visible effect on the printout, and the speed test
  showed no change. Density requires Rongta's base write `1F 73`. Because
  it also rewrites baud, parity, code page, font and other settings without
  read-back, `rp332::base_write` remains unused.
* `paper_width` is encoded as the 203 dpi dot count (384/512/576) for every
  printer; the GPD's Paper Size, by contrast, uses the variant's dpi.
* `feed_mm` (0 to 30 mm, default 11) replaces `feed_lines` (ESC d) and
  `line_spacing` (ESC 3) of earlier versions. It is one exact feed with
  `ESC J n`, n = round(mm x dpi / 25.4), split into more than one `ESC J`
  above 255 dots, as the vendor's own FeedPaper feature does. Plain ESC/POS
  uses 203 dpi, the GPD the variant's dpi. A LineSpacing GPD feature with
  256 options made AddPrinter fail with error 1003 on Windows 11 26H2.
  Queue creation succeeded with 261 or fewer options across the GPD and
  failed with 355. Microsoft documents no such limit, so a host
  test keeps every feature at 64 options or fewer and the GPD at 200 or
  fewer. The INI reader skips the retired `feed_lines` and `line_spacing`
  keys and all queue settings, including `feed_mm`.
* **Action settings** (`cut_mode`, `feed_mm`, `buzzer`, `drawer_kick`) are
  excluded from `to_escpos` and `DOC_SETUP`. Only tests call
  `PrinterSettings::action_escpos`. For queued jobs the GPD takes its
  defaults from `PrinterSettings::default()` and Windows supplies the
  selected options at `PAGE_FINISH` and `DOC_FINISH`.
* **Secret settings** (`wifi_key`) never reach the registry. `to_ini`
  still writes them to the user's own file; `to_ini_without_secrets` omits
  them.
* **Text validation**: no control characters, the maximum length is counted
  in UTF-8 bytes, `network_ip`/`network_mask`/`network_gateway` must be IPv4
  dotted quads, and `wifi_key` must be printable ASCII. Values are stored in
  canonical form.
* **INI format**: files start with `; rongta-settings format 2`. Text values
  that start or end with whitespace, or start with a quote, are written in
  double quotes with the escapes `\\ \n \r \t \"`. Unknown escapes,
  unknown toggle words (anything other than on/off/true/false/yes/no/1/0)
  and invalid values are errors. Files without the marker line use the text
  syntax of earlier versions (value taken literally, quotes included; only
  `\\ \n \r` are escapes). Saved profiles are loaded leniently: a value that
  no longer validates (a raw tab, a text over the byte limit) is skipped
  with a warning instead of discarding the file; imports stay strict.

## ESC/POS (`rongta-escpos`)

* Status (`DLE EOT 1..4`): bits 1 and 4 are always 1 and bits 0 and 7 always
  0, so an idle printer typically answers `0x12` (not guaranteed for n=1,
  whose bit 2 follows the drawer connector). A byte without the fixed
  pattern is rejected (`parse` returns `None`). The bit layout follows the
  ESC/POS specification:

  | n | bit 2 | bit 3 | bit 5 | bit 6 |
  |---|-------|-------|-------|-------|
  | 1 | drawer connector pin 3 high | offline | waiting for online recovery | feed button pressed |
  | 2 | cover open | paper fed by the feed button | printing stopped: paper end | error |
  | 3 | recoverable error (model specific) | autocutter error | unrecoverable error | auto-recoverable error |
  | 4 | roll paper near end (bits 2-3, either accepted) | | roll paper end (bits 5-6, either accepted) | |
* Barcodes use `GS k` function B (`m = 65 + symbology`) with a length byte.
  Data is validated per symbology. Code128 data may carry a `{A`/`{B`/`{C`
  prefix; without one, code set B is used.
* QR data is limited to 7089 bytes.
* Direct raster printing uses `GS v 0` bands of at most 2047 rows, at most
  128 bytes (1024 dots) wide. Every builder validates before appending
  anything.

### Stored logos

The "Stored logos" group on the "Logo / firmware" tab assigns slots in
list order, starting at 1. The GUI asks for confirmation before either
operation. Uploading or clearing replaces every stored logo, including
logos saved by other programs. Wrongta cannot read them back to save a
copy first. Rongta recommends at most 10 writes per day, counting both
uploads and clears.

`NvLogo::from_raster` packs dots into vertical bytes and pads the height
to a multiple of eight dots. `define_stored_logos` sends the entire list
in one `FS q` command. `clear_stored_logos` sends the same command with
one blank image measuring 8 by 8 dots.

For uploads and clears, Wrongta sends `ESC @` first, followed by `FS q` in
the same write. Rongta's command set for the RP325 to RP328 says that in
standard mode `FS q` works only at the beginning of a line. The manual
does not specify what happens otherwise. Any program may have left text
in the printer's line buffer without sending a line feed. Separate writes
would let Windows print jobs send data between the two commands because
those jobs do not take the device lock. According to Rongta's command
set, `ESC @` discards text that another program sent without a line feed
and resets the print modes,
which can affect a receipt another program is printing. The logo commands
accept these effects to start `FS q` at the beginning of a line, while
"Send now" and `settings apply` omit `ESC @` so that the modes set by the
queue stay in place.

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

After the single call to `write_all`, the app waits for printer status.
A successful status check cannot verify the stored images. Use "Print
stored logo" to check a slot.

The PNG copies in the settings folder show the last upload that Wrongta
completed and saved. For example, `logos/<printer>/01-of-03.png` holds
the first of three logos. The printer may hold different logos if a
later upload or clear did not finish or if another program changed
them. A successful clear also deletes the saved copies on this PC.

An elevated GUI neither opens the saved copies nor uploads or clears logos
if the user's token is split (`TokenElevationTypeFull`). Unelevated
programs of that user can change the profile and could redirect the folder.
If Windows cannot report the token type, the controls stay off as well.

The following GUI test predates the addition of `ESC @` to uploads and
clears. On Windows 11 26H2 (x64), a USB RP332 accepted two logos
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

In a separate test on Windows 11, a USB RP332 received text without a
line feed before each upload. Without `ESC @`, the printer stored one
logo, and "Print stored logo" printed it in full. With `ESC @`, the
printer stored two logos, and "Print stored logo" printed the second
one in full from slot 2. No stray characters appeared in either case.

The RP332 did not show the fault that the command set allows for.
Wrongta still sends `ESC @` because the command set does not say what
happens if `FS q` starts in the middle of a line.

Interrupted uploads and larger logos remain untested.

## Application layer (`rongta-app`)

* No implicit selection in the library and the CLI: a printer is selected
  automatically only when exactly one is connected. A selection whose
  printer disappears is cleared, not moved, and unsaved edits survive a
  refresh.
* The GUI always marks the printer whose settings it shows. If several
  printers are listed and none is selected, the GUI selects the first one.
  The Windows queue settings tab always shows the queue of the selected
  printer. Nothing is selected only when a printer with unsaved edits has
  gone away, and the Settings tab then says that no printer is selected.
* For direct I/O, `UsbBackend` waits up to `App.timeout` for the lock,
  checks the queues and opens the device. It then verifies the identity
  and Wrongta port name at the selected path by enumerating again. A
  mismatch prompts a refresh. A replacement printer with the same
  socket-based identity can pass this check.
* A status query drains pending input before each `DLE EOT n` request.
  Each register requires exactly one valid byte. An invalid answer gets
  one retry and an I/O error ends the query immediately.
* The GUI's "Send now (lasts until the next job)" button and the CLI's
  `settings apply` send only the ESC/POS mode settings in the profile.
  They omit queue settings and physical actions. They also omit `ESC @`
  because it would reset modes controlled by the Windows queue.
* For a queue mode, `settings set <id> <value> --apply` sends the profile
  modes followed by the requested mode without saving the queue setting.
  Before saving or sending anything, the command checks that the requested
  value has a mode command. It rejects actions, unsupported settings,
  stored-only settings and any other value it cannot send. For a
  configuration setting, it directs the user to the group's Apply button
  in the GUI so the user can see the exact bytes and a warning before
  the GUI sends anything.
* Windows profiles live in `%APPDATA%\Wrongta`. Other hosts use
  `$XDG_CONFIG_HOME/wrongta` or `~/.config/wrongta`. The fallback without
  these environment variables is a relative `wrongta` folder.
  The file name is `RongtaUSB_PORT_<token>.ini` when the
  token contains at most 96 characters from `[A-Z0-9-.]`. Other names use
  `<readable prefix>~<16 hex FNV-1a of the port name>.ini`.
  The app tries the current profile, legacy names, `default.ini` and
  built-in defaults in order. It checks the v0.2.0 instance file with
  `&` replaced by `_` for `ID-` tokens containing only `[A-Za-z0-9-.&]`.
  For a connected printer it also checks the legacy file for its USB
  instance, even when its current name uses `SN-`.
* When Wrongta runs as administrator and other programs of the same
  user do not (a split token), it uses the user's ordinary rights to
  create `%APPDATA%\Wrongta` and to write directly to settings files there.
  Otherwise, any program running as that user could redirect the folder
  and cause Wrongta to overwrite a file only administrators may change.
  Wrongta uses a copy of the process token with the Administrators group
  disabled, all privileges except `SeChangeNotifyPrivilege` disabled and
  the integrity level set to medium.
  If it cannot prepare or use that token, it reports an error and writes
  no settings file.
  With these rights, Wrongta refuses settings files that are links and
  saves only to a local disk because a share on the same PC would
  restore administrator rights for the write. Wrongta reports an error
  for every network folder, including user profiles stored on a company
  server, so start Wrongta normally to save settings there.
  Wrongta reads settings with the process's rights. With UAC off or
  without elevation, Wrongta writes profiles with the process's rights.
  The restriction never applies to reports, machine-wide settings or
  exports to paths the user enters.
* The GUI and CLI use INI profiles for application settings. They no
  longer synchronise with the old registry store or use `.lastsync`
  snapshots. Windows keeps nine document settings in the queue's print
  ticket. `rongta-app` saves the resulting DEVMODE with `SetPrinter`
  at level 9 for the current user or level 8 for the default for every
  user. Cash drawer and panel button settings are printer properties
  shared by every user. The app uses `MSFT_PrinterProperty` to change them.

## GUI (`wrongta-gui`)

`egui`/`eframe` application with a printer list and pages for Dashboard,
Settings, Tools, Status, Windows printers and Activity. Each list entry shows
the printer's Windows print queues with their current names, its Windows USB
port and its serial number. Refresh reads the USB printers and the Rongta
driver's queues together, and a queue belongs to the printer whose USB port it
prints to (never matched by name), so a queue renamed in Windows shows its new
name after Refresh. The program calls itself "Wrongta Printer Tool" (window
title, heading, `wrongta-tool --help`): it is this project, not Rongta's
software. "Rongta" stays where it names the printers, the driver "Rongta
Receipt 80mm" and other Windows objects. It is a thin view over
`rongta-app::App`. The Tools page supports nine barcode symbologies,
QR codes, image printing, formatted text and an editable test page.
"Self test" on the Dashboard invokes the printer's built-in test
(`GS ( A`). The CLI can send the corresponding bytes with `send`.

Settings workflows differ from the CLI: Import loads a file without saving
it, Defaults resets the editor only, Save/Load need a selected printer (so
`default.ini` cannot be edited in the GUI), the export path defaults to the
relative `rongta-settings.ini` (resolved against the GUI's working
directory), and export leaves out the Wi-Fi key unless "Export secrets" is
ticked.

* Device I/O, USB refresh and Windows install tasks run on worker threads,
  one operation per device at a time. A panic in a job is reported, not
  fatal.
* Switching printers with unsaved edits asks first. Printers that share a
  serial are flagged.
* For direct printing, the GUI limits decoded images to 16384 pixels per
  side and composites them onto white. It scales wide images down to the
  printable width and rejects images that still exceed 8000 dots in height.
  It sends the image in `GS v 0` bands of at most 2047 rows.
* On the Windows queue settings tab, "Save for me" updates personal
  preferences. "Save for every user (administrator)" elevates only
  `%ProgramFiles%\Wrongta\wrongta-tool.exe` to change queue defaults or
  printer properties. Before launch, the GUI applies the same checks to
  the folder and executable as the Rongta property page does when opening
  the GUI. The GUI reads the settings back after saving.
* On the Windows printers page, "Check" looks for an old Wrongta monitor
  registration. "Install driver + create queues" calls `install_all` with
  the printer list from the last Refresh. "List queues" lists Rongta queues and
  "Remove all Rongta queues" asks for confirmation. Installation and
  removal require an elevated GUI. The window stays open until either has
  finished, and `wrongta-tool` holds back Ctrl+C meanwhile, because the
  installer may have to start the Print Spooler again. Windows gives a
  closed console only a few seconds. End task, a crash or a shutdown can
  still interrupt the work. Run `net start spooler` if printing has stopped
  afterwards.
* The Activity log records job outcomes. Queue saves report their result
  below the tab's buttons. Other failures appear in the error banner.
* At start-up the GUI, like `wrongta-tool`, restricts run-time DLL loading
  to System32 (`SetDefaultDllDirectories` + `SetDllDirectoryW("")`). If an
  OpenGL driver ever fails to load, check this first
  (`rongta_driver::harden_dll_search`). Failures of those two calls are
  ignored, leaving the default search order.

The GUI targets Windows x86, x64 and ARM64 and can be built on Linux/macOS
for development. The x86 GUI and CLI refuse to run under WOW64.
`--self-check` renders the pages and dialogs headlessly.
`--demo` simulates printers and supplies an empty queue list on Refresh. Save still
writes real INI files, and the Windows printers page can install drivers
and remove real queues. The simulated printers lack Windows USB ports.

## Windows driver exposure (`rongta-driver`)

The elevated `wrongta-tool install` command saves any `--include-id`
options before enumeration and skips printers whose Wrongta port names
collide case-insensitively. Before calling the shared installer, the CLI
looks for connected printers without queues. For each such printer with
a USB port listed by the Print Spooler, the CLI asks whether to move
each eligible Rongta queue to that port until the user accepts a move
or declines all offers. The queue must use the printer's driver variant
and print to a single USB port that matches no connected printer.

Accept the default answer of no if the queue's own printer is only
switched off or unplugged. After the move, jobs waiting in the queue
will print on the new printer. Unless standard input and standard output
are both terminals, the CLI skips the prompts and moves no queues.

The GUI uses its last Refresh and reports serial warnings without changing
the USB flag. Both front ends call the same installer for the following
steps.

1. Check that the package architecture matches Windows. Copy the supplied
   `wrongta-gui.exe`, `wrongta_ui.dll` and `wrongta-tool.exe` into
   `%ProgramFiles%\Wrongta` after checking each PE machine type. The tool
   is optional and an installed copy can supply a missing GUI or UI DLL.
   Report copy errors and continue with the driver checks. Delete old
   plain-text Wi-Fi keys below the old monitor's registry key at this point,
   because a driver from another version stops the installation in the next
   step. `rongta_monreg::monitor_secrets` deletes only the values of secret
   settings, refuses registry links and never reads the values. Warn if an
   old Wrongta monitor is still registered and leave it in place.
   Print a warning for each Rongta queue whose single USB port still
   matches no connected printer, even when the CLI runs without a terminal.
   The printer may be off or Windows may have assigned it another port.
2. Select the driver variants for the connected printers, or all variants
   if none are detected. Keep a driver that is already installed only when
   `driver_files::existing_driver_problems` finds no difference: its
   registration names exactly the expected files in the version-3 folder,
   the UniDrv files carry a valid Microsoft signature and match the
   processor architecture, and the generated files match byte for byte. The
   UniDrv files are not compared by hash, because Windows updates replace
   them. An installed driver that differs or
   cannot be read stops the installation, because replacing it could affect
   the queues that use it. Check the owner and DACL of the driver
   directories on every run. If drivers are missing, also check the shared
   files and any pending UniDrv replacements in `3\New` before writing
   driver files.
3. Stage the generated `WRONGTA_*.GPD` files and missing dependencies in
   the spooler's driver directory. Reuse identical Wrongta files and
   reject conflicting copies. Back up existing version-3 files named by
   the driver in a `driver-backup-<pid>-<ns>` folder with the install
   directory DACL.
   Register each driver with `AddPrinterDriverW` and verify its registration
   and files. On failure, attempt to remove the affected new driver and
   restore changed files. Recovery can stop the Print Spooler to restore
   files in use. Once Windows accepts the stop request or reports that the
   service is already stopped, recovery always attempts a restart, even if
   the wait times out or the restore fails. Cleanup removes only staging
   files written by this run. A failed driver step stops installation
   before queue setup.
4. Remove `HKLM\SOFTWARE\wrongta\Ports` in the 64-bit registry view.
   Development builds after v0.3.0 used this key for port records.
   `rongta_monreg::legacy::remove_legacy_ports` refuses registry links and
   unexpectedly large or deep trees, checks that the key is gone and reports the
   removed names. The parent key and USB ID list remain intact. Failure
   produces a warning and queue setup continues.
5. Require a valid Windows USB port for each printer. Keep an existing
   Rongta queue on that port or create one with `AddPrinterW` if none
   matches. Only moves confirmed at the CLI prompt change existing port
   assignments. Queues on legacy `RongtaUSB PORT:` ports stay in place.

### Install folder

`%ProgramFiles%\Wrongta` is resolved with `SHGetKnownFolderPath`, never from
environment variables. It is created with owner `Administrators` and the
protected DACL `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICI;0x1200a9;;;AC)`
(SYSTEM and Administrators full control; Users and ALL APPLICATION PACKAGES
read and execute).

* An existing folder is reused only if it is not a reparse point and is
  owned by Administrators, SYSTEM, TrustedInstaller or the installing admin.
  Its owner and DACL are then reset.
* Files are never written in place. A fresh copy is written next to the
  target, given the `Administrators` owner and renamed over it.
* The owner is always set explicitly, because the OEM UI accepts only
  SYSTEM, Administrators or TrustedInstaller as owner.
* Installation leaves any old `ToolPath` value untouched. The OEM UI
  resolves the GUI path with the known-folder API.
* `%ProgramData%\Rongta` is no longer used. Old copies there are not deleted
  automatically (the folder is user-writable), and users may delete them by
  hand.

### UniDrv core files

The installer selects `UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL` and
`STDNAMES.GPD` individually. It verifies Microsoft signatures on all four
files and the native machine type of each DLL. It prefers a verified copy in
`spool\drivers\<env>\3` and rejects an unverified copy there. Otherwise
it selects the highest available file version from the active `ntprint.inf`
package, matching driver-store packages and System32. Ties favour the first
candidate. If a name is taken in the driver directory, the installer uses
the full path of the verified version-3 copy when available. Without one,
the file occupying that name must itself pass Microsoft verification.

A package-aware INF (`Needs=UNIDRV.OEM`) was not used because it needs a
signed catalog: either Authenticode-signed with a certificate the machine
trusts (for example through the Trusted Publishers store), or signed by
Microsoft (WHQL) for distribution through Windows Update. Neither variant
has been tested with this driver. The `AddPrinterDriverW`/`DRIVER_INFO_3`
path requires no signed catalog for Wrongta, so signing is optional
(README, "Code signing"). The driver cannot be distributed through
Windows Update, and Point and Print cannot install it as a package. (With the default
`RestrictDriverInstallationToAdministrators=1` since 2021, Point and Print
needs an administrator for package-aware drivers too, and Windows Protected
Print Mode excludes every third-party driver, so neither is specific to
this choice.)

### Queues and GPD

Queue names follow `Rongta <model> (<serial or device token>)` and use
the device token when serials collide. The installer collapses whitespace,
keeps ASCII letters, digits, spaces and `- _ . + # ( )`, and substitutes
`_` for other characters. It adds a numeric suffix to avoid duplicate
names and limits the result to 128 characters.

The `uninstall` command attempts to remove every local queue using a
Rongta driver. It opens each with `PRINTER_ALL_ACCESS` and reports partial
results. Drivers, program files, settings and USB flags remain in place.

`monitor status` checks the registered name and DLL file name.
`monitor uninstall` and `uninstall --monitor` remove an old Wrongta
registration and delete `System32\rongta_mon.dll` or schedule deletion at
reboot. An absent registration is harmless. A registration still in use
requires queue removal first. If the registered DLL has a different file
name, cleanup leaves the registration intact, attempts to remove Wrongta's
DLL and reports an error.

The GPD is generated from the settings table and uses `*Name` for every
feature and option, so no Rongta resource DLL is needed.

* Every command byte is written as `<XX>`; no literal text appears in
  commands.
* Mode settings are sent at `DOC_SETUP`. Paper Size (58/76/80 mm on every
  variant) sends `GS W` with the dot count for the variant's dpi and sets the
  raster width.
* Paper Cut: `PartialAfterPage` and `FullAfterPage` at `PAGE_FINISH.5`,
  `AfterDocument` (always a partial cut, `GS V 1`) at `DOC_FINISH.5`, and
  `NoCut` (empty command). The default is derived from the built-in
  `auto_cut`/`cut_mode` defaults. Feed after print runs at `PAGE_FINISH.4` on every
  page, also with `AfterDocument` or `NoCut`. Drawer and Buzzer run at
  `DOC_FINISH.(10+index)`, after the end-of-document cut.
* Queues are created with a null DEVMODE, so the initial defaults come
  from the GPD. Each job initialises the printer and sends its mode
  settings, overriding temporary changes sent directly by the GUI or CLI.
* There is no separate PaperWidth or CutMode feature and no italic command.
* The raster path mirrors the vendor's `58NormalENG.GPD`. It uses `GS v 0`
  with `H_BYTE` data in 24-row bands, `NO_MOVE` cursor handling and `ESC J`
  to skip blank bands.

Windows therefore shows the settings in the standard printer property sheets
and prints through the inbox UniDrv raster path.

## OEM UI (`rongta-ui`)

The driver uses UniDrv's property pages by default. The hidden
`install --ui-plugin` option adds `wrongta_ui.dll` and a generated
`WRONGTA_*.INI` that names it in `OEMConfigFile1`. The plug-in implements
`IPrintOemUI` and adds a **Rongta** page to the printer property sheet.

* For a local queue with a single Windows USB port, `printer_for_usb_port`
  enumerates printers and requires exactly one match. The page also
  accepts a single valid legacy `RongtaUSB PORT:` name. Pooled queues,
  remote connections and unresolved ports are read-only.
* The page lists settings from the current user's INI profile and omits
  queue settings and actions. When the profile is editable, the page
  directs users to the Windows queue settings tab in the Wrongta Printer
  Tool. `rongta_app::save_port_setting` validates an edit and preserves
  the other settings. It rejects secrets,
  queue settings and actions, and refuses to rewrite a profile that loaded
  with warnings. The Wi-Fi key row shows "(not stored)".
* "Open full tool" launches only `%ProgramFiles%\Wrongta\wrongta-gui.exe`
  (known-folder API) with `CreateProcessW`, using the absolute path and the
  install folder as working directory. Before that, the folder and exe must
  not be links or junctions, must be owned by SYSTEM, Administrators or
  TrustedInstaller, and must not be writable by any other account. Both stay
  open until the process has been created: the exe with read/execute data
  access and read-only sharing, the folder with list access and no delete
  sharing (NT only enforces share modes for handles that hold data access),
  so in between the exe cannot be written, renamed or deleted and the
  folder cannot be renamed or deleted. The folder handle shares writing,
  so it does not stop files being added or changed inside the folder. The
  verified DACL restricts those changes to trusted accounts.
* Page state lives in an id-keyed table. `WM_INITDIALOG` reads
  `PROPSHEETPAGEW.lParam` as an id, never as a pointer.
* `DevicePropertySheets` returns `S_OK`/`E_FAIL` and sets
  `PSUIInfo->Result`.
* Every COM and callback entry point contains panics.
* Reference counts saturate and cannot underflow. `DllCanUnloadNow` returns
  `S_FALSE` while pages or objects are alive.

## Tool (`wrongta-tool`)

| Subcommand | Function or original equivalent |
|-----------|---------------------|
| `list` | "Printer USB"/port selection list |
| `info` / `id` | printer information page (`id`: parsed 1284 fields, not the raw string) |
| `status` | printer state page (`DLE EOT`) |
| `test` | test print (a fixed ESC/POS receipt; the built-in self test is GUI-only) |
| `init`, `cut`, `send` | "80Cmd Test" control commands |
| `ports` | printers by port name with their USB port and queues |
| `monitor status` / `monitor uninstall` | Check or remove an old Wrongta monitor registration. |
| `install` / `uninstall` / `queues` | Install the driver and queues, remove Rongta queues or list them. |
| `usb-ids list` / `usb-ids add` / `usb-ids remove` | List handled USB IDs or change the additional IDs. |
| `serial-flag status` / `serial-flag remove` | Check or remove `IgnoreHWSerNum` for RP332 revisions. |
| `identify <queue>` | Print an identification receipt after confirmation. |
| `queue-settings <queue>` | Read or change queue settings with repeatable `--set` arguments. Use `--all-users` for queue defaults and to change printer properties. |
| `settings list/apply/save/load/export/import/set/reset` | parameter dialogs |
| `driver gpd` / `driver models` | none (prints a generated GPD; lists models and driver variants) |
| `gui` | starts `wrongta-gui` (next to the tool or in `%ProgramFiles%\Wrongta`; on Windows never through `PATH`, elsewhere a bare `wrongta-gui` is looked up in `PATH` as a fallback) |

Use either `--port` or `--id` to select a printer for `info`, `id`, `status`,
`test`, `init`, `cut`, `send` and `settings`. The `--timeout` option controls
the lock wait and direct I/O for commands that communicate with the printer.
The tool exits with 0 on success, 1 on error and 2 on a clap usage error.

## Microsoft components

`UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL` and `STDNAMES.GPD` are Microsoft
components supplied by the running Windows installation (see "UniDrv core
files"). Wrongta generates the installed GPDs and provides `rongta-ui` as
the optional OEM UI. The generated GPD sends ESC/POS commands directly,
so the driver needs no vendor render DLL.

## Threat model

* A USB serial number does not authenticate a printer. A device with an
  allowed USB ID can impersonate another printer by reporting its identity.
  When Windows assigns a port by socket, a replacement in that socket can
  receive jobs intended for the original printer.
* Each unresponsive USB device without a cached ID can delay enumeration
  by about 3 s, including when the property page looks up a USB port.
* `wrongta_ui.dll` may run in elevated property-sheet hosts. It treats
  page state as an ID and verifies the GUI path, ownership and permissions
  before launch. It saves validated edits in the user's INI profile.
  The profile location depends on `APPDATA` and falls back to a relative
  directory. An elevated host must trust that location. The plug-in catches
  panics at its entry points. Allocation failure, stack overflow or a panic
  during unwinding can still terminate the host.
* The inbox `usbprint` device interface is normally openable read/write by
  any local user. That is the OS/PnP default ACL, not set by this project.
  Direct device access therefore bypasses queue ACLs, pausing and job
  auditing, and `wrongta-tool`/`wrongta-gui` add no capability an unprivileged
  user lacks. Any authenticated user can take the device lock (or create an
  object with its name first). A local user can block direct operations
  indefinitely or interleave output with a queued job. Windows printing
  proceeds independently of the lock.
  Hardening, if needed, is an INF/class `Security` SDDL that restricts the
  interface to SYSTEM/Administrators.
* The elevated installer checks the owner and DACL of the source folder
  and each program file it copies. It verifies PE architecture and does
  not check signatures on Wrongta binaries. Use an administrator-controlled
  package directory because `wrongta-tool gui` looks there first.
* Versions before v0.3.0 could store a plaintext Wi-Fi key under the old
  monitor's registry key, which every user can read. Installation deletes
  that value. If the deletion fails, installation reports it and the key
  remains readable.
  Current INI profiles and CLI exports can also contain the Wi-Fi key in
  plain text.
* Release binaries are unsigned unless signing is configured in CI. The README
  explains when signing matters under "Code signing". The separate
  tag-only `sign` job in the `release-signing` environment never
  checks out or builds code and treats the build's packages as hostile
  input (only the expected regular files are accepted, and the signed zips
  are rebuilt from a fixed file list). Its limits: it only supports a PFX,
  which since June 2023 cannot hold a publicly trusted code-signing key; the
  decoded key is on disk while an unpinned `osslsigncode` is installed with
  `apt` and run; and the environment protects the key only if it is
  restricted to `v*` tags with required reviewers and `v*` tags are
  protected by a ruleset. Verify `SHA256SUMS.txt` or the build-provenance
  attestation (best-effort; it can be missing).
* Release binaries are built for MSVC targets with
  `/DEPENDENTLOADFLAG:0x800`, so the elevated GUI and CLI resolve their
  static imports from System32 only (honoured on Windows 10 1607 and later);
  both also restrict run-time DLL loading to System32 first thing in `main`
  (`rongta_driver::harden_dll_search`, whose failures are ignored). GNU
  builds cannot carry that flag; the installer warns when it runs as one.
* Control Flow Guard covers the Rust code compiled in the build (workspace
  and dependencies), not the precompiled standard library.

## Cross-compilation

* `i686-pc-windows-msvc` / `x86_64-pc-windows-msvc` /
  `aarch64-pc-windows-msvc` (the release targets): `cargo xwin` downloads the
  MSVC CRT/SDK, and
  linking uses Rust's bundled `lld-link`. `.cargo/config.toml` links the CRT
  statically (no VC++ Redistributable), enables CFG (for the code compiled
  here; the precompiled std is not instrumented without `-Z build-std`) and
  sets `/DEPENDENTLOADFLAG:0x800`. Do not set `RUSTFLAGS`, which would
  replace these flags.
* The release profile uses `overflow-checks = true` and `panic = "unwind"`.
  Overflows become panics, which every FFI entry point catches.

* `i686-pc-windows-gnu` / `x86_64-pc-windows-gnu` (development only):
  mingw-w64 provides the import libraries. The binaries import only
  `msvcrt.dll` and OS DLLs. GNU ld cannot emit Control Flow Guard tables or
  `DEPENDENTLOADFLAG`.

All targets compile the full workspace. CI builds the three MSVC targets
on Linux and parses every shipped PE. It fails when a binary
statically imports a known C/C++ runtime DLL (a denylist: `vcruntime*`,
`msvcp*`, `api-ms-win-crt-*`, `ucrtbase`, mingw runtimes, `concrt*`; other
non-OS DLLs and delay-load imports are not checked), when the CFG bit is
missing, or when `DependentLoadFlags` lacks 0x800. CI skips Clippy, rustfmt
and package signature verification. Clippy is a manual step
(`cargo clippy --workspace --locked --target <target>`).

## Testing

* Host tests cover identity parsing, 1284 response decoding, token
  sanitizing and serial conflicts, port naming, VID/PID table integrity,
  ESC/POS encoding and status decoding, the settings/INI model, GPD command
  bytes and feature placement, driver file checks, queue planning, legacy
  registry cleanup, OEM UI port policy and page ownership, CLI selection,
  and GUI jobs and settings. The `rongta-monreg` tests also check the
  source for code that writes to the old `Ports` key.
* CI runs the host tests on Linux and builds the x86, x64 and ARM64 MSVC
  packages. An elevated Windows runner tests removal of the old `Ports`
  key and of old Wi-Fi keys against the real registry, and saving settings
  files with the user's ordinary rights. The x86 and ARM64 packages have never
  been run.
* Version 0.4.0 was tested successfully on Windows 11 26H2 (x64) with two
  USB-connected Rongta RP332 printers: driver installation, one queue per
  printer on its Windows USB port, printing through both queues, the settings
  app, queue settings for the current user and for every user, the cash drawer
  and panel button settings, the paper save and print width mode groups, and
  [stored logos](#stored-logos) on one RP332.
  With the RP332 queue empty, the status query (`DLE EOT` 1 through 4)
  reported "online" with paper loaded and "offline, paper out" after the
  roll was removed. With the cover open, `DLE EOT 1` reported "offline".
  Direct access always uses overlapped I/O, so the status queries, the
  configuration groups and the logo uploads exercised it as well.
* The README lists [what has not been tested
  yet](../README.md#not-tested-yet). For this document the open points are
  mainly the 1284 IOCTL response format and length-prefix heuristics,
  cancelling a blocked write, partial-write counts, cross-session `DeviceLock`
  behaviour and its DACL, warnings for unmatched queues and moves between USB
  ports, the OEM UI page and its GUI launch with pinned handles, and the exact
  per-page feed and cut order, paper sizes and blank-band spacing on UniDrv.
