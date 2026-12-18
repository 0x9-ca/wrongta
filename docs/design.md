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
rongta-usb       device enumeration, identity, overlapped I/O
rongta-escpos    ESC/POS encoding and status decoding
rongta-settings  settings table, ESC/POS encoding, INI persistence, GPD model
rongta-app       application state shared by the front ends (backend trait)
rongta-mon       MONITOR2 port monitor (cdylib)      -> rongta_mon.dll
rongta-driver    UniDrv GPD generation and Windows driver/queue installation
rongta-ui        OEM UI plug-in for Windows properties -> rongta_ui.dll
rongta-tool      CLI + monitor/driver management     -> rongta-tool.exe
rongta-gui       egui desktop application            -> rongta-gui.exe
```

## Stable device identity (`rongta-usb`)

The original code addressed printers by VID/PID, then took the first matching
device interface path. The replacement computes an identity per device:

1. `SN` field of the IEEE-1284 device ID, queried from `usbprint.sys` with
   `IOCTL_USBPRINT_GET_1284_ID` (`0x00222000`). Identity:
   `DeviceId::Serial("...")`.
2. Fallback: the USB instance path from the device interface path
   (`\\?\usb#vid_0dd4&pid_0285#5&2a5d1e1&0&2#{...}` -> `5&2a5d1e1&0&2`).
   Identity: `DeviceId::Instance("...")`.

The identity is the port name suffix: `RongtaUSB PORT:SN-...` or
`RongtaUSB PORT:ID-...`. Two identical printers now always have two ports,
and a printer keeps its port when it is re-plugged elsewhere (serial case).

`enumerate()` always returns *all* matching devices. Nothing in the API is
"first match"; callers select by identity or port name.

## I/O

`Connection` opens the device with `FILE_FLAG_OVERLAPPED` and a manual event.
`write_all` retries short writes; `read` waits on the event with a timeout and
cancels the pending request on expiry. This fixes the original
`USBDevice::_write`, which waited on the file handle and gave up on short
writes.

## Port monitor (`rongta-mon`)

* Exports `InitializePrintMonitor2` (verified in the export table of all three
  built DLLs).
* Implements the `MONITOR2` callback table: `EnumPorts`, `OpenPort`,
  `StartDocPort`, `WritePort`, `ReadPort`, `EndDocPort`, `ClosePort`,
  `AddPortEx`, `ConfigurePort`, `DeletePort`, `SetPortTimeOuts`,
  `XcvOpenPort`, `XcvDataPort`, `XcvClosePort`, `Shutdown`.
* `EnumPorts` reports the union of connected devices and registry-configured
  ports, so every printer is selectable immediately.
* Each `OpenPort` returns its own context with its own device handle; there
  is no global current port.
* Per-port settings live in
  `HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor\Ports\<port>`
  (`Identity`, `DevicePath`, `Timeout`).
* Port enumeration fills the caller-provided buffer (spooler heap), avoiding
  cross-allocator free bugs.

## Settings (`rongta-settings`)

The original configuration dialogs pushed commands through `ToolUseDll`. The
settings are now one data table (`SETTING_DEFS`) with a type, range, default,
GPD exposure and ESC/POS encoder per entry. The same table drives:

* the GUI widgets and the INI file,
* the ESC/POS stream sent by "Apply",
* the GPD features installed into Windows,
* the per-port registry values read by the port monitor's XcvData interface.

## GUI (`rongta-gui`)

`egui`/`eframe` application with a printer list and pages for Dashboard,
Settings, Tools, Status, Windows printers and Activity. It is a thin view over
`rongta-app::App`; all operations are also available from the CLI. The Windows
page installs the port monitor, the driver and one queue per printer. The GUI
runs on Windows x86/x64/ARM64 and can be built on Linux/macOS for development
(`--demo` uses simulated printers, `--self-check` renders every page headless).

## Windows driver exposure (`rongta-driver`)

`rongta-tool install` (or the GUI's Windows page) performs what the vendor
`DriverInstall.exe` did:

1. copy `rongta_mon.dll` to the system directory and register it with
   `AddMonitorW`,
2. stage a generated GPD per driver variant next to the inbox UniDrv files and
   register it with `AddPrinterDriverExW`,
3. create a normal print queue per connected printer with `AddPrinterW`,
   using the printer's own `RongtaUSB PORT:` port.

The GPD is generated from the settings table, uses `*Name` for every feature
and option (no Rongta resource DLL is needed), and sends plain ESC/POS commands.
Windows therefore shows the settings in the standard printer property sheets
and prints through the inbox UniDrv raster path. The non-printable device
settings (black mark, heat, serial/network/Wi-Fi) are stored per port in the
monitor registry key.

`rongta-ui.dll` is the OEM UI plug-in listed in the generated `RONGTA_*.INI`
(`OEMConfigFile1`). It implements `IPrintOemUI` and adds a **Rongta** page to
the printer property sheet. The page lists every setting, reads its current
value from the port registry and writes edits back, so the remaining device
settings are also reachable from the normal Windows UI.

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
| `settings list/apply/save/load/export/import/set` | parameter dialogs |
| `gui` | starts `rongta-gui` |

## Driver files

The GPD/INI/RC/UI/render files and Microsoft's UniDrv binaries are data or
Microsoft code. They are kept unchanged in `vendor/`. A Rust reimplementation
of the OEM UI/render DLLs (COM in-proc servers exporting `DllGetClassObject`)
is possible but cannot be validated without a Windows test system; the
ESC/POS logic they implement is available in `rongta-escpos` instead.

## Cross-compilation

* `i686-pc-windows-gnu` / `x86_64-pc-windows-gnu`: mingw-w64 provides the
  import libraries.
* `aarch64-pc-windows-msvc`: `cargo xwin` downloads the MSVC CRT/SDK; linking
  uses Rust's bundled `lld-link`.

All three targets compile the full workspace. The port monitor exports
`InitializePrintMonitor2` exactly (verified with REA's export reader).

## Testing

* Host tests cover identity parsing, port naming, VID/PID table integrity,
  ESC/POS encoding and status decoding.
* The Windows-only paths (SetupAPI, overlapped I/O, MONITOR2 ABI) are compiled
  for all three Windows targets; they require a Windows machine and real
  hardware for end-to-end validation.
