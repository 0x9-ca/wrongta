# Design

## Goals

1. Reimplement the Rongta-specific code in Rust for x86 (32/64-bit) and ARM64
   Windows.
2. Fix the inability to use multiple identical USB printers.
3. Keep the Microsoft-supplied printing components (UniDrv) where they are
   not Rongta code.

Version note: "v0.2.0" in this document means the release tagged `v0.2.0`.
The workspace version is still 0.2.0, so current builds also report 0.2.0
(`rongta-tool --version`); behaviour described as "v0.2.0 and earlier" is
that of the tagged release, not of these builds.

## Why a port monitor and not a kernel driver

The original USB path is entirely user mode: `RongtaUSBMon.dll` is a port
monitor and `ToolUseDll.dll` opens the `usbprint.sys` device interface with
`CreateFileW`. Reimplementing it in Rust does not require a kernel driver.

## Crate map

```
rongta-usb       device enumeration, identity, overlapped I/O, device lock
rongta-escpos    ESC/POS encoding and status decoding
rongta-settings  settings table, ESC/POS encoding, INI persistence, GPD model
rongta-app       application state shared by the front ends (backend trait)
rongta-monreg    monitor constants, port-name/setting validators, registry (rlib)
rongta-mon       MONITOR2 port monitor (cdylib only)  -> rongta_mon.dll
rongta-driver    UniDrv GPD generation and Windows driver/queue installation
rongta-ui        OEM UI plug-in for Windows properties -> rongta_ui.dll
rongta-tool      CLI + monitor/driver management     -> rongta-tool.exe
rongta-gui       egui desktop application            -> rongta-gui.exe
```

`rongta-mon` is a `cdylib` and nothing links it. Everything the other crates
share with the monitor (monitor name, DLL name, registry key, `PortConfig`,
validators and the registry helpers) lives in the `rongta-monreg` rlib, so
`InitializePrintMonitor2` is exported by `rongta_mon.dll` only.
`rongta_ui.dll` exports only `DllGetClassObject` and `DllCanUnloadNow`.

## Stable device identity (`rongta-usb`)

The original code addressed printers by VID/PID, then took the first matching
device interface path. The replacement computes an identity per device:

1. `SN` field of the IEEE-1284 device ID, queried from `usbprint.sys` with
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
* caches the last good ID per interface path, tagged with the device's
  `DEVPKEY_Device_LastArrivalDate`. A transient failure reuses the cached ID
  only for the same arrival, so the identity does not flip between Serial
  and Instance, and a different device plugged into the same port never
  inherits a stale serial. Limits: when the arrival date is unavailable (or
  not a FILETIME) nothing is cached, so a transient failure still flips the
  identity to Instance; the cache is per process (the spooler, the GUI and
  the CLI each have their own); it is pruned at every `enumerate()` to the
  paths seen; and a successful answer without an `SN` field is used as is,
  never replaced by a cached serial.

