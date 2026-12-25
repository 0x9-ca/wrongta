# Reverse-engineering notes

All analysis was performed on the shipped binaries only, with REA (Ghidra 12.2
as the native provider on this machine). No target was ever executed.

## Package inventory

The zip `thermal-printer-driver-windows.zip` contains:

| File | Size | Format |
|------|------|--------|
| `RongTaDriverInstall V2.66.exe` | 20 MB | PE32 x86, Inno Setup 5.5.7 (ANSI) |
| `DriverInstallArm64_V1.03.exe` | 5.2 MB | PE32 x86, Inno Setup 6.0.0 (Unicode) |
| `PrinterTool_V2.59.0/PrinterTool.exe` | 2.36 MB | PE32 x86 GUI |
| `PrinterTool_V2.59.0/ToolUseDll.dll` | 44.5 KB | PE32 x86 DLL |
| `PrinterTool_V2.59.0/libintlp.dll`, `libiconvp.dll` | - | GNU gettext/iconv ports |
| `PrinterTool_V2.59.0/msvcr100.dll`, `msvcp100.dll` | - | Visual C++ 2010 runtime |
| `PrinterTool_V2.59.0/Lang/*/LC_MESSAGES/PrinterConfig.mo` | - | gettext catalogs |

The two installers were unpacked with `tools/inno_extract.py` (written for this
task; the Inno Setup data format is documented by the open-source
`innoextract` project and by `Struct.pas` in the Inno Setup 5.5.7 source).

> **Caveat for earlier extractions.** The first version of `inno_extract.py`
> did not reverse Inno Setup's x86 CALL/JMP address transform
> (`call_instruction_optimized`). Every EXE/DLL extracted with that flag set
> was therefore corrupt: 200 of 398 data entries in `RongTaDriverInstall
> V2.66.exe` (for example `UNIDRV.DLL` and the `*_rtrender.dll` files) and 5
> in `DriverInstallArm64_V1.03.exe`. Text files (`.gpd`, `.inf`, `.ini`) were
> not affected. The current extractor undoes the transform and verifies every
> file against the installer's stored SHA-1/MD5 (all 407 and 48 files pass).
> Any analysis under `work/` that was produced from affected binaries should
> be redone from a fresh extraction.
>
> Usage: `python3 tools/inno_extract.py <installer.exe> <new-or-empty-dir>`
> (Python 3.9+). Unsafe names are rejected, device names get a `_` prefix,
> case-colliding names get a `~N` suffix, and only setup-data versions 5.5.7
> and 6.0.0 are accepted without `--force`. `--max-chunk-mib` and
> `--max-total-mib` limit decompression, and the second one also limits the
> total size of the written files. Both are checked before anything is written.
> A damaged chunk costs only the files in it. Exit status: 0 ok, 1 some files
> failed (not written), 2 parse or usage error.
> `tools/test_inno_extract.py` tests the extractor with made-up installers.

The x86 installer contains a complete driver tree for models `RP58`, `RP76`,
`RP76III`, `RP80`, `RP807`, `58Normal`, `80Normal` - each in 32-bit (`SETUP`)
and 64-bit (`SETUP64`) flavours - plus `RongtaUSBMon.dll`,
`RongtaUSBMonUI.dll` and `RongTaDriverInstall.exe`. The ARM64 installer
contains only `58Normal` and `80Normal` (ARM64) plus an ARM64 USB monitor and
`DriverInstall.exe`.

## Component findings

### ToolUseDll.dll (x86)

* 219 functions decompiled (`work/decompiled/toolusedll`).
* Imports: `WS2_32`, `SETUPAPI`, `IPHLPAPI`, `WINSPOOL.DRV`, `KERNEL32`,
  `USER32`, `GDI32`, `ADVAPI32`, `SHELL32`, `SHLWAPI`, `MSVCR100`.
* Exported classes (MSVC mangled): `Device`, `USBDevice`, `ComDevice`,
  `LPTDevice`, `ENetDevice`, `PrinterDevice`, `DeviceFactory`, `BitmapHelper`.
* Exported C API includes `getAllRongTaUSBPrinter`, `getUSBPrinterByPidVid`,
  `getUsbPrinters`, `RT_UsbConnect`, `JPOS_UsbConnect`,
  `JPOS_UsbConnectWithPidVid`, `RT_SendCmd`, `RT_QueryCmd`, `configCOM`,
  `configLPT`, `getSerialPorts`, `getParallelPorts`, `enumLocalPrinters`,
  `enumPrinterPorts`, `initializePort`, `isRongtaUsbDev`, the UDP printer
  search functions and XOR/simple encryption helpers.

