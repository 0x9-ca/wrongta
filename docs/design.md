# Design

## Goals

1. Implement the Rongta printer driver and settings tools in Rust for
   Windows on x86, x64 and ARM64.
2. Support multiple identical USB printers with a separate queue for each.
3. Use Microsoft's UniDrv and the USB printing components supplied with Windows.

This document describes the source code it is stored with. The last version
tested on a printer is v0.4.0. References to v0.2.0 and earlier cover
releases through the `v0.2.0` tag.

## Why no custom kernel driver is needed

Windows already exposes the USB printer interface through `usbprint.sys`.
The GUI and CLI open it from user mode with `CreateFileW` for direct
commands. Windows handles queued printing through UniDrv and its USB ports.

## Crate map

```
rongta-usb       device enumeration, identity, overlapped I/O, device lock
rongta-escpos    ESC/POS encoding, status decoding, stream checks, preview
rongta-settings  settings table, ESC/POS encoding, INI persistence, GPD model
rongta-app       application state shared by the front ends (backend trait)
rongta-image     image files to printer dots, list of stored logos, values
                 of receipts from JSON and CSV files
rongta-monreg    names of the old port monitor, port names, USB ID opt-in store
rongta-driver    UniDrv GPD generation and Windows driver/queue installation
rongta-ui        OEM UI plug-in for Windows properties -> wrongta_ui.dll
rongta-tool      CLI + driver/queue management       -> wrongta-tool.exe
rongta-gui       egui desktop application            -> wrongta-gui.exe
```

`rongta-image` is a crate of its own because `wrongta_ui.dll` links
`rongta-app` and runs inside other programs. The DLL therefore contains no
image decoders.

Wrongta removed the `rongta-mon` crate in v0.4.0. `rongta-monreg` retains
the name `RongtaUSB Printer Monitor` and the DLL name `rongta_mon.dll`
so the tool can recognise and remove an old registration.

`wrongta_ui.dll` exports only `DllGetClassObject` and `DllCanUnloadNow`.

The following tables describe the libraries. The [README](../README.md) says
what the CLI and the GUI offer, and [development.md](development.md) how to
build, test and release them.

### Modules of `rongta-escpos`

