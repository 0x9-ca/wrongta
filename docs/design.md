# Design

## Goals

1. Reimplement the Rongta-specific code in Rust for x86 (32/64-bit) and ARM64
   Windows.
2. Fix the inability to use multiple identical USB printers.
3. Keep the Microsoft-supplied printing components (UniDrv) where they are
   not Rongta code.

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
  (length including or excluding the prefix) are accepted; the length is
  clamped to the bytes returned, and trailing bytes are ignored. As in CUPS,
  a big-endian length larger than the response is re-read as little-endian;
  only when neither fits and the buffer starts like `KEY:` is it taken to
  have no prefix;
* takes values literally (IEEE 1284 defines no hex encoding), removes all
  control characters including NUL, and caps each field at 256 characters;
* caches the last good ID per interface path, tagged with the device's
  `DEVPKEY_Device_LastArrivalDate`. A transient failure reuses the cached ID
  only for the same arrival, so the identity does not flip between Serial
  and Instance, and a different device plugged into the same port never
  inherits a stale serial.

The identity is the port name suffix: `RongtaUSB PORT:SN-<token>` or
`RongtaUSB PORT:ID-<token>`. Token rules:

* A value made only of `[A-Za-z0-9-_.&]` and within the bound (serial 64,
  instance 128 characters) is used unchanged. Instance port names therefore
  keep `&`: `RongtaUSB PORT:ID-5&2a5d1e1&0&2`.