Every `enumerate()` queries the 1284 ID of every matching device, so a
device that does not answer adds up to about 3 s (1.5 s, retried once). The
monitor enumerates in `EnumPorts`, `OpenPort`, `StartDocPort` (while holding
the port's state mutex) and XcvData `AddPort`. Each `rongta-app` device
operation enumerates once (the identity check after opening, inside the
device lock). The CLI also enumerates once beforehand to select the
printer; the GUI uses the list from its last Refresh.

Only `usbprint` interfaces whose VID/PID is in `usb_ids::KNOWN_USB_PRINTER_IDS`
are enumerated. The 33-entry table is the 32 IDs from the original `ToolUseDll.dll` plus
`0DD4:F10D` from the original ARM64 `RongtaUSBMon.dll`, and includes some IDs of other brands (for example `04B8:0202`,
`0A5F:00DC`), which are therefore treated as Rongta printers too.

The identity is the port name suffix: `RongtaUSB PORT:SN-<token>` or
`RongtaUSB PORT:ID-<token>`. Token rules:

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
* Identities and port names are compared exactly (case-sensitively) in the
  identity code. Registry keys, `EnumPorts` de-duplication, legacy-name
  recognition and the installer's queue/port matching compare
  case-insensitively (see `windows-integration.md`, "Ports").

If two connected devices report the same serial, or serials whose port names
differ only in letter case (registry keys and NTFS names are
case-insensitive), both fall back to their Instance identity and are flagged
`serial_conflict`. This also catches two sanitized tokens that collide. A
cloned or constant serial can therefore never steer one printer's jobs to
another, and no two devices *connected at the same time* share a registry
key. The check cannot see stored records of absent printers: a printer
reporting `AB12` connected while port `SN-ab12` exists only in the registry
gets port `SN-AB12`, which opens the same key, and `install` then overwrites
its `Identity`/`DevicePath`, after which the `SN-ab12` queue can resolve to
that printer.

`enumerate()` always returns *all* matching devices, with unique ids and port
names. Nothing in the API is "first match"; callers select by identity or
port name.

## I/O

`Connection` opens the device with `FILE_FLAG_OVERLAPPED` and one
manual-reset event per connection, reset before every request. Every request
goes through a single helper. It issues the request, waits with a bounded
timeout and, on timeout, calls `CancelIoEx` and then always reaps the request
with `GetOverlappedResult(bWait = TRUE)` before returning. The kernel
therefore never references a stack `OVERLAPPED` or a caller buffer after the
call returns. Timeouts are saturated to `[1 ms, INFINITE - 1]`.
`write_all_counted` reports the bytes actually transferred, even on error.
A single `write`/`read` returns a partial count when a timeout follows a
partial transfer.

## Concurrency: the device lock

`usbprint.sys` gives no opener exclusivity, so the monitor (from
`StartDocPort` to `EndDocPort`), the GUI and the CLI (for each device
operation) serialize through `DeviceLock`:

* a named mutex `Global\RongtaUSB-Device-<16 hex FNV-1a-64 of the lowercased
  interface path>`;
* DACL `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;IU)(A;;0x00100001;;;AU)`,
  so non-elevated front ends can open it with `SYNCHRONIZE |
  MUTEX_MODIFY_STATE`;
* `WAIT_ABANDONED` counts as acquired, and `Duration::ZERO` means "try once";
* a helper thread owns the mutex, so the guard can be dropped on any thread.
  The spooler does not promise to call `StartDocPort` and `EndDocPort` on
  the same thread.

The monitor waits up to 15 s and otherwise fails `StartDocPort` with
`ERROR_BUSY`, so the spooler retries. The lock is cooperative and any local
user can hold it, or create an object with its name first, so it must never
stop printing: after two consecutive timeouts on a port, and at once when
the lock cannot be opened (access denied, name taken by another object
type), the monitor prints the job without the lock.

* The timeout counter saturates and is reset only when the lock is taken.
  While the lock stays held, every later job therefore waits one 15 s
  timeout and then prints unlocked (no further `ERROR_BUSY`). Each wait
  blocks a spooler thread inside `StartDocPort` while holding the port's
  state mutex.
* The counter lives in the per-handle `PortState` and starts at 0 at every
  `OpenPort`. The two-wait bound assumes the spooler keeps the port handle
  open across `StartDocPort` retries; if it closed and reopened the port, a
  job would fail with `ERROR_BUSY` every time. This has not been observed on
  Windows.

The front ends fail closed: they wait up to their I/O timeout and then report
"busy" (timeout) or "cannot lock <port>: ..." (any other error, such as a
squatted name), with no unlocked fallback. A local user can therefore block
the GUI and CLI for as long as they hold or squat the lock.

## Port monitor (`rongta-mon`)

* Exports `InitializePrintMonitor2` only. It checks `MONITORINIT.cbSize`
  and refuses non-local (clustered) spoolers (`bLocal == FALSE`): the port
  store is the local HKLM key shared with the GUI, the CLI and the OEM UI, so
  `hckRegistryRoot`/`pMonitorReg` are not used.
* `MONITOR2` and `MONITORINIT` match `winsplp.h` exactly, with
  compile-time size checks. Implemented callbacks: `EnumPorts`, `OpenPort`,
  `StartDocPort`, `WritePort`, `ReadPort`, `EndDocPort`, `ClosePort`,
  `SetPortTimeOuts`, `XcvOpenPort`, `XcvDataPort`, `XcvClosePort`,
  `Shutdown`. `SetPortTimeOuts` only validates the handle and ignores its
  `COMMTIMEOUTS`: the I/O timeout always comes from the port's registry
  `Timeout`. The obsolete `AddPort`, `AddPortEx`, `ConfigurePort` and
  `DeletePort` slots are NULL, as the MONITOR2 contract requires, and no
  monitor UI DLL is shipped (`MonitorUI` returns `ERROR_INVALID_PARAMETER`),
  so the Windows Add/Configure/Delete Port dialogs are not supported for
  this monitor. The exact message Windows shows has not been observed. Ports for connected printers appear automatically, and
  administration goes through XcvData or `rongta-tool` (`ports delete`
  removes a configured port that no queue uses).
* Every entry point runs inside `catch_unwind`. A panic gives
  `ERROR_INTERNAL_ERROR` (NULL from `InitializePrintMonitor2`, FALSE plus
  `SetLastError` from BOOL callbacks). Allocation failure, stack overflow and
  a panic during unwinding are not panics that can be caught: they abort
  `spoolsv.exe`.
* Port and Xcv handles are keys into handle tables that hold `Arc`s. Handle
  values come from one process-wide counter (never an object address), so a
  closed handle never names a later port or Xcv object. Unknown or closed
  handles give `ERROR_INVALID_HANDLE`. Per-port state is behind a
  mutex, so `WritePort`/`ReadPort`/`StartDocPort`/`EndDocPort` on one port
  are serialized.
* `EnumPorts` reports the union of connected devices and registry-configured
  ports, deduplicated case-insensitively (the live spelling wins), and fills
  the caller-provided buffer with checked arithmetic.
* Port resolution at `StartDocPort`, in order:
  1. a serial identity that exactly one connected device reports;
  2. an instance identity;
  3. the recorded `DevicePath`, only if the device there still carries one of
     the port's identities (this tells apart units with the same serial);
  4. an exact port-name match, or the name v0.2.0 and earlier gave the
     device's instance (`ID-5_2a5d1e1_0_2`, compared case-insensitively).

  Whether an instance identity belongs to a USB socket depends on the
  device (Windows behaviour, not verified with these printers): for a
  device without a USB serial-number descriptor (`iSerialNumber`), Windows
  derives the instance ID from the location (`5&...&0&N`) and it belongs to
  the socket. For a device that has one (and is not listed in
  `IgnoreHWSerNum`), the instance ID is that USB serial: it and the device
  path follow the unit to another socket, and clones that share a USB
  serial can collide. Composite devices take an instance derived from the
  parent. The statements below about sockets assume the location-based
  case.

  Instance identities and device paths can belong to a USB socket rather
  than to a printer, so for a port known by serial, steps 2 to 4 only accept a device
  that reports one of the port's serials. A device that reports another
  serial or none at all (no SN field, or a failed 1284 query) is skipped;
  the job waits and is retried rather than risk printing on another printer
  in the same socket. After a successful open only the device's instance identity is
  learned, never its serial: a serial seen on an instance-identified port
  may be shared by several units. A pinned path never overrides a serial
  after re-cabling. Learned identities and the device path are kept in the
  in-memory port state only: they are never written to the registry and
  are rebuilt from the port name, the stored `Identity` and the live device
  at each `OpenPort` (lost at `ClosePort` and at spooler restart).

  A port without a serial identity (`ID-...`, or a serial that was shared at
  install time) accepts any known printer at its instance or device path:
  for a location-based instance such ports follow the USB socket, not the
  unit, and print to a different printer plugged into that socket even if
  it has a unique serial (with a USB serial-number descriptor the instance
  follows the unit instead; see above).
* `StartDocPort` opens the spooler printer first, then takes the device
  lock and opens the device. `EndDocPort` closes the device, releases the
  lock and then calls `SetJob(JOB_CONTROL_SENT_TO_PRINTER)`. `OpenPrinter`,
  `SetJob` and `ClosePrinter` are the router exports of `spoolss.dll`
  (resolved at run time), not the `winspool.drv` client API, which would be
  an RPC back into the same spooler.
* `WritePort` reports the exact number of bytes sent. After a partial
  transfer it returns TRUE with that count, so the spooler resumes after
  them. When nothing was sent, the OS error code is passed through as is
  (for a device lost mid-job, whatever usbprint reports), a timeout gives
  `ERROR_SEM_TIMEOUT`, and `ERROR_DEVICE_NOT_CONNECTED` means only that no
  job is open on the port. `WritePort` never takes the device lock. The
  not-found mapping (`ERROR_DEVICE_NOT_CONNECTED` when no device resolves)
  and lock contention (`ERROR_BUSY`) belong to `StartDocPort`.
* At spooler start the monitor deletes stale plaintext secret values that
  older versions stored under any port, including port keys whose names the
  current validation rejects (each opened by its enumerated name).

### Registry layout

`HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor\Ports\<port>`
holds:

* `Identity` (REG_SZ, display form `serial:...`/`instance:...`; legacy bare
  instance strings are still read);
* `DevicePath` (REG_SZ, a `\\?\` interface path);
* `Timeout` (REG_DWORD, clamped to 100..120000 ms, default 3000);
* a `Settings` subkey with one canonical REG_SZ per non-secret setting:
  toggles `1`/`0`, numbers in decimal, text verbatim.

Every value is validated, and reads are type-checked and bounded. Port names
must be `RongtaUSB PORT:` followed by a token of `[A-Za-z0-9-_.&~]`, at most
200 characters in total. Malformed subkeys are ignored. Secret settings
(`wifi_key`) are never stored.

### XcvData

| Scope | Commands |
|-------|----------|
| Monitor (`,XcvMonitor RongtaUSB Printer Monitor`) | `MonitorUI` (always `ERROR_INVALID_PARAMETER`: no UI DLL), `PortIsValid`, `AddPort`, `DeletePort` |
| Port (`,XcvPort <port>`) | the above, plus `DevicePath`, `Identity`, `Timeout`, `PortSettings` (`id=value` lines) and each setting id |

* Non-empty input means "set".
* Sets, `AddPort` and `DeletePort` require `SERVER_ACCESS_ADMINISTER`;
  otherwise they fail with `ERROR_ACCESS_DENIED`.
* A secret id as a single command gives `ERROR_ACCESS_DENIED` (checked
  before the scope). Secret lines inside `PortSettings` input are skipped
  silently, so a full settings dump can be sent unchanged.
* Invalid values give `ERROR_INVALID_DATA`. An unknown command, an unknown id
  in `PortSettings`, or a port-scope command (`DevicePath`, `Identity`,
  `Timeout`, `PortSettings`, a setting id) on the monitor scope gives
  `ERROR_INVALID_PARAMETER`.
* `PortSettings` validates every line first and then stores the values one
  by one; a store failure part-way leaves the earlier values written.
* Sets do not check that the port is stored: they create its key (the kind
  of phantom key the OEM UI avoids).
* Input is capped at 64 KiB and decoded strictly from UTF-16LE.
* Xcv object names must be well-formed port names.
* `AddPort` of a name that differs only in case from a stored port gives
  `ERROR_ALREADY_EXISTS`.
* `DeletePort` removes the whole key tree, even while queues use the port
  (unlike `rongta-tool ports delete`, which refuses). If the port is not
  stored, it gives `ERROR_UNKNOWN_PORT`.

## Settings (`rongta-settings`)

The original configuration dialogs pushed commands through `ToolUseDll`. The
settings are now one data table (`SETTING_DEFS`) with a type, range, default,
GPD exposure and ESC/POS encoder per entry. The same table drives:

* the GUI widgets and the INI file,
* the ESC/POS stream sent by "Apply",
* the GPD features installed into Windows,
* the per-port registry values (monitor XcvData, OEM UI page, GUI and CLI).

Rules:

* **Stored-only settings** (`Apply::Stored`: Wi-Fi, network, serial, black
  mark, heat, `logo_slot`, `paper_save`, `auto_reprint`, `print_mode`,
  `auto_cut`) have no ESC/POS encoder. Nothing sends them to the printer.
  `auto_cut` is read only by `action_escpos` and by the GPD's default cut
  option, and neither sees a user's or port's value (see below).
* `paper_width` is encoded as the 203 dpi dot count (384/512/576) for every
  printer; the GPD's Paper Size, by contrast, uses the variant's dpi.
* **Action settings** (`cut_mode`, `feed_lines`, `buzzer`, `drawer_kick`) are
  never part of "Apply" (`to_escpos`) or of the `DOC_SETUP` GPD features.
  `PrinterSettings::action_escpos` encodes them as an end-of-job sequence
  (feed, cut only when `auto_cut` is on, drawer kick, buzzer), but it has no
  caller in this version outside tests: the GUI, CLI and monitor never send
  it. The GPD's `PaperCut`, Feed Lines, Buzzer and Cash drawer features
  (`PAGE_FINISH`/`DOC_FINISH`) take their defaults from
  `GpdConfig::for_variant`, i.e. from `PrinterSettings::default()` alone. A
  user's or port's `auto_cut`, `cut_mode`, `feed_lines`, `buzzer` and
  `drawer_kick` values are therefore stored only and never reach the
  printer or the queue; the queue's own printing preferences decide.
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
* Raster images are sent as `GS v 0` bands of at most 2047 rows, at most
  128 bytes (1024 dots) wide. Every builder validates before appending
  anything.

## Application layer (`rongta-app`)

* No implicit selection: a printer is selected automatically only when
  exactly one is connected. A selection whose printer disappears is cleared,
  not moved, and unsaved edits survive a refresh.
* Every device operation holds the device lock for its duration, waits at
  most `App.timeout`, then re-enumerates and checks that the device at the
  cached interface path still has the selected identity. If it does not, the
  user is asked to refresh, which protects printers without a serial that
  are swapped on the same port.
* Status query: drain pending input, send `DLE EOT n`, and require exactly
  one valid status byte per register (one retry). A partial or invalid answer
  is an error, never a default report.
* "Apply settings" sends configuration only and never feeds, cuts, beeps or
  kicks the drawer.
* Settings files (`%APPDATA%\Rongta` on Windows, from the `APPDATA`
  environment variable; when it is unset, a relative `rongta` folder in the
  current directory. Elsewhere `$XDG_CONFIG_HOME/rongta` or
  `~/.config/rongta`): `RongtaUSB_PORT_<token>.ini` when the
  token is `[A-Z0-9-.]` only, otherwise `<readable prefix>~<16 hex FNV-1a of
  the port name>.ini`. Load order: that file, the legacy names below,
  `default.ini`, the built-in defaults. v0.2.0 and earlier only wrote files for `ID-` ports
  (`&` as `_`); such a file is still read for an `ID-` token of
  `[A-Za-z0-9-.&]` (its legacy name then contains `_` or is the same USB
  instance, so on case-insensitive NTFS it can never be another port's
  file), and for a connected printer the file named after its USB instance
  is read too (it may now have an `SN-` port). Other tokens get no legacy
  fallback.
* The GUI and CLI overlay the port's registry settings (edited on the
  property page) on the INI and write back only values that changed. A
  registry value is overlaid only when it differs from
  `<settings file>.lastsync`, the registry values recorded when the user last
  saved that port, or when there is no such record. So property page edits
  are picked up, while a user who cannot write the registry keeps their own
  values instead of having them reverted on every load. The GUI refuses to
  overwrite a value that was changed on the property page since it was
  loaded.
* The `.lastsync` snapshot counts only while the port's own current-name
  profile file exists. If the profile came from a legacy name or
  `default.ini`, every registry value is overlaid. The snapshot is written
  only when a printer is selected and its port has a registry key, so before
  `install` creates the key no snapshot exists, and the first load after
  `install` overlays every registry value.
* Writers of the registry store: the CLI's `settings save/set/import/reset`,
  the GUI's Save and the GUI's "Apply to printer" (after a successful apply
  it writes the changed values without saving the INI or the snapshot, so
  the next load treats them as property-page changes), the OEM UI page,
  XcvData, and `install` (from the profile merged with the stored values).
  The CLI's `settings apply` does not write it.

## GUI (`rongta-gui`)

`egui`/`eframe` application with a printer list and pages for Dashboard,
Settings, Tools, Status, Windows printers and Activity. It is a thin view over
`rongta-app::App`. The Tools page has operations the CLI lacks: barcodes (9
symbologies), QR codes, logo/image printing, formatted text
(align/bold/inverse), an editable test page and the printer's built-in self
test (`GS ( A`). The CLI's closest equivalent is raw `send`.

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
* Logos are decoded with limits (16384 px per side), composited onto white
  (transparent prints white), scaled down to the printable width if wider
  (narrower images are not enlarged), rejected if then taller than 8000
  dots, and sent as `GS v 0` bands of at most 2047 rows.
* "Install port monitor" copies the shipped files to `%ProgramFiles%\Rongta`
  and registers the monitor from there. There is no free-text DLL path.
  "Install driver + create queues" calls `install_all(None, ...)`: it never
  installs the monitor and needs one already registered, uses the printer
  list from the last Refresh, and does not filter ports that differ only in
  case. There is no monitor removal. Neither binary has a manifest, so the
  GUI must be started elevated for these buttons.
* Every error reaches the Activity log and the error banner.
* At start-up the GUI, like `rongta-tool`, restricts run-time DLL loading
  to System32 (`SetDefaultDllDirectories` + `SetDllDirectoryW("")`). If an
  OpenGL driver ever fails to load, check this first
  (`rongta_driver::harden_dll_search`). Failures of those two calls are
  ignored, leaving the default search order.

The GUI runs on Windows x86/x64/ARM64 and can be built on Linux/macOS for
development. `--self-check` renders every page and dialog headless. `--demo`
uses simulated printers but is not sandboxed: it uses the real settings
folder (Save writes INI and `.lastsync` files for the fake ports), and on
Windows the Windows page passes the fake printers to `install_all`, creating
real queues and port keys for devices that do not exist.

## Windows driver exposure (`rongta-driver`)

`rongta-tool install` does what the vendor `DriverInstall.exe` did (the
GUI's Windows page splits it into "Install port monitor" and "Install driver
+ create queues"; see above):

1. refuse to run when the package architecture differs from Windows (WOW64,
   or x64 on ARM64), and check every installed binary's PE machine type;
2. copy `rongta-gui.exe`, `rongta-tool.exe`, `rongta_ui.dll` and
   `rongta_mon.dll` to `%ProgramFiles%\Rongta` (see below);
3. copy `rongta_mon.dll` (the CLI: the copy next to the tool or `--dll`; the
   GUI: the `%ProgramFiles%\Rongta` copy) to System32 and register it with
   `AddMonitorW` (explicit native environment). Only the monitor *name* is
   checked, so a vendor monitor registered under the same name stays
   registered with its own DLL, and the spooler keeps loading that. The old file is renamed to
   `<name>.<pid>-<ns>.old` (deletion scheduled at reboot; a scheduling
   failure is not reported for this file) only when it is in use, i.e. the
   in-place replace fails because the spooler has it loaded; otherwise it is
   replaced in place. The user is told to restart the Print Spooler whenever
   the DLL changed and the monitor was already registered, or the replaced
   file was in use;
4. stage a generated GPD per driver variant together with the UniDrv files
   in an admin-only `staging-<pid>-<ns>` folder (predictable, but created
   with fail-if-exists inside the admin-only install folder), register it
   with `AddPrinterDriverExW` and delete the staging folder (a failed delete
   leaves it behind with a warning);
5. create a normal print queue per connected printer with `AddPrinterW` on
   the printer's own `RongtaUSB PORT:` port. An existing Rongta queue on that
   port is kept, but the port record is rewritten every time (`Identity`,
   `DevicePath`, `Timeout` reset to 3000 ms) and so are the port's settings.
   Exception: when an old queue's move to its new port is postponed
   (`QueuePlan::MigrateLater`), nothing is written for that printer on that
   run.
   Only `QueuePlan::Migrate` waits for a pending spooler restart; a new queue
   on a port the running monitor does not report yet is expected to fail.
   With no printer connected nothing is created and nothing is reported.

### Install folder

`%ProgramFiles%\Rongta` is resolved with `SHGetKnownFolderPath`, never from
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
* `HKLM ToolPath` records the GUI path when the install folder holds the
  GUI after this run: copied now, or already present when no
  `rongta-gui.exe` ships next to the running program. A failed copy leaves
  it unchanged.
  Nothing in this project reads it (the OEM UI uses the known-folder API).
  It is kept for compatibility; an install from v0.2.0 pointed it at the
  user-writable `%ProgramData%\Rongta`.
* `%ProgramData%\Rongta` is no longer used. Old copies there are not deleted
  automatically (the folder is user-writable), and users may delete them by
  hand.

### UniDrv core files

`UNIDRV.DLL`, `UNIDRVUI.DLL` and `UNIRES.DLL` come from the first folder
that has all three with the native PE machine type, in this order:

1. the active `ntprint.inf` driver-store package
   (`SetupGetInfDriverStoreLocationW`);
2. a scan of `System32\DriverStore\FileRepository\ntprint.inf_<arch>_*`,
   newest first;
3. `spool\drivers\<env>\3`;
4. System32 (older Windows).

A package-aware INF (`Needs=UNIDRV.OEM`) was not used because it needs a
signed catalog: either Authenticode-signed with a certificate the machine
trusts (for example through the Trusted Publishers store), or signed by
Microsoft (WHQL) for distribution through Windows Update. Neither variant
has been tested with this driver. The non-package
`AddPrinterDriverExW`/`DRIVER_INFO_3` path needs no signature at all, which
is why code signing is optional (README, "Code signing"). Its costs: the
driver cannot be distributed through Windows Update, and Point and Print
cannot install it as a package. (With the default
`RestrictDriverInstallationToAdministrators=1` since 2021, Point and Print
needs an administrator for package-aware drivers too, and Windows Protected
Print Mode excludes every third-party driver, so neither is specific to
this choice.)

### Queues and GPD

Queue names are `Rongta <model> (<serial or device token>)`, restricted to
ASCII letters, digits, space and `- _ . + # ( )` (`[A-Za-z0-9 _.+#()-]`;
everything else becomes `_`) and at most 128 characters. The device token is
used when serials collide. Removal opens queues with `PRINTER_ALL_ACCESS`,
attempts every queue and reports partial results. Removing the monitor
deletes `System32\rongta_mon.dll`, or schedules its deletion at reboot. A
monitor that is not registered is not an error; one still in use asks the
user to remove the queues first.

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
  `auto_cut`/`cut_mode` defaults. Feed Lines runs at `PAGE_FINISH.4` on every
  page, also with `AfterDocument` or `NoCut`. Drawer and Buzzer run at
  `DOC_FINISH.(10+index)`, after the end-of-document cut.
* Queues are created with a null DEVMODE, so their defaults come from the
  GPD (built-in defaults), never from a user's profile or the port's
  registry values. Each job re-sends the queue's mode settings, overriding
  values applied from the GUI, CLI or Rongta page.
* There is no separate PaperWidth or CutMode feature and no italic command.
* The raster path mirrors the vendor's `58NormalENG.GPD`: `GS v 0` with
  `H_BYTE` data in 24-row bands, `NO_MOVE` cursor handling and `ESC J`
  y-moves to skip blank bands. This still needs a print test on real
  hardware.

Windows therefore shows the settings in the standard printer property sheets
and prints through the inbox UniDrv raster path.

## OEM UI (`rongta-ui`)

`rongta_ui.dll` is the OEM UI plug-in listed in the generated `RONGTA_*.INI`
(`OEMConfigFile1`). It implements `IPrintOemUI` and adds a **Rongta** page to
the printer property sheet.

* The page edits settings only when the queue has exactly one well-formed
  `RongtaUSB PORT:` port that the monitor has registered. Pooled queues,
  foreign ports, printer connections (`\\server\queue`) and unregistered
  ports are shown read-only with an explanation, so no phantom port keys are
  created.
* Writes go through `rongta_monreg::registry::try_save_setting`: values are
  validated and canonical, secrets are refused, and administrator rights are
  needed. The Wi-Fi key row shows "(not stored)".
* "Open full tool" launches only `%ProgramFiles%\Rongta\rongta-gui.exe`
  (known-folder API) with `CreateProcessW`, using the absolute path and the
  install folder as working directory. Before that, the folder and exe must
  not be links or junctions, must be owned by SYSTEM, Administrators or
  TrustedInstaller, and must not be writable by any other account. Both stay
  open until the process has been created: the exe with read/execute data
  access and read-only sharing, the folder with list access and no delete
  sharing (NT only enforces share modes for handles that hold data access),
  so in between the exe cannot be written, renamed or deleted and the
  folder cannot be renamed or deleted. The folder handle shares writing,
  so it does not stop files being added or changed inside the folder; that
  is excluded only by the verified DACL (administrators/SYSTEM only). `ToolPath` is
  not used.
* Page state lives in an id-keyed table. `WM_INITDIALOG` reads
  `PROPSHEETPAGEW.lParam` as an id, never as a pointer.
* `DevicePropertySheets` returns `S_OK`/`E_FAIL` and sets
  `PSUIInfo->Result`.
* Every COM and callback entry point contains panics.
* Reference counts saturate and cannot underflow. `DllCanUnloadNow` returns
  `S_FALSE` while pages or objects are alive.

## Tool (`rongta-tool`)

| Subcommand | Original equivalent |
|-----------|---------------------|
| `list` | "Printer USB"/port selection list |
| `info` / `id` | printer information page (`id`: parsed 1284 fields, not the raw string) |
| `status` | printer state page (`DLE EOT`) |
| `test` | test print (a fixed ESC/POS receipt; the built-in self test is GUI-only) |
| `init`, `cut`, `send` | "80Cmd Test" control commands |
| `ports` / `ports delete` | port list / removing an unused configured port (refused while a queue uses it) |
| `monitor install/uninstall/status` | `DriverInstall.exe` monitor setup |
| `install` / `uninstall` / `queues` | `DriverInstall.exe` driver and queue setup |
| `settings list/apply/save/load/export/import/set/reset` | parameter dialogs |
| `driver gpd` / `driver models` | none (prints a generated GPD; lists models and driver variants) |
| `gui` | starts `rongta-gui` (next to the tool or in `%ProgramFiles%\Rongta`; on Windows never through `PATH`, elsewhere a bare `rongta-gui` is looked up in `PATH` as a fallback) |

Global options: `--port`/`--id` are used only by `info`, `id`, `status`,
`test`, `init`, `cut`, `send` and `settings`; `--timeout` only by the device
I/O of those commands. Everything else ignores them. Exit status: 0 success,
1 error, 2 usage error (clap).

## Microsoft components

`UNIDRV.DLL`, `UNIDRVUI.DLL` and `UNIRES.DLL` are Microsoft code, not Rongta
code. They are taken from the running Windows installation (see "UniDrv core
files") and are not reimplemented. The vendor's GPD/INI/RC files are kept
unchanged in `vendor/` as reference; the installed GPDs are generated. The
vendor's OEM UI DLL is replaced by `rongta-ui`. Its render DLL
(`*rtrender.dll`) is not needed: the generated GPD sends plain ESC/POS
commands, and the ESC/POS logic lives in `rongta-escpos`.

## Threat model

* `rongta_mon.dll` runs inside `spoolsv.exe` as SYSTEM. Its inputs come from
  the USB device (1284 ID), the registry and XcvData callers; all of them
  are bounded and validated. XcvData state changes need
  `SERVER_ACCESS_ADMINISTER`. Panics are contained (see "Port monitor"), but
  allocation failure, stack overflow and a panic while unwinding abort the
  process and take the Print Spooler down (the property-sheet host for
  `rongta_ui.dll`).
* Any user can call `EnumPorts`, which makes the monitor enumerate devices
  and query every 1284 ID (1.5 s bound, one retry). An unresponsive or
  hostile USB device can therefore stall spooler threads for about 3 s per
  device per call.
* A USB serial number is not authentication. Port resolution prefers a
  serial that exactly one connected device reports, so someone with physical
  access who plugs in a device with a Rongta VID/PID and a victim printer's
  serial receives that queue's print data while the real printer is absent.
  `ID-` ports accept any known printer at their instance or device path,
  which for devices without a USB serial-number descriptor means any known
  printer in that USB socket.
* `rongta_ui.dll` may run in elevated property-sheet hosts. It dereferences
  no pointer received as page state, and launches the GUI only from a folder
  that only administrators can write. Its writes go directly to HKLM
  (`try_save_setting`), not through XcvData, so the boundary for property-page
  edits is the ACL the `Ports\<port>` keys inherit from the spooler's
  `Monitors` key (`RegCreateKeyExW` without security attributes), not
  `SERVER_ACCESS_ADMINISTER`. The whole port store is readable by every
  user.
* The inbox `usbprint` device interface is normally openable read/write by
  any local user. That is the OS/PnP default ACL, not set by this project.
  Direct device access therefore bypasses queue ACLs, pausing and job
  auditing, and `rongta-tool`/`rongta-gui` add no capability an unprivileged
  user lacks. Any authenticated user can take the device lock (or create an
  object with its name first). The monitor therefore treats it as advisory:
  a held lock delays the first job by two 15 s waits (plus the spooler's
  retry interval), after which the job prints without it, and every later
  job by one 15 s wait while the lock stays held; a squatted name is ignored
  at once. The GUI and CLI fail closed instead ("busy" or "cannot lock"). A
  local user can thus delay spooled printing, interleave their own output
  and block the front ends indefinitely, but not stop spooled printing.
  Hardening, if needed, is an INF/class `Security` SDDL that restricts the
  interface to SYSTEM/Administrators.
* The installer runs elevated and copies files from the folder it was
  started from (and from `--dll`). That folder must be administrator-only:
  only the PE machine type is checked, never a signature. Elevated
  `rongta-tool gui` starts `rongta-gui.exe` from the tool's folder.
* The elevated `install` reads the user's settings from the folder named by
  the `APPDATA` environment variable (or a relative `rongta` folder when it
  is unset) and seeds the port registry from it. Unlike `%ProgramFiles%`,
  this path does come from the environment; the values are validated before
  they are stored, so the impact is limited to which valid settings are
  written.
* Release binaries are unsigned unless signing is configured in CI. Signing
  is optional: no component checks a signature in the default Windows
  configuration (README, "Code signing", lists where it matters). The
  separate tag-only `sign` job in the `release-signing` environment never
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

All targets compile the full workspace. CI (Ubuntu runners only) builds the
three MSVC targets and parses every shipped PE. It fails when a binary
statically imports a known C/C++ runtime DLL (a denylist: `vcruntime*`,
`msvcp*`, `api-ms-win-crt-*`, `ucrtbase`, mingw runtimes, `concrt*`; other
non-OS DLLs and delay-load imports are not checked), when the CFG bit is
missing, or when `DependentLoadFlags` lacks 0x800. CI does not run clippy or
rustfmt, does not run anything on Windows and does not verify signatures.

## Testing

* Host tests cover identity parsing, 1284 response decoding, token
  sanitizing and serial conflicts, port naming, VID/PID table integrity,
  ESC/POS encoding and status decoding, the settings/INI model, GPD command
  bytes and feature placement, monitor port resolution and XcvData command
  handling (in-memory store), `PORT_INFO` layout, OEM UI port policy and page
  ownership, CLI selection, and GUI job and settings-sync logic.
* The Windows-only paths (SetupAPI, overlapped I/O, MONITOR2 ABI, spooler
  and security APIs) are compiled for all three MSVC targets in CI. Clippy is
  a manual step (`cargo clippy --workspace --locked --target <target>`); CI
  does not lint.
* Nothing has been executed on Windows. Untested: the 1284 IOCTL response
  format and length-prefix heuristics; the `CancelIoEx`-and-reap path and
  partial-write counts; `DeviceLock` across sessions and its DACL; the
  MONITOR2 ABI as loaded by `spoolsv.exe`, including the x86 stdcall arity;
  `SetJob` through the `spoolss.dll` router; the spooler's retry behaviour
  after `ERROR_BUSY` or `ERROR_DEVICE_NOT_CONNECTED` from `StartDocPort`
  (described above as intended, not observed); `AddMonitorW`,
  `AddPrinterDriverExW` and UniDrv file discovery; queue migration; the OEM
  UI page and its GUI launch with handle pinning; `DLE EOT` answers from real
  Rongta firmware; and the GPD on a real UniDrv (per-page feed/cut order,
  paper sizes, blank-band spacing).
