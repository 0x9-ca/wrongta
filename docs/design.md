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
rongta-usb      device enumeration, identity, overlapped I/O
rongta-escpos   ESC/POS encoding and status decoding
rongta-mon      MONITOR2 port monitor (cdylib)       -> rongta_mon.dll
rongta-tool     CLI + monitor management (bin)       -> rongta-tool.exe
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