Device access is object-oriented around a shared `t_CONFIG_STATE`:

* `DeviceFactory::create(t_CONFIG_STATE*)` (0x10005898) picks the transport.
* `USBDevice::open` (0x1000601c) is `CreateFileW(device_path, GENERIC_READ |
  GENERIC_WRITE, share, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, ...)`.
* `USBDevice::_write` (0x10005e7e) performs an overlapped `WriteFile`.

USB discovery uses SetupAPI with `GUID_DEVINTERFACE_USBPRINT`
(`{28d78fad-5a12-11d1-ae5b-0000f803a8c2}`) and a table of 32 recognized
VID/PID pairs (`work/vid_pid_table.txt`), e.g. `0dd4:0285`, `0fe6:811e`.

### RongtaUSBMon.dll (x86, x64, ARM64)

* x86 build: 194 functions decompiled (`work/decompiled/usbmon86`).
* The only export is `InitializePrintMonitor2`; it is a user-mode **port
  monitor** layered over `LOCALMON.dll` (it loads `SPOOLSS.DLL` and
  `LOCALMON.dll` at runtime).
* PDB path recovered from the binary:
  `d:\hsj\svn\driverinstall\drivers\rongtaprintermon\objfre_wnet_x86\i386\RongtaUSBMon.pdb`.
* The port data path: enumerate USBPRINT interfaces with
  `SetupDiGetClassDevsW(..., DIGCF_PRESENT | DIGCF_DEVICEINTERFACE)`, match the
  device path against hardcoded VID/PID strings, then
  `CreateFileW(DevicePath, ...)` and `WriteFile` on the USB print device.
* All three builds (x86/x64/ARM64) share the same design and the same seven
  hardcoded VID/PID pairs; the ARM64 build additionally recognizes
  `vid_0dd4&pid_f10d`.

### PrinterTool.exe (x86 GUI)

* PE32 GUI, 12 DLLs / 236 imports, 75 resources (42 dialogs, 10 string
  tables, bitmaps, icons, manifest, 3 custom "240" resources).
* Languages: zh-CN (2052, 58 resources) and en-US (1033, 17).
* It contains no USB code itself: all device I/O goes through the 32
  functions it imports from `ToolUseDll.dll`.
* Feature set recovered from the gettext catalog (`PrinterConfig.mo`, ~200
  entries): printer selection over USB/COM/LPT/network, status pages,
  ESC/POS "80Cmd Test" dialogs (barcode, QR/PDF417, raster graphics, page
  mode, character sets, control commands), parameter configuration
  (density, paper width, code page, fonts, black-mark, heat/darkness),
  logo and firmware download, serial/Wi-Fi/Ethernet settings.

### Driver data files

* Each model directory contains a UniDrv-based GPD (e.g. `RP80ENG.GPD`,
  490 lines, `*PrinterType: SERIAL`), a resource DLL, a UI DLL
  (`*UIENG.DLL`), a render DLL (`*rtrender.dll`) and Microsoft's
  `UNIDRV.DLL`/`UNIDRVUI.DLL`/`UNIRES.DLL`.
* The GPD maps many commands to OEM callbacks (`*CallbackID: 116` etc.),
  which are implemented in the render/UI DLLs.
* `RP80ENG.INI`: `OEMConfigFile1=RP80UIENG.DLL`, `OEMDriverFile1=80rtrender.dll`.

## RP332 configuration frames

Rongta's RP33X Series User Manual V1.4 documents no commands for these
settings. The frames come from the POS setting dialog of PrinterTool V2.63.0,
read by static disassembly. That copy is not in the inventory above, and its
source and hash are not recorded. The handlers in the listed V2.59.0 build the
same bytes, so the frames can be checked there.

This shows what the program sends. What an RP332 does with a frame is known
only where the last column names a test. No test has switched the printer off
and on, so it is unknown whether any setting lasts. The encoders are in
`crates/rongta-escpos/src/rp332.rs`.