* Any other value has the offending characters replaced by `_`, is
  truncated, and gets `~` plus the 16 hex digits of the FNV-1a-64 hash of the
  raw value. The mapping is injective and idempotent, and tokens never
  contain `\`, `,`, `:`, whitespace or control characters.
* Identities and port names are compared exactly (case-sensitively).

If two connected devices report the same serial, or serials whose port names
differ only in letter case (registry keys and NTFS names are
case-insensitive), both fall back to their Instance identity and are flagged
`serial_conflict`. A cloned or constant serial can therefore never steer one
printer's jobs to another, and no two devices share a registry key.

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
type), the monitor prints the job without the lock. The front ends wait up
to their I/O timeout and report "busy".

## Port monitor (`rongta-mon`)

* Exports `InitializePrintMonitor2` only. It checks `MONITORINIT.cbSize`
  and refuses non-local (clustered) spoolers (`bLocal == FALSE`): the port
  store is the local HKLM key shared with the GUI, the CLI and the OEM UI, so
  `hckRegistryRoot`/`pMonitorReg` are not used.
* `MONITOR2` and `MONITORINIT` match `winsplp.h` exactly, with
  compile-time size checks. Implemented callbacks: `EnumPorts`, `OpenPort`,
  `StartDocPort`, `WritePort`, `ReadPort`, `EndDocPort`, `ClosePort`,
  `SetPortTimeOuts`, `XcvOpenPort`, `XcvDataPort`, `XcvClosePort`,
  `Shutdown`. The obsolete `AddPort`, `AddPortEx`, `ConfigurePort` and
  `DeletePort` slots are NULL, as the MONITOR2 contract requires, so the
  Windows Add/Configure/Delete Port dialogs report "not supported" for this
  monitor. Ports for connected printers appear automatically, and
  administration goes through XcvData or `rongta-tool` (`ports delete`
  removes a configured port that no queue uses).
* Every entry point runs inside `catch_unwind`. A panic gives
  `ERROR_INTERNAL_ERROR` (NULL from `InitializePrintMonitor2`, FALSE plus
  `SetLastError` from BOOL callbacks).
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
  4. an exact port-name match, or the name a version before 0.2 gave the
     device's instance (`ID-5_2a5d1e1_0_2`, compared case-insensitively).

  Instance identities and device paths belong to a USB socket, not to a
  printer, so for a port known by serial, steps 2 to 4 only accept a device
  that reports one of the port's serials. A device that reports another
  serial or none at all (no SN field, or a failed 1284 query) is skipped;
  the job waits and is retried rather than risk printing on another printer
  in the same socket. After a successful open only the device's instance identity is
  learned, never its serial: a serial seen on an instance-identified port
  may be shared by several units. A pinned path never overrides a serial
  after re-cabling.
* `StartDocPort` opens the spooler printer first, then takes the device
  lock and opens the device. `EndDocPort` closes the device, releases the
  lock and then calls `SetJob(JOB_CONTROL_SENT_TO_PRINTER)`. `OpenPrinter`,
  `SetJob` and `ClosePrinter` are the router exports of `spoolss.dll`
  (resolved at run time), not the `winspool.drv` client API, which would be
  an RPC back into the same spooler.
* `WritePort` reports the exact number of bytes sent. After a partial
  transfer it returns TRUE with that count, so the spooler resumes after
  them. Error codes are passed through: not found gives
  `ERROR_DEVICE_NOT_CONNECTED`, a timeout gives `ERROR_SEM_TIMEOUT`, and lock
  contention gives `ERROR_BUSY`.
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
* Secret ids give `ERROR_ACCESS_DENIED`, and invalid values give
  `ERROR_INVALID_DATA`.
* Input is capped at 64 KiB and decoded strictly from UTF-16LE.
* Xcv object names must be well-formed port names.
* `DeletePort` removes the whole key tree. If the port is not stored, it
  gives `ERROR_UNKNOWN_PORT`.

## Settings (`rongta-settings`)

The original configuration dialogs pushed commands through `ToolUseDll`. The
settings are now one data table (`SETTING_DEFS`) with a type, range, default,
GPD exposure and ESC/POS encoder per entry. The same table drives:

* the GUI widgets and the INI file,
* the ESC/POS stream sent by "Apply",
* the GPD features installed into Windows,
* the per-port registry values (monitor XcvData, OEM UI page, GUI and CLI).

Rules:

* **Action settings** (`cut_mode`, `feed_lines`, `buzzer`, `drawer_kick`) are
  never part of "Apply" (`to_escpos`) or of the `DOC_SETUP` GPD features.
  They form the end-of-job sequence (`action_escpos`: feed, cut only when
  `auto_cut` is on, drawer kick, buzzer) and the
  `PAGE_FINISH`/`DOC_FINISH` GPD features.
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
  0, so a healthy printer answers `0x12`. Any other pattern is rejected
  (`parse` returns `None`). The bit layout follows the ESC/POS specification:
  n=1 bit 3 = offline, n=2 bit 2 = cover open, bit 5 = paper-end stop,
  bit 6 = error, n=3 bit 3 = autocutter, bit 5 = unrecoverable, bit 6 =
  auto-recoverable.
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
* Settings files (`%APPDATA%\Rongta`): `RongtaUSB_PORT_<token>.ini` when the
  token is `[A-Z0-9-.]` only, otherwise `<readable prefix>~<16 hex FNV-1a of
  the port name>.ini`. Versions before 0.2 only wrote files for `ID-` ports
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

## GUI (`rongta-gui`)

`egui`/`eframe` application with a printer list and pages for Dashboard,
Settings, Tools, Status, Windows printers and Activity. It is a thin view over
`rongta-app::App`, and all operations are also available from the CLI.

* Device I/O, USB refresh and Windows install tasks run on worker threads,
  one operation per device at a time. A panic in a job is reported, not
  fatal.
* Switching printers with unsaved edits asks first. Printers that share a
  serial are flagged.
* Logos are decoded with limits (16384 px per side), composited onto white
  (transparent prints white), scaled to the paper width and sent in bands
  (at most 8000 dots tall).
* "Install port monitor" copies the shipped files to `%ProgramFiles%\Rongta`
  and registers the monitor from there. There is no free-text DLL path.
* Every error reaches the Activity log and the error banner.
* At start-up the GUI, like `rongta-tool`, restricts run-time DLL loading
  to System32 (`SetDefaultDllDirectories` + `SetDllDirectoryW("")`). If an
  OpenGL driver ever fails to load, check this first
  (`rongta_driver::harden_dll_search`).

The GUI runs on Windows x86/x64/ARM64 and can be built on Linux/macOS for
development. `--demo` uses simulated printers and `--self-check` renders every
page headless.

## Windows driver exposure (`rongta-driver`)

`rongta-tool install` (or the GUI's Windows page) does what the vendor
`DriverInstall.exe` did:

1. refuse to run when the package architecture differs from Windows (WOW64,
   or x64 on ARM64), and check every installed binary's PE machine type;
2. copy `rongta-gui.exe`, `rongta-tool.exe`, `rongta_ui.dll` and
   `rongta_mon.dll` to `%ProgramFiles%\Rongta` (see below);
3. copy `rongta_mon.dll` to System32 and register it with `AddMonitorW`
   (explicit native environment). If the spooler has the old DLL loaded, it
   is renamed aside and deleted at reboot, and the user is told to restart
   the Print Spooler;
4. stage a generated GPD per driver variant together with the UniDrv files
   in a random admin-only `staging-<pid>-<ns>` folder, register it with
   `AddPrinterDriverExW` and delete the staging folder;
5. create a normal print queue per connected printer with `AddPrinterW` on
   the printer's own `RongtaUSB PORT:` port. This is idempotent: an existing
   Rongta queue on that port is kept.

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
* `HKLM ToolPath` records the GUI path for other consumers.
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

A signed package-aware INF (`Needs=UNIDRV.OEM`) was not used because it would
need a signed catalog.

### Queues and GPD

Queue names are `Rongta <model> (<serial or device token>)`, restricted to
ASCII `[A-Za-z0-9 -_.+#()]` and at most 128 characters. The device token is
used when serials collide. Removal opens queues with `PRINTER_ALL_ACCESS`,
attempts every queue and reports partial results. Removing the monitor
deletes `System32\rongta_mon.dll`, or schedules its deletion at reboot. A
monitor that is not registered is not an error; one still in use asks the
user to remove the queues first.

The GPD is generated from the settings table and uses `*Name` for every
feature and option, so no Rongta resource DLL is needed.

* Every command byte is written as `<XX>`; no literal text appears in
  commands.
* Mode settings are sent at `DOC_SETUP`. Paper Size sends `GS W` and sets the
  raster width. Paper Cut (partial/full per page, at end of document, or
  none, with a default derived from `auto_cut`/`cut_mode`) runs at
  `PAGE_FINISH`, Feed Lines just before it, and Buzzer and Cash drawer at
  `DOC_FINISH`.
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
  so neither can be written, renamed or deleted in between. `ToolPath` is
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
| `info` / `id` | printer information page |
| `status` | printer state page (`DLE EOT`) |
| `test` | self-test / test print |
| `init`, `cut`, `send` | "80Cmd Test" control commands |
| `ports` | port list |
| `monitor install/uninstall/status` | `DriverInstall.exe` monitor setup |
| `install` / `uninstall` / `queues` | `DriverInstall.exe` driver and queue setup |
| `settings list/apply/save/load/export/import/set/reset` | parameter dialogs |
| `gui` | starts `rongta-gui` (next to the tool or in `%ProgramFiles%\Rongta`, never through `PATH`) |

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
  `SERVER_ACCESS_ADMINISTER`.
* `rongta_ui.dll` may run in elevated property-sheet hosts. It dereferences
  no pointer received as page state, and launches the GUI only from a folder
  that only administrators can write.
* The inbox `usbprint` device interface is normally openable read/write by
  any local user. That is the OS/PnP default ACL, not set by this project.
  Direct device access therefore bypasses queue ACLs, pausing and job
  auditing, and `rongta-tool`/`rongta-gui` add no capability an unprivileged
  user lacks. Any authenticated user can take the device lock (or create an
  object with its name first). The monitor therefore treats it as advisory:
  a held lock delays a job by two 15 s waits (plus the spooler's retry
  interval), after which the job prints without it, and a squatted name is
  ignored at once. A local user can thus delay printing and interleave their
  own output, but not stop printing. Hardening, if needed, is an INF/class `Security`
  SDDL that restricts the interface to SYSTEM/Administrators.
* The installer runs elevated and copies files from the folder it was
  started from. That folder must be administrator-only. Release binaries are
  unsigned unless signing is configured in CI (a separate tag-only `sign`
  job in the protected `release-signing` environment, which never runs
  repository or dependency code and treats the build's packages as hostile
  input: only the expected regular files are accepted, and the signed zips
  are rebuilt from a fixed file list); verify `SHA256SUMS.txt` or the
  build-provenance attestation.
* Release binaries are built for MSVC targets with
  `/DEPENDENTLOADFLAG:0x800`, so the elevated GUI and CLI resolve their
  static imports from System32 only; both also restrict run-time DLL loading
  to System32 first thing in `main` (`rongta_driver::harden_dll_search`). GNU builds cannot carry that flag; the
  installer warns when it runs as one.

## Cross-compilation

* `i686-pc-windows-msvc` / `x86_64-pc-windows-msvc` /
  `aarch64-pc-windows-msvc` (the release targets): `cargo xwin` downloads the
  MSVC CRT/SDK, and
  linking uses Rust's bundled `lld-link`. `.cargo/config.toml` links the CRT
  statically (no VC++ Redistributable), enables CFG and sets
  `/DEPENDENTLOADFLAG:0x800`. Do not set `RUSTFLAGS`, which would replace
  these flags.
* The release profile uses `overflow-checks = true` and `panic = "unwind"`.
  Overflows become panics, which every FFI entry point catches.

* `i686-pc-windows-gnu` / `x86_64-pc-windows-gnu` (development only):
  mingw-w64 provides the import libraries. The binaries import only
  `msvcrt.dll` and OS DLLs. GNU ld cannot emit Control Flow Guard tables or
  `DEPENDENTLOADFLAG`.

All targets compile the full workspace. CI builds the three MSVC targets,
parses every shipped PE and fails on non-OS runtime imports, missing CFG or
missing `DependentLoadFlags`.

## Testing

* Host tests cover identity parsing, 1284 response decoding, token
  sanitizing and serial conflicts, port naming, VID/PID table integrity,
  ESC/POS encoding and status decoding, the settings/INI model, GPD command
  bytes and feature placement, monitor port resolution and XcvData command
  handling (in-memory store), `PORT_INFO` layout, OEM UI port policy and page
  ownership, CLI selection, and GUI job and settings-sync logic.
* The Windows-only paths (SetupAPI, overlapped I/O, MONITOR2 ABI, spooler
  and security APIs) are compiled and linted for all three Windows targets.
  They require a Windows machine and real hardware for end-to-end
  validation.