| Module | Purpose |
|--------|---------|
| `commands` | Encoders with their [checks](#checks-before-encoding). |
| `status` | Decodes the answers to `DLE EOT`. |
| `rp332` | Rongta's [configuration frames](reverse-engineering.md#rp332-configuration-frames) and the stored logo commands. They are kept apart from standard ESC/POS because most of the frames are known only from Rongta's program and not from a manual or a printer test. |
| `codepage` | Tables from Unicode to the printer's code pages. Encoder, templates and preview share them, so all three agree about every character. |
| `decode` | Splits a byte stream into commands and skips data with a declared length. `guard` and `render` both build on it. |
| `guard` | Finds commands that could do lasting harm in a [finished stream](#checks-on-a-finished-stream). It only reports, because a library cannot ask the user. |
| `render` | Draws a stream as a picture or as plain text. This is a preview and no proof: the letters are its own, and the values after `ESC @` are those of the ESC/POS standard. |
| `symbols`, `qr` | Calculate and draw barcodes and QR codes. The printer builds both itself, so these serve only the preview and the check of the width. |
| `qr_content` | Checked and escaped texts for QR codes: Wi-Fi, web page, phone call, SMS, e-mail and contact. |
| `receipt` | Receipts from a line-based text template. Values cannot send commands, and a name without a value is an error. |
| `sheets` | Test sheets that show what a printer really does with widths, code pages, fonts, codes and density. None has been printed on an RP332. |

### Modules of `rongta-app`

The crate root holds `App`, the `Backend` trait and the profiles.

| Module | Purpose |
|--------|---------|
| `spooler` | Decides from the Windows queues whether a printer may be accessed ([rules](#concurrency-the-device-lock)). |
| `user_files` | Reads and writes [settings files](#settings-files) with the right user rights. |
| `queue`, `printer_props` | The document settings and the printer properties of a queue. Windows keeps them in two places with two interfaces. |
| `installed`, `elevate` | Check the installed programs, and run the installed tool as administrator. A tool of another version is refused before the prompt. `run_account` tells whether an elevated program runs as another account and so has other settings. |
| `net` | Printers reached over [raw TCP](#network-printers). |
| `raw_queue` | Prints prepared bytes through a [Windows queue](#printing-through-a-queue) as a RAW document. |
| `jobs` | Lists queues and documents, and cancels, pauses, resumes or restarts one document. It uses the rules of `spooler`, so a document shown as finished never blocks a command. |
| `diagnose` | Turns collected facts into advice why a printer does not print. The rules are a pure function, separate from the code that reads Windows, so they are tested on any host. |
| `monitor` | Turns the same facts into one verdict for monitoring systems, as Nagios or Prometheus text. |
| `report` | Text of a support report. It leaves out Wi-Fi data, document and user names, print data and full serial numbers. |
| `backup` | The settings of a printer and one queue as a single text file. Reading is strict, and nothing is written without a further call. |
| `sim`, `emulator` | Simulated printers, inside the program or as a network printer on this PC, for tests and demos. They follow the protocol and do not model an RP332. |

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
  1.5 s bound (cancel and reap on timeout). The first request has a buffer
  of 4096 bytes. If it fails, a second request has 1024 bytes, because
  Microsoft warns that a large buffer makes the request fail with some
  printers;
* strips the response's 2-byte big-endian length prefix. Both conventions
  (length including or excluding the prefix) are accepted: the declared
  length is counted from after the prefix and clamped to the bytes
  returned. When the length includes the prefix and the device returned more
  bytes than that, up to 2 bytes after the ID's end are therefore read too;
  NULs and control characters among them are stripped, but other bytes can
  end up in the last field;
* re-reads the length as little-endian when the big-endian value is larger
  than the response or below 14, the bound CUPS uses. The little-endian
  value counts only if it is at least 14 and fits the response, so a short
  but correct ID still works. Only when neither fits and the buffer starts
  like `KEY:` is it taken to have no prefix;
* takes a response without any 1284 field for no answer;
* takes values literally (IEEE 1284 defines no hex encoding), removes all
  control characters including NUL, and caps each field at 256 characters.
  Other hidden characters, such as zero-width characters and controls for
  right-to-left text, become U+FFFD. In an ID that is not UTF-8, each byte
  above 7F becomes one private use character. Serial numbers that differ
  only in such characters therefore stay different;
* ignores an empty value when an earlier field already gave one, so
  `SN:42;SERN:;` keeps the serial number 42.

An answer is cut when its declared length exceeds the response and its last
field has no closing `;`. An answer that fills the 1024 byte buffer counts as
cut too. The last field, often the serial number, can then be incomplete, so
the device is asked once more. A complete answer wins over a cut one, and a
longer cut answer over a shorter one. A device that always answers in the
same way keeps its identity.

Each process caches answers by normalised interface path and
`DEVPKEY_Device_LastArrivalDate`. A complete answer is reused without device
I/O while the arrival time matches. A device that gave a cut answer or none
is asked again by the next enumeration, and a worse answer never replaces a
better one. Enumeration prunes paths that have disappeared. Without a valid
FILETIME, every enumeration queries the device and a failed query can change
the identity to Instance.

A device that does not answer adds about 3 s to every enumeration until it
does. It is marked with `id_query_failed` and uses its Instance identity.
`UsbPrinter::unanswered_twin` finds such a device with the same USB ID as a
printer selected by serial number, because nobody can tell whether the two
share that number. `enumerate_for_check` does not ask a device again that
gave no complete answer within the last 30 s. The identity check in
`UsbBackend` calls the plain `enumerate`, so a silent printer also delays
each command to another printer.

The CLI enumerates printers for selection and the GUI uses its last Refresh.
Both enumerate again after opening the device to check its identity.

`usb_ids::is_handled` limits enumeration to the RP332 (`0FE6:811E`) and
other IDs from `KNOWN_USB_PRINTER_IDS` that an administrator has allowed.
The table includes devices from other brands, so allowing an ID also
enables direct commands and queue creation for those devices.
`not_allowed_printers` names connected printers whose known ID nobody has
allowed. It uses only what Windows recorded and opens no device.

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

No two connected printers get the same Wrongta port name. The check ignores
letter case, because profile files are named after the ports, and it covers
only connected printers:

* Printers with the same serial token are flagged with `serial_conflict` and
  use their Instance identity. This also covers collisions after sanitising.
* Windows keeps USB instances unique only within one USB ID, so two models
  with the same USB serial number can share one. They are flagged with
  `instance_conflict`, and the USB ID becomes part of the name, as in
  `RongtaUSB PORT:ID-VID_0FE6&PID_811E&00000001`. If only one of them is
  addressed by its instance, that one keeps its name.

A printer without a conflict keeps the name it has on its own, because its
profile is stored under that name.

## I/O

The GUI and CLI use `Connection` for direct USB commands. It opens the
device with `FILE_FLAG_OVERLAPPED` and resets a manual-reset event before
each request. The wait timeout is clamped to `[1 ms, INFINITE - 1]`.
On timeout the helper calls `CancelIoEx`. It reaps each pending request
with `GetOverlappedResult(bWait = TRUE)` and waits for completion before
returning so the kernel can safely finish using the buffers and stack
`OVERLAPPED`. This final wait can extend beyond the timeout.

A single `write` returns the count if any bytes transferred, even on error.
`write_all_counted` retries short writes and returns the total byte count
together with the first error or a successful result. A USB device may send
an empty packet, which completes a read without data. `read` then reads on
until data arrives or the timeout is over.

The timeout covers one write request, however large it is, and a printer
with a full buffer accepts data only as fast as it prints. `App::write`
therefore adds one second for each full 16 KiB. Shorter data keeps the
configured timeout, and so does a network printer, whose timeout covers a
small piece of the data. Over USB the data still goes out in one request.
When a large write fails, the message says that the printer may still be
waiting for image data and has to be switched off and on.

## Concurrency: the device lock

The GUI and CLI use `DeviceLock` to serialise direct operations on the
same device because `usbprint.sys` allows concurrent opens. The mutex
name is `Global\RongtaUSB-Device-<hash>`, where the hash is the 16-digit
hexadecimal FNV-1a-64 hash of the normalised interface path.

The DACL `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;IU)(A;;0x00100001;;;AU)`
allows non-elevated front ends to open the mutex with `SYNCHRONIZE |
MUTEX_MODIFY_STATE`. A helper thread owns the mutex so any thread can drop
the guard. `Duration::ZERO` requests a single attempt without waiting.

`WAIT_ABANDONED` counts as acquisition, and `DeviceLock::was_abandoned` then
returns true. The previous holder has died, and the printer may still be
waiting for the rest of an image. Only a program that was already waiting
when the holder died learns this. Otherwise Windows deletes the mutex with
its last handle, and nothing is left that tells of the crash. The printer
cannot be asked, because it could take the request for image data.

The GUI and CLI wait up to their I/O timeout for the lock. They report
"busy" on timeout or "cannot lock" on other errors and abandon the operation.

Windows' USB port monitor does not take this lock. After acquiring it,
`UsbBackend` works in this order:

1. `rongta_app::spooler::check_idle` examines the queues, for a quick answer.
2. The backend opens the device and enumerates again to
   [verify its identity](#application-layer-rongta-app). From here on it uses
   the printer's current USB port, because Windows can have assigned another
   one since the last refresh.
3. `check_idle` runs again as the last step, because the enumeration can take
   seconds.

A logo upload or clear runs it once more between the printer's status answer
and the write.

The check examines jobs in every local queue that prints to the printer's
Windows USB port or to one of its old `RongtaUSB PORT:` names, and decides
once per queue. The old names also count when Windows has assigned no USB
port, because an old port monitor writes to the printer without the lock.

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

If a queue blocks access and Windows is not printing normally in that queue,
the refusal message lists each cause Windows reports for the stopped job, even
if its printing flag remains set. The printer may be out of paper or offline,
user action may be needed, a printer error may have occurred, or the printer
driver may be unable to print the job. When Windows reports no such cause, the
busy message gives the port, the queue names and the job counts. If "Use
Printer Offline" is on for the queue and its jobs only wait, a message of its
own says so. Because Windows does not always report these problems, the busy
message also advises users to check the paper, cover and power if the printer
has stopped and to remove any printed document that remains in the queue. For
a queue with several ports, the message names the queue because the stopped
job can belong to another port.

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
  to select the image. It sends `ESC @`, `FS p n 0`, a feed of four lines
  and a partial cut in one write. The GPD derives its cut option from
  the built-in defaults. Changing `auto_cut` in a profile has no effect on
  the queue.
* **Configuration groups** (`Apply::Config`, `ConfigGroup`: black mark,
  paper save, print width mode, Ethernet, MAC, alarm) use the
  [frames of Rongta's PrinterTool](reverse-engineering.md#rp332-configuration-frames).
  They are sent only by an explicit Apply of the whole group. Every frame is
  built and checked before the first write, and the frames go out 100 ms
  apart. If one fails after others were sent, the error says that the group
  is only partly applied. Paper save and print width mode are confirmed on
  the RP332 (`ConfigGroup::confirmed`). Persistence after power-off is
  untested. The two black mark positions accept -100 to 100 mm.
* **Static Ethernet addresses** that can never work are refused, because the
  printer cannot report its address: loopback and multicast addresses, the
  network or broadcast address of the subnet, and a mask without room for a
  second device. A gateway outside the subnet is accepted with a hint.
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
* **Queue options are append-only.** Print tickets, printer properties and
  scripts select an option by its feature name and `V` plus the value. The
  test `queue_option_names_keep_their_meaning` pins every name with the bytes
  it sends. A new option also changes the GPD, see
  [Changing a generated driver](#changing-a-generated-driver).
* **Secret settings** (`wifi_key`) never reach the registry. `to_ini`
  still writes them to the user's own file; `to_ini_without_secrets` omits
  them.
* **Text validation**: no control characters, the maximum length is counted
  in UTF-8 bytes, `network_ip`/`network_mask`/`network_gateway` must be IPv4
  dotted quads, and `wifi_key` must be printable ASCII. Values are stored in
  canonical form.
* **INI format**: files start with `; rongta-settings format 2`. Text values
  that start or end with whitespace, or start with a quote, are written in
  double quotes with the escapes `\\ \n \r \t \"`. Files without the marker
  line use the text syntax of earlier versions (value taken literally, quotes
  included; only `\\ \n \r` are escapes). Section names and keys may be in any
  case, a byte order mark is ignored, and a comment needs a line of its own
  or follows a section header.
* **Imports are strict.** Unknown sections, keys, escapes and toggle words
  (anything other than on/off/true/false/yes/no/1/0), invalid values, a key
  set twice, a file without any setting and a newer format number are errors.
* **Saved profiles are read line by line.** A line that cannot be used is
  reported and its setting keeps the default. When a key is set twice, the
  later valid value is used. Queue settings in a profile of an earlier
  version are skipped with a note and do not count as a problem.
* **The format number stays at 2** for any change that v0.4.0 would misread,
  because v0.4.0 reads every other marker as the oldest syntax without a
  message. It does report a new key.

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

### Checks before encoding

An encoder checks its input first and appends nothing on an error.

* **Barcodes** use `GS k` function B (`m = 65 + symbology`) with a length
  byte, so the encoded data has at most 255 bytes. The module width is
  limited to 2 to 6.
  * EAN and UPC: a wrong check digit is refused and the error names the right
    one. `with_check_digit` appends a missing one. UPC-E numbers are sent as
    the UPC-A number they stand for, because Rongta's RP80 command set accepts
    only 11 or 12 digits. A UPC-A number without a UPC-E form is refused.
  * CODE39 data must not contain `*`, except around the whole text. ITF needs
    an even number of digits, and CODABAR a start and a stop letter from A
    to D.
  * CODE128 data that starts with `{A`, `{B` or `{C` uses the selector syntax
    and is checked. All other data is sent in code set B with `{` doubled.
    `code128_auto` finds the shortest mix of the sets B and C.
* **Width**: according to Rongta's command set, the printer prints nothing
  when a barcode is wider than the print area. `barcode_width` and `qr_width`
  calculate the width, and `largest_barcode_width` and `largest_qr_module`
  the largest size that fits. The results have not been measured on paper.
* **QR codes** hold at most 7089 bytes, and fewer at a higher error
  correction level or with mixed characters. Data that no code can hold at
  the chosen level is refused. They use the common `GS ( k` functions. Rongta's
  RP80 command set and the one for the RP325 to RP328 do not list these and
  document `GS Z` and `ESC Z` for QR codes instead. If a test shows that the RP332
  ignores `GS ( k`, those are the commands to add.
* **PDF417** uses functions 65 to 70, 80 and 81 of `GS ( k` from the ESC/POS
  specification. Rongta documents no PDF417 for the RP332, and it has not
  been tested there.
* **Text**: `text` sends UTF-8 bytes unchanged, which prints correctly only
  for ASCII. `text_encoded` leaves Chinese mode (`FS .`) and selects the
  [code pages](#modules-of-rongta-escpos) that hold the characters (`ESC t`).
  A character on no page is an error. The page numbers are Rongta's, and no
  page has been checked on paper.
* **Character size** (`GS ! n`) has the width in the high half of `n` and the
  height in the low half, as the ESC/POS specification says. v0.4.0
  swapped the two.
* **Raster images** (`GS v 0`) go out in bands of at most 2047 rows and are
  at most 128 bytes (1024 dots) wide. A single block may have up to 2303 rows,
  the limit of Rongta's RP80 command set.
* **Buzzer** (`ESC B`): `beep` accepts 1 to 9 for the number and the length
  of the beeps, as Rongta documents. **Drawer** pulses (`ESC p`) are 2 to
  510 ms long in steps of 2 ms.

### Checks on a finished stream

`guard::inspect` decodes a whole stream, so it finds a command wherever it
starts and does not mistake pixels for one. Each finding calls for a policy,
and the strictest one applies to the stream:

| Policy | Findings |
|--------|----------|
| Refuse | `1F 77` where the printer could take it for a command; a stream that ends inside a command |
| Confirm | configuration frames (`GS ( E`, `GS ( F` and everything else that starts with `1F`); writes to stored memory such as `FS q`; `DLE DC4` and `DLE ENQ`; `ESC = 0`, after which the printer ignores its input |
| Warn | unknown commands; the bytes of a real-time command inside an image or code |
| Send | none |

The guard works at two levels:

* **Library.** `App::write`, `App::query_raw` and `raw_queue::send` run
  `inspect` on everything they send. They refuse empty data and `1F 77` wherever
  the printer could take it for a command, and the error gives the position.
  Inside an image, a barcode or a code the two bytes are allowed. `App` also
  refuses configuration frames and stored logos for network printers and queues.
* **Front ends.** For raw data they refuse a stream that ends inside a command,
  and they ask before a finding that needs a confirmation. The CLI needs `--yes`
  for it when it has no terminal.

Wrongta builds no `1F 77` command itself: on other models it is a Wi-Fi command
or the 76 mm paper mode.

An RP332 ignored real-time commands inside `FS q` data (see below). Inside
`GS v 0`, which every Windows page uses, this has not been tested.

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

Wrongta sends an upload or clear command only after the printer reports that
it is online and a further look at the queues finds no print job. If either
operation is interrupted, switch the printer off and on before anything is
printed because it may still be waiting for image data. This risk is inferred
from the data length specified by the `FS q` image dimensions, and such a wait
has not been observed.

Wrongta accepts up to 64 logos, matching Rongta's own tool. Rongta's
manual specifies a maximum width of 576 dots for 80 mm paper. Rongta's
RP80 command set limits height to 288 units of eight dots each (2,304
dots). Because the RP332's logo memory capacity is untested, Wrongta
limits the total image data to 65,536 bytes, including padding.

After the single call to `write_all`, the app waits up to 45 seconds for the
printer status. A successful status check cannot verify the stored images.
Use "Print stored logo" to check a slot.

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

## Images (`rongta-image`)

The crate reads PNG, JPEG and BMP files and recognises them by their content.
It refuses images with more than 16384 pixels per side or 67,108,864 pixels
in total, images that need more than 256 MiB when decoded and JPEG files
larger than 64 MiB. It turns a photo as its EXIF data says, puts it on white
paper and scales it down to the printable width. Images that are still taller
than 8000 dots are refused.

`ImageOptions` holds the size, rotation, brightness and dithering. The
default compares each dot with a fixed threshold. For a print area other than
576 dots, the image data starts with `GS W` after `ESC @`. This has not been
tested on an RP332 with narrow paper.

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
* For direct I/O, `UsbBackend` waits up to `App.timeout` for the lock and
  works in the order given under
  [Concurrency](#concurrency-the-device-lock). It verifies the identity
  and Wrongta port name at the selected path by enumerating again while the
  device is open. This uses `enumerate_for_check`, which does not ask a silent
  device for its ID again within 30 s, so that one such printer does not delay
  every command for another one. A mismatch prompts a refresh. A replacement
  printer with the same socket-based identity can pass this check.
* A printer can get another port name while it stays connected, for example
  when a second one with the same serial number is connected. It stays
  selected and keeps unsaved edits. Settings saved under its other name are
  mentioned and not loaded, because they can belong to the second printer. The
  window offers to load them, the settings commands and the printer property
  page show a warning, and `backup` stops, because its file would hold defaults
  and look complete.
* A status query drains pending input before each `DLE EOT n` request.
  Each register requires exactly one valid byte. An invalid answer gets
  one retry, and the next register is read in any case. A timeout or another
  I/O error ends the query immediately.
* The GUI's "Send now (lasts until the next job)" button and the CLI's
  `settings apply` send only the ESC/POS mode settings in the profile.
  They omit queue settings and physical actions. They also omit `ESC @`
  because it would reset modes controlled by the Windows queue.
* For a queue mode, `settings set <id> <value> --apply` sends the profile
  modes followed by the requested mode without saving the queue setting.
  Before saving or sending anything, the command checks that the requested
  value has a mode command. It rejects actions, unsupported settings,
  stored-only settings and any other value it cannot send. For a
  configuration setting it names `settings send-group`, which shows all values
  of the group, the exact bytes and a warning before it sends anything, like the
  group's Apply button in the GUI.
* When a program that was already waiting for the device lock learns that the
  previous holder died, `App::log` gets an entry that says so and advises to
  switch the printer off and on if the next printout is wrong.

### Settings files

Windows profiles live in `%APPDATA%\Wrongta`. Other hosts use
`$XDG_CONFIG_HOME/wrongta` or `~/.config/wrongta`. An empty or relative
variable is ignored, and the last fallback is a relative `wrongta` folder.
The file name is `RongtaUSB_PORT_<token>.ini` when the token contains at most
96 characters from `[A-Z0-9-.]`. Other names use
`<readable prefix>~<16 hex FNV-1a of the port name>.ini`.

The app tries the current profile, legacy names, `default.ini` and
built-in defaults in order. It checks the v0.2.0 instance file with
`&` replaced by `_` for `ID-` tokens containing only `[A-Za-z0-9-.&]`.
For a connected printer it also checks the legacy file for its USB
instance, even when its current name uses `SN-`. It never reads
`%APPDATA%\Rongta`, the folder of v0.3.0 and earlier, because Rongta's own
programs may use it too.

A saved profile is the only copy of values the printer cannot report back,
so a save never leaves half a file and never drops content unseen:

* **Atomic save.** The new content goes to a temporary file in the same
  folder, is flushed to the disk and renamed over the old file. Another
  program finds either the old or the new content.
* **Reading.** Files may have up to 1 MiB, in UTF-8 or in UTF-16 with a byte
  order mark. A line with other bytes loses only its own value. An access
  that Windows refuses because another program holds the file is repeated for
  about 0.3 s.
* **Refusal.** A file that exists and cannot be read is never replaced, also
  not by an import or a reset. If the printer has no file of its own yet and
  the profile it would inherit cannot be read, the save is refused too.
* **Backup copies.** Before a save replaces a file that was not read whole or
  is not the one that was loaded, the old file is kept as `<name>.bak-1` to
  `.bak-5`. An identical copy is used again, and the oldest is replaced when
  all five exist. A copy can contain the Wi-Fi key.
* **Merge.** Values that another program changed in the file since it was
  loaded are kept, unless they were changed here too. An import or a reset
  replaces the whole profile and keeps a copy instead.
* **Lock.** Reading, merging and writing happen under a file lock on `.lock`
  in the settings folder, so two programs that save at the same moment keep
  both changes. A save waits up to 3 s and then fails without changing
  anything. The system releases the lock when a program ends or crashes. If
  the folder allows no lock, the save goes on without one. Version 0.4.0 does
  not know the lock.
* **Access.** On Unix, new profiles and files that were asked to hold secrets
  are created for their owner only (mode 0600). On Windows they take the
  access rights of the folder.

When Wrongta runs as administrator and other programs of the same
user do not (a split token), it uses the user's ordinary rights to
create `%APPDATA%\Wrongta` and to read and replace settings files during a
save. Otherwise, any program running as that user could redirect the folder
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
Profiles are loaded with the process's rights. With UAC off or
without elevation, Wrongta writes profiles with the process's rights.
In that case a link stays a link and its target is replaced, and a read-only
file is refused.
The restriction never applies to reports, machine-wide settings or
exports to paths the user enters.

### Queue settings

The GUI and CLI use INI profiles for application settings. They no
longer synchronise with the old registry store or use `.lastsync`
snapshots. Windows keeps nine document settings in the queue's print
ticket. `rongta-app` saves the resulting DEVMODE with `SetPrinter`
at level 9 for the current user or level 8 for the default for every
user. If a user has settings of their own for the queue and they cannot be
read, a change for that user is refused, because it would build on the wrong
values. Cash drawer and panel button settings are printer properties
shared by every user. The app uses `MSFT_PrinterProperty` to change them.

### Network printers

`net::NetBackend` prints to addresses the user entered, by raw TCP on port
9100 unless the address names another port. Port names have the form
`tcp:<host>:<port>`, so profiles and locks never meet those of USB printers.
There is no search for printers. It has not been tested with the Ethernet
interface of an RP332. It differs from USB in these points:

* The device lock covers only Wrongta programs on this PC. Print jobs from
  Windows queues and other PCs go unnoticed.
* Whatever answers at the address gets the data. There is no identity to
  check.
* A successful write means that this PC accepted the data. Data goes out in
  pieces of 4096 bytes, and each one must be accepted within the timeout.
* Closing waits. If a socket is closed while it holds unread input, the
  connection is reset, and the printer may then discard print data it has not
  read yet. The backend says that no more data follows and reads the
  printer's answers until none has come for 250 ms or the timeout is over.
* The Ethernet settings can cut off the connection they arrive on, so `App`
  refuses configuration groups for these printers. It also refuses to replace or
  clear their stored logos.

Only the CLI offers network printers (`--host`). The GUI lists USB printers.

### Printing through a queue

`raw_queue::send` hands prepared bytes to a Windows queue as one RAW document,
which the driver leaves unchanged. `QueueBackend` gives `App` the same path.

* Windows prints one document after the other, so this path needs neither the
  device lock nor the idle check. It also reaches printers that this PC does not
  see on USB.
* A queue gives no answers. Success means that Windows took the document. It can
  still wait, or stop because the paper is out.
* If Windows does not take the whole document, it is cancelled, because half an
  image would leave the printer waiting for the rest.
* The calls to Windows have no time limit.
* The queue can belong to any printer, so `App` refuses configuration groups and
  stored logos here too.

The CLI offers it as `--queue`. It has not been tested on Windows.

## GUI (`wrongta-gui`)

An `egui`/`eframe` program over `rongta-app::App`. It calls itself "Wrongta
Printer Tool", because it is this project and not Rongta's software. "Rongta"
stays where it names the printers, the driver "Rongta Receipt 80mm" and other
Windows objects.

### Structure

The window has a title row, six tabs, the printer list and one page. `Tab::ALL`
is the list of tabs. A page is one of two kinds:

| Kind | Where | Pages |
|------|-------|-------|
| The window's own | `gui/dashboard.rs`, `settings_page.rs` with `queue_panel.rs` and `logos.rs`, `status_page.rs`, `windows_page.rs`, `log_page.rs` | Dashboard, Printer settings, Printer status, Driver and queues, Activity |
| Listed | `pages/`, registered in `page_host::pages()` | everything under Print, Copy a setup, Printer does not print, Support report, Waiting documents |

* **A listed page never opens a printer.** It gets a `PageEnv` with what it may
  read and returns `PageAction`s, such as "send these bytes", which the window
  carries out. A page can therefore be tested without a window, and only
  `gui/operations.rs` starts work on a printer. `Worker` runs a page's own slow
  work, such as reading a file or the documents of a queue, on another thread.
* **One list of places.** `gui/places.rs` lists every page and every tab inside
  the printer settings. The self-check and the layout tests use it, so a new page
  cannot be forgotten.
* **Jobs.** Device I/O, refresh and Windows tasks run on worker threads, one
  operation per device at a time. A panic in a job is reported and not fatal.
* **Small windows.** Below 760 x 460 points the tabs and the printer list become
  drop-down lists and the page scrolls as a whole. The window can be 900 x 560
  points at the smallest, so this happens with a larger text size
  ([rule](ui-readability.md#text-size-rule)).

### Printers

Each entry of the list shows the printer's Windows queues with their current
names, its Windows USB port and its serial number. A queue belongs to the printer
whose USB port it prints to and is never matched by name, so a renamed queue shows
its new name after Refresh. Printers that share a serial number are marked.

`--port NAME` selects a printer at the start. It takes the port name, the Windows
port (`USB001`) or the name of a queue. The property page and `wrongta-tool gui`
use it.

### Settings and files

* Import shows what the file would change, merges it into the editor and saves
  nothing. Defaults changes the editor only. Save writes only what was changed in
  the window. Save and Load need a selected printer, so `default.ini` cannot be
  edited here. Switching printers with unsaved edits asks first.
* Files whose name has no folder go to the user's Documents folder (known-folder
  API), never to the folder the program was started in. Reports, setups and the
  saved activity get a free name (`-2`, `-3`). The export asks before it replaces a
  file and leaves out the Wi-Fi key unless "Export secrets" is ticked. There is no
  file dialog: paths are typed, pasted or dropped on the window.
* "Copy a setup" uses the same `backup` text as the CLI. What it loads becomes
  unsaved edits.
* On the Windows queue settings tab, "Save for me" updates personal
  preferences. "Save for every user (administrator)" elevates only
  `%ProgramFiles%\Wrongta\wrongta-tool.exe` to change queue defaults or
  printer properties. Before launch, the GUI applies the same checks to
  the folder and executable as the Rongta property page does when opening
  the GUI. The GUI reads the settings back after saving.
* While the GUI is elevated and the user's other programs are not, it neither
  opens nor saves designs, and it neither uploads nor clears logos. Both live in a
  folder that those programs could redirect.

### Windows tasks

* "Install driver + create queues" compares the printer list with a new one and
  runs the installer of the CLI. It cannot be pressed without administrator rights.
  "Remove all Rongta queues" asks first. A line about an old port monitor appears
  only when one is left over.
* The window stays open until an installation, a removal or a write to the printer
  has finished, and `wrongta-tool` holds back Ctrl+C meanwhile, because the
  installer may have to start the Print Spooler again. Windows gives a
  closed console only a few seconds. End task, a crash or a shutdown can
  still interrupt the work. Run `net start spooler` if printing has stopped
  afterwards.
* The Activity log holds the last 2000 entries. The bytes of a print with a Wi-Fi
  password are not shown there.
* At start-up the GUI, like `wrongta-tool`, restricts run-time DLL loading
  to System32 (`SetDefaultDllDirectories` + `SetDllDirectoryW("")`). If an
  OpenGL driver ever fails to load, check this first
  (`rongta_driver::harden_dll_search`). Failures of those two calls are
  ignored, leaving the default search order.
* If the window cannot open and nobody can read a console, a message box says why
  and names `wrongta-tool`. Exit status 1 covers this and a wrong argument.

### Without a printer

The GUI builds and runs on Linux and macOS for development. The x86 programs
refuse to run under WOW64.

* `--demo` has made-up printers and queues, and a list for the state they report,
  such as paper out. Saving still writes real settings files, and the Windows
  pages still act on the real system.
* `--self-check` draws every place and dialog once without a window. A failure is a
  panic with exit status 101.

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
   if none are detected. The impact printers RP76, RP76II and RP76III get no
   driver and no queue, because the drivers send thermal raster commands.
   Review each installed driver as described under
   [Installed drivers](#installed-drivers). Check the owner and DACL of the
   driver directories on every run. If drivers are missing, also check the
   shared files and any pending UniDrv replacements in `3\New` before writing
   driver files.
3. Stage the generated `WRONGTA_*.GPD` files and missing dependencies in
   the spooler's driver directory. Reuse identical Wrongta files and
   reject conflicting copies. Back up existing version-3 files named by
   the driver in a `driver-backup-<pid>-<ns>` folder with the install
   directory DACL.
   Register each driver with `AddPrinterDriverW` and verify its registration
   and files. On failure, attempt to remove the affected new driver and
   [restore changed files](#restoring-shared-files). Cleanup removes only
   staging files written by this run. A failed driver step stops installation
   before queue setup.
4. Remove `HKLM\SOFTWARE\wrongta\Ports` in the 64-bit registry view.
   Development builds after v0.3.0 used this key for port records.
   `rongta_monreg::legacy::remove_legacy_ports` refuses registry links and
   unexpectedly large or deep trees, checks that the key is gone and reports the
   removed names. The parent key and USB ID list remain intact. Failure
   produces a warning and queue setup continues.
5. Require a valid Windows USB port for each printer. Keep an existing Rongta
   queue on that port or create one with `AddPrinterW` if none matches. A
   queue that Windows is still deleting does not count. Only moves confirmed
   at the CLI prompt change existing port assignments. Queues on legacy
   `RongtaUSB PORT:` ports stay in place. Warn when a new queue uses the 80 mm
   driver only because the printer model is unknown, and when a kept queue
   uses a driver for another paper width or dot density than the printer has.

Only one installation or removal runs at a time, across all sessions. A
second one changes nothing and says so. The mutex `Global\Wrongta-Installer`
is open only to SYSTEM and Administrators. It prevents accidents and is no
security boundary: if the mutex cannot be used, or an account other than
SYSTEM and Administrators owns one with this name, the installation continues
without it.

### Installed drivers

The installer never replaces an installed driver. Windows removes a driver
only when no queue uses it, and deleting a queue loses its name, sharing,
permissions and settings. `installed::review_driver` therefore compares each
installed driver with this version and keeps every one that works:

| Installed driver | Result |
|------------------|--------|
| The registration names exactly the expected files, and the generated files match byte for byte. | Kept. |
| Only the GPD differs, and its hash is in `published::PUBLISHED_GPDS`. | Kept, with a warning that later changes to the driver are not active. |
| Anything else, including the drivers of v0.2.0 and v0.3.0. | The installation stops. |

* The UniDrv files must carry a valid Microsoft signature and match the
  processor architecture. They are not compared by hash, because Windows
  updates replace them.
* A driver with the optional UI plug-in and one without it both count as
  intact. The plug-in DLL is not compared with the package, because it
  differs in every build.
* The GPDs of v0.2.0 and v0.3.0 have no InputBin feature. Windows 11 26H2
  cannot create a queue with them (error 1003).
* The error names each difference and the queues that use the driver. If only
  a shared Windows file is wrong, it advises against removing the driver,
  because that would not help.
* A driver that differs is only a warning when no printer is connected and no
  queue uses it.
* A file that another program holds is tried again for 3 seconds.

### Changing a generated driver

The bytes of the four generated GPDs are frozen. A test compares their
SHA-256 with `PUBLISHED_GPDS`. The GPD is generated from `SETTING_DEFS`, so a
changed label, default, option or command of a queue setting is enough to
make it fail. Help texts are not part of the GPD.

A change has this price:

* Every PC with a published driver keeps the old GPD. The new one arrives only
  after all queues with the driver and the driver itself are removed.
* An installer from before the change refuses the new driver, so going back
  to an older version costs the queues too.

If a change is worth it, add the new hashes with the version that will
publish them to `PUBLISHED_GPDS`, keep the old entries and describe the
upgrade in [windows-integration.md](windows-integration.md#upgrading-from-v040).
Without its old entry, a driver counts as changed by somebody, and the next
`install` stops on that PC.

A second test pins the INI of the UI plug-in. `review_driver` knows no older
INI, so a change stops the next `install` on every PC that has the plug-in.

### Restoring shared files

When a shared version-3 file changed during the add, the installer writes the
saved bytes to a new file and renames it over the changed one, so an
interruption never leaves half a file. For a file in use, it stops the
Print Spooler and tries for 5 more seconds. Then it renames the file aside,
puts the saved copy in its place and has Windows delete the old one at the
next restart. If the spooler cannot be stopped, the installer renames the
file aside while the spooler runs and asks for a restart of Windows.

Once Windows accepts the stop request or reports that the service is already
stopped, recovery always attempts a restart, even if the wait times out or
the restore fails. The backup folder is kept after a failure.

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
path requires no signed catalog for Wrongta, so [signing is
optional](../README.md#code-signing). The driver cannot be distributed through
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

The `uninstall` command lists every local queue using a Rongta driver, asks,
and attempts to remove them all. It opens each with `PRINTER_ALL_ACCESS` and
reports partial results. `--monitor` and the report of a set USB flag follow in
any case. It cancels no print job, so a queue with jobs can stay listed until
they are gone, and it reports such a queue as not finished. Printers of
Remote Desktop clients are left alone. Drivers, program files, settings and
USB flags remain in place.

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
* Orientation offers portrait and landscape. Paper Source has the single
  option "Automatic", because `AddPrinter` fails with error 1003 without an
  InputBin feature.
* Every paper size is 26182 dots long. That is 3.28 m at 203 dpi and 3.69 m
  at 180 dpi. Longer output continues on a new page, with a feed and a cut
  in between as Paper Cut says.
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
  accepts a single valid legacy `RongtaUSB PORT:` name. For pooled queues,
  remote connections and unresolved ports the page says why it cannot show
  settings, and its list stays empty. If the connected printer has a known
  USB ID that nobody has allowed, the page names the command that allows it.
* The page lists settings from the current user's INI profile and omits
  queue settings and actions. When the profile is editable, the page
  directs users to the Windows queue settings tab in the Wrongta Printer
  Tool. Settings without a working command on the RP332 cannot be changed,
  and the Wi-Fi key row shows "(not stored)".
* `rongta_app::save_port_setting_for` starts from the file as it is at that
  moment, validates the edit and preserves the other settings. It rejects
  secrets, queue settings and actions, and refuses to rewrite a profile that
  was not read whole. A profile under a v0.2.0 name is first saved whole
  under the current name.
* OK and Apply also store a value that was typed without pressing Set. If the
  value is invalid, the property sheet stays open. Selecting another row asks
  what to do with it.
* "Open full tool" launches only `%ProgramFiles%\Wrongta\wrongta-gui.exe`
  (known-folder API) with `CreateProcessW`, using the absolute path and the
  install folder as working directory, and passes `--port` with the printer's port
  name. An installed GUI of v0.4.0 does not know that option and is started without
  it. Before that, the folder and exe must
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

`wrongta-tool --help` lists the commands and the README explains them. The parts
of the program:

| Module | Purpose |
|--------|---------|
| `cli` | The command line with all help texts. `Command::accepts` says for each command which options for the choice of a printer it can use. The match has no default, so a new command has to decide. |
| `target`, `select` | The printer: one on USB (`--port`, `--id` or the only one), `--host`, `--queue` or `--simulate`. |
| `commands` | One module per group of commands. |
| `delivery` | The last step of every command that sends data: send, or write to a file (`--output`), or list (`--dry-run`), or draw (`--preview`). |
| `safety`, `ask` | The [check of raw data](#checks-on-a-finished-stream) and the questions on the terminal. |
| `output`, `json`, `error` | Text or one JSON document, and the exit status. |

* **Nothing is ignored.** An option that a command cannot use is an error with exit
  status 2, and nothing is done. A global option that is silently dropped would
  print on the wrong printer. No argument of a subcommand may have the name of a
  global option, which a test checks.
* **Exit status.** `error::Kind` maps every failure to 1 (other), 2 (usage or no
  confirmation), 3 (no such printer), 4 (busy, not ready, no answer) or 5
  (administrator rights). `check` uses the codes 0 to 3 of monitoring systems, also
  for a wrong option.
* **Questions** are asked only when input and output are terminals. Otherwise a
  command that would ask stops with 2 unless `--yes` or its own option is given.
  `install` is the exception: it answers its questions with no and goes on.
* **JSON** has `schema` 1, `ok`, `notes`, `warnings` and `error`. Letters outside
  ASCII are escaped, because Windows PowerShell 5.1 reads the output of programs in
  the console's code page. `emulate` and `check --watch` print one document per
  line.
* **Secrets** need an option (`--with-secrets`), and a password can come from
  stdin.
* **Files** (`files::replace`) are replaced in one step by a new file and keep
  their access rights. On Windows a file with an access list of its own is
  written in place instead, because a new file would get the list of the folder.
  A read-only file is refused. A device such as `NUL` is written directly.
* `gui` starts `wrongta-gui` from the tool's own folder or from
  `%ProgramFiles%\Wrongta`, on Windows never through `PATH`.
* `emulate` is a network printer for trials. It listens on this PC only by default,
  accepts at most eight connections at a time and does not model an RP332.
* `docs/examples` is compiled into the program, and `examples` writes it out. The
  tests print every example.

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
* Each USB device that does not answer the ID request can delay every
  enumeration by about 3 s, including when the property page looks up a USB port.
  The check before each command asks such a device only every 30 s.
* A USB device chooses the text in its device ID. Hidden characters are
  removed or made visible, so the text cannot reorder or split the line it is
  shown in.
* Raw TCP printing has no authentication and no encryption. Whatever answers
  at the address receives the print data.
* `wrongta-tool emulate` accepts connections without authentication. It listens on
  `127.0.0.1` unless the user names another address, and then warns. It shows and
  saves what it receives, passwords in Wi-Fi codes included.
* Raw data from a file or from another program can hold commands that change the
  printer. The [guard](#checks-on-a-finished-stream) finds the known ones. Values in
  a receipt template cannot send commands, and a template can only read pictures from
  its own folder and the folders in it.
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
  remains readable. Current INI profiles and their `.bak-N` copies can also
  contain the Wi-Fi key in plain text. Exports and backups contain it only when the
  user asks for that.
* Release binaries are unsigned unless signing is configured in CI. The README
  explains [when signing matters](../README.md#code-signing). The separate
  tag-only `sign` job in the `release-signing` environment never
  checks out or builds code and treats the build's packages as hostile
  input (only the expected regular files are accepted, and the signed zips
  are rebuilt from a fixed file list). Its limits: it only supports a PFX,
  which since June 2023 cannot hold a publicly trusted code-signing key; the
  decoded key is on disk while an unpinned `osslsigncode` is installed with
  `apt` and run; and the environment protects the key only if it is
  restricted to `v*` tags with required reviewers and `v*` tags are
  protected by a ruleset. Verify `SHA256SUMS.txt` or the build-provenance
  attestation (best-effort; it can be missing). Without a certificate the job
  passes the packages on unsigned, unless the repository variable
  `SIGNING_REQUIRED` is set to anything other than `false`.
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

All targets compile the full workspace.

`tools/windows_resources.rs` gives both programs a version resource and a
manifest with `asInvoker`. `wrongta_ui.dll` has neither. With the manifest,
Windows does not redirect writes of the 32-bit build to the VirtualStore.

## Continuous integration

`.github/workflows/build.yml` runs for pushes to `main`, `v*` tags, pull
requests and manual starts. The Rust and `cargo-xwin` versions are pinned.

| Job | Runner | Work |
|-----|--------|------|
| `test` | Linux | Python tests of `tools/`, `cargo test --workspace`, `cargo lint`. For a tag it first compares the tag with the version in `Cargo.toml`. |
| `windows-test` | Windows | `cargo test --workspace` and `cargo lint` |
| `registry-test` | Windows, elevated | the [gated tests](#testing) |
| `build` | Linux | x86, x64 and ARM64 packages, after `test` |
| `smoke-test` | Windows x64 and ARM64 | starts the packaged programs, after `build` |
| `sign`, `release` | Linux | only for `v*` tags, after all other jobs |

* `cargo lint` is an alias in `.cargo/config.toml`. Compiler warnings and
  Clippy's correctness and suspicious lints are errors. Style, complexity and
  performance lints are off. On another system,
  `cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc`
  checks the Windows-only code. CI does not run rustfmt.
* `tools/check_pe.py` checks every shipped binary: the processor type,
  ASLR, no-execute data, the CFG bit, `DependentLoadFlags` 0x800, no delayed
  imports, no static import of a known C/C++ runtime DLL, and the
  subsystem. `wrongta_ui.dll` must have exactly its two exports, and the
  programs an `asInvoker` manifest and the version of the release. The list
  of runtime DLLs is a denylist, so an unknown DLL outside Windows passes.
* `tools/smoke_test.sh` checks the checksums of the package and starts the
  programs without a printer. The x64 and ARM64 programs run natively. The
  x86 programs run on 64-bit Windows, where the test expects them to refuse.
  For x64, the job also loads `wrongta_ui.dll`.
* The PDB files are kept as the separate artifact `symbols-<arch>`. They are
  not part of the package or the release, and GitHub deletes them after a
  while.
* A tag must be `v` plus the version in `Cargo.toml`. A tag with a hyphen,
  such as `v0.5.0-rc.1`, becomes a pre-release.
* `advisories.yml` compares `Cargo.lock` with the published vulnerabilities
  once a week. It is separate so that a new advisory never blocks a build.
  GitHub disables the schedule after 60 days without activity in the
  repository.
* Dependabot opens one pull request a month for the actions and one for
  `Cargo.lock`. The pinned tool versions are changed by hand.

## Testing

* **Host tests** (`cargo test --workspace`) need no Windows and no printer.
  They cover identity parsing and conflicts, 1284 answers, port naming,
  ESC/POS encoding, decoding, the stream guard and the preview, status
  decoding, the settings and INI model, profile files, network printing with
  a local listener, image conversion, GPD commands and complete print jobs
  built from the GPD, the review of installed drivers, queue planning, legacy
  registry cleanup, and OEM UI port policy and page ownership. The
  `rongta-monreg` tests also check the source for code that writes to the old
  `Ports` key.
* **Tests of the CLI** (`crates/rongta-tool/tests`) run the real program with
  simulated printers, the emulator and a settings folder of their own. They check
  the bytes it sends, its output and its exit status, and print every template of
  `docs/examples`.
* **Tests of the GUI** drive the real window without a display, through the names
  that a screen reader gets. `window_tests` print from every page and compare the
  bytes. `layout_tests` check that every control can be reached and has a name in
  the smallest window and at every text size. `picture_tests` draw every place, and
  save the pictures when `WRONGTA_SHOTS` names a folder.
* **Tests on Windows** without a gate cover USB I/O with named pipes in place
  of a printer, and the device lock with several holders and with a holder
  that dies.
* **Gated Windows tests** need an elevated administrator and do nothing
  unless their variable is `1`. CI sets the variables only on its own
  runner, and `tools/expect_tests.sh` fails the job when a test did nothing.

  | Variable | Test |
  |----------|------|
  | `WRONGTA_REGISTRY_IT` | removal of the old `Ports` key and of old Wi-Fi keys, and the trust rules for the USB ID list. Writes to `HKLM`. |
  | `WRONGTA_USER_RIGHTS_IT` | saving settings files with the user's ordinary rights, and refusal of links and network folders |
  | `WRONGTA_INSTALLER_IT` | the installer's file, permission, restore and lock code, only below the temporary folder |

* **On a printer**, v0.4.0 was tested successfully on Windows 11 26H2 (x64)
  with two USB-connected Rongta RP332 printers: driver installation, one queue
  per printer on its Windows USB port, printing through both queues, the settings
  app, queue settings for the current user and for every user, the cash drawer
  and panel button settings, the paper save and print width mode groups, and
  [stored logos](#stored-logos) on one RP332.
  With the RP332 queue empty, the status query (`DLE EOT` 1 through 4)
  reported "online" with paper loaded and "offline, paper out" after the
  roll was removed. With the cover open, `DLE EOT 1` reported "offline".
  Direct access always uses overlapped I/O, so the status queries, the
  configuration groups and the logo uploads exercised it as well.
* **Nothing newer than v0.4.0 has run on a printer.** No test installs a
  driver or creates a queue, neither on the host nor in CI.

The README lists [what has not been tested
yet](../README.md#not-tested-yet). For this document the open points are
mainly:

* the length-prefix rules and the second request for 1284 IDs, cancelling a
  blocked write and partial-write counts;
* `DeviceLock` across sessions and the installer lock;
* installing over v0.4.0 or a driver of an older published version, restoring
  shared driver files, warnings for unmatched queues and moves between USB ports;
* the OEM UI page and its GUI launch with pinned handles;
* the exact feed and cut order on several pages, the 58 mm and 76 mm paper
  sizes and the spacing of blank bands. Jobs through both queues printed;
* barcode, QR and PDF417 sizes, code pages, the buzzer, the drawer commands
  sent without a queue, images on narrow paper and network printing;
* RAW documents through a queue, the list of waiting documents, and restoring the
  settings of a queue from a file;
* the GUI on Windows after its reconstruction: fonts, clipboard, dropped files,
  screen readers and the message box when OpenGL is missing.

The README has the steps of [a hardware test
session](../README.md#a-hardware-test-session).

## Known follow-ups

These points need a hardware test, a [driver change](#changing-a-generated-driver)
or both. The settings' help texts mention the ones a user can notice.

| Point | Present state | Needed |
|-------|---------------|--------|
| Buzzer option | "Short beep" sends `ESC B 1 50` and "Long beep" `ESC B 3 120`. Rongta documents 1 to 9 for both values. | test, then a driver change |
| Code page option 17 | It is labelled "PC866 (Cyrillic #2)". Rongta's tables have WPC1253 (Greek) as 17 and PC866 as 7. | test with the code page sheet, then a driver change |
| Chinese mode default | It is on, and the printer stays in it after a job. Accented letters of other programs can then print as Chinese characters. | driver change |
| Left margin | The page keeps its width, so the right edge is cut off by the size of the margin. | driver change |
| Page length at 180 dpi | All variants use 26182 dots, so a page is longer at 180 dpi than at 203 dpi. | driver change |
| Replacing a driver in place | The installer cannot do it, so every driver change costs the queues. | test on Windows |