| Setting | Bytes (hex) | On an RP332 |
|---------|-------------|-------------|
| Black mark on, off | `1F 1B 1F 80 04 05 06 44`, `... 66` | not tested |
| Black mark length, width | `1F 1B 1F 81 04 05 06 hi lo`, `1F 1B 1F 82 04 05 06 hi lo` | not tested |
| Print start, cut position after the mark | `1D 28 46 04 00 01 00 hi lo`, `1D 28 46 04 00 02 00 hi lo` | not tested |
| Paper save | `1D 28 45 10 00 05 65 TOP 00 66 BOT 00 67 LI 00 68 LF 00 69 BC 00`, then `1D 28 45 04 00 02 4F 55 54` | works, also after `ESC @`, and can be undone |
| Print width mode, 80 or 58 mm | `1F 1B 1F A4 01 02 03 11 12 13 55`, `... 33` | works, also after `ESC @`, and can be undone |
| Alarm sound, light | `1F 1B 1F 19 02 vv`, `1F 1B 1F 19 03 vv` | not tested |
| Cutter counter (query) | `1F 1B 1F 19 00 02` | not tested |
| DHCP | `1F 62 44 vv` (`00` off, `01` on) | not tested |
| Static address | `1F 62 44 00`, then `1F 69 a b c d 1F 25 00 m1 m2 m3 m4 1F 25 01 g1 g2 g3 g4` | not tested |
| MAC address | `1F 6D m1 m2 m3 m4 m5 m6` | not tested |
| Ethernet duplex | `1F 70 x y z` | not tested |
| Base settings | `1F 73` with nine values, `1F 72 AR`, `1F 74 BAP` | never sent |
| Heat time | `1F 68 01 lo hi 1F 68 00 lo hi` | changes the heat value on the self-test page, no visible effect |
| Print speed | `1F 1B 1F 96 ...` | no change |

* The black mark values are millimetres times 8, high byte first. The two
  positions are signed.
* Paper save: `TOP` and `BOT` are 0 or 1. `LI`, `LF` and `BC` reduce line
  spacing, line feeds and barcode height by 0, 25, 50 or 75 % (0 to 3).
* Alarm: that `01` means on is an assumption, because the labels in the dialog
  were not read.
* The answer to the cutter counter query has the cuts in bytes 6 to 9 and the
  metres as a 32-bit float in bytes 10 to 13, both high byte first. This was
  read from V2.59.0 and not compared with a real answer.
* The base settings frame rewrites baud rate, parity, code page, font and more
  at once, and the printer cannot report the old values. Wrongta has an encoder
  for it that nothing calls.
* The heat and speed frames are in code that the dialog cannot reach.
* Wrongta never builds a frame that starts with `1F 77`. Rongta uses it for
  Wi-Fi and for the 76 mm paper mode of other models.

## Defects found

1. **Multiple identical printers are unreachable** (the reported issue).
   * `ToolUseDll!getUSBPrinterByPidVid` (0x100040a9) enumerates USBPRINT
     interfaces and returns the *first* path containing `VID_xxxx`/`PID_xxxx`.
   * `RongtaUSBMon!FUN_10001f7a` (0x10001f7a) binds a port name `(N)` to a
     device by comparing `N+1` with the last digit of the USB instance id, a
     heuristic that is unstable across re-plugging and collides for identical
     devices.
2. **Unsafe buffer use in `getAllRongTaUSBPrinter`** (0x10003ee9): `wcscpy_s`
   is given the *source* length as destination size, so a small caller buffer
   is overflowed instead of rejected.
3. **Broken overlapped write** (`USBDevice::_write`, 0x10005e7e): the
   `OVERLAPPED` has no event, `WaitForSingleObject` waits on the file handle
   rather than the operation, and a short write is reported as error 0x404
   without retrying the remaining bytes.
4. **Port state is process-global**: the monitor keeps a single current port
   context, so concurrent jobs for different printers interfere.

## Limits of this analysis

* The PrinterTool GUI's ~2000 functions are dialog glue over ToolUseDll;
  its behaviour was reconstructed from its resources, gettext catalog and
  the ToolUseDll interface rather than a full function-by-function rewrite.
* `UNIDRV.DLL`, `UNIDRVUI.DLL` and `UNIRES.DLL` are Microsoft binaries, not
  Rongta code, and were not analysed.
* This analysis ran no vendor binary and had no printer or Windows host, so
  the statements above about the vendor's runtime behaviour rest on static
  evidence only. Wrongta itself was tested successfully afterwards: v0.4.0
  ran on Windows 11 26H2 (x64) with two USB-connected RP332 printers. See
  [Verification status](windows-integration.md#verification-status).
