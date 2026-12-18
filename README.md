# Rongta receipt-printer driver - Rust reimplementation

This repository contains a clean-room Rust reimplementation of the Rongta
thermal receipt-printer driver stack and its `PrinterTool` companion app, plus
the tooling used to reverse engineer the original binaries. It is not vendor
software and is not published by Rongta.

The most important behavioral change is that **several identical printers can
be used over USB at the same time**. The original stack addressed a device by
its VID/PID pair and always opened the first match, so a second printer of the
same model was unreachable.

> **Status:** nothing in this project has been run on a Windows machine or a
> real printer yet. The Windows-specific code is only cross-compiled (by
> `cargo xwin` in CI); its platform-independent logic is unit-tested on
> Linux, and the Win32 FFI code itself has never been executed. See [Known limitations](#known-limitations--not-yet-verified-on-hardware).

## Layout

```
crates/
  rongta-usb/       USB printer discovery + I/O with stable per-device identity
  rongta-escpos/    ESC/POS command builder and status parser
  rongta-settings/  Settings model shared by the GUI, CLI and driver
  rongta-app/       Application state shared by the GUI and CLI
  rongta-monreg/    Monitor registry layout, port-name/setting validators (shared rlib)
  rongta-mon/       Port monitor DLL (replaces RongtaUSBMon.dll; cdylib only)
  rongta-driver/    UniDrv GPD generation, driver + queue installation
  rongta-ui/        OEM UI plug-in: Rongta settings page in Windows printer properties
  rongta-tool/      CLI (replaces PrinterTool.exe / ToolUseDll.dll workflows)
  rongta-gui/       GUI (replaces the PrinterTool.exe windows)
tools/
  inno_extract.py   Inno Setup payload extractor used to unpack the vendor installers
docs/               Reverse-engineering notes and design documentation
```

`vendor/` (the original package) and `work/` (reverse-engineering output) are
proprietary material kept only in the maintainers' local checkouts. They are
listed in `.gitignore`, so a clone and CI do not have them, and nothing in the
build needs them.

## Supported targets

| Platform          | Rust target                 | Toolchain                        |
|-------------------|-----------------------------|----------------------------------|
| Windows x86       | `i686-pc-windows-msvc`       | `cargo xwin` (MSVC libs from Microsoft) |
| Windows x86_64    | `x86_64-pc-windows-msvc`     | `cargo xwin` (MSVC libs from Microsoft) |
| Windows ARM64     | `aarch64-pc-windows-msvc`    | `cargo xwin` (MSVC libs from Microsoft) |

Minimum Windows version: **Windows 10 version 1607 or later** (x86, x64 or
ARM64). Rust's MSVC targets need Windows 10, and the System32-only import
loading described under [Building](#building) takes effect from 1607.
`rongta-gui` additionally needs a working OpenGL 2.0 or later driver (it
draws with eframe's `glow` backend). It will not start where only Windows'
built-in OpenGL 1.1 software fallback is available, which can be the case in
some VMs, Hyper-V basic display, some Remote Desktop sessions and ARM64
devices without the OpenGL compatibility pack; none of this has been tested.
`rongta-tool` has no such requirement.

The `i686-pc-windows-gnu` and `x86_64-pc-windows-gnu` targets (mingw-w64)
also build and are handy for development, but they lack the hardening
described below, so releases are built for the MSVC targets only.

Each release has one zip per architecture (`rongta-<version>-x86.zip`,
`-x64.zip`, `-arm64.zip`), and each zip holds only that architecture's
binaries. Install the zip that matches Windows: x64 on 64-bit Intel/AMD
Windows, ARM64 on ARM64 Windows, x86 on 32-bit Windows. The installer refuses
an x86 build on x64 Windows (WOW64) and an x64 build on ARM64 Windows. (The
vendor's own `DriverInstall` package, by contrast, put 32-bit and 64-bit
drivers in its x86 installer and had a separate `DriverInstallArm64`.)

The minimum supported Rust version is 1.95 (required by eframe/egui 0.38;
at least 1.81 is needed anyway for abort-on-unwind at the FFI boundary). CI
uses Rust 1.100.1.

## Building

One-time setup:

```sh
rustup target add i686-pc-windows-msvc x86_64-pc-windows-msvc aarch64-pc-windows-msvc
cargo install cargo-xwin --locked     # CI pins cargo-xwin 0.25.0
```

`cargo xwin` downloads the MSVC CRT and Windows SDK from Microsoft on first
use. Those files are under Microsoft's license terms; by using `cargo xwin`
you accept them. CI sets `XWIN_VERSION=17`, which selects the Visual Studio
2022 manifest (also cargo-xwin's default). The CRT and SDK versions
themselves are not pinned: cargo-xwin takes the latest ones in that manifest
unless `XWIN_CRT_VERSION`/`XWIN_SDK_VERSION` are set, so they can change when
Microsoft updates it.

By default cargo-xwin 0.25 downloads only the x86_64 and aarch64 libraries.
The 32-bit build needs `XWIN_ARCH` to include `x86`, or its link fails (CI
sets `XWIN_ARCH` to the target's architecture in each job):

```sh
# Windows 32-bit, 64-bit and ARM64 (same commands as CI)
export XWIN_ARCH=x86,x86_64,aarch64
cargo xwin build --workspace --release --locked --target i686-pc-windows-msvc
cargo xwin build --workspace --release --locked --target x86_64-pc-windows-msvc
cargo xwin build --workspace --release --locked --target aarch64-pc-windows-msvc

# Host tests (Linux/macOS run the platform-independent parts)
cargo test --workspace --locked
```

Do not set `RUSTFLAGS` or `CARGO_ENCODED_RUSTFLAGS`: they replace the
hardening flags in `.cargo/config.toml`. For the MSVC targets those flags:

* link the C runtime statically (no VC++ Redistributable is needed, and the
  binaries import no `VCRUNTIME140.dll`/`api-ms-win-crt-*`);
* enable Control Flow Guard for the Rust code compiled here (this workspace
  and its dependencies). The precompiled Rust standard library is not
  CFG-instrumented, so coverage is partial;
* set `DependentLoadFlags` to `LOAD_LIBRARY_SEARCH_SYSTEM32`, so static
  imports resolve from System32 only (Windows 10 1607 and later).

GNU ld cannot emit CFG tables or `DEPENDENTLOADFLAG`: a GNU build of the GUI
or the tool loads some of its imports (`dwmapi.dll`, `uxtheme.dll`,
`USERENV.dll`, ...) from its own folder before any code runs, so never run a
GNU build elevated from a folder other users can write.

The release profile keeps `overflow-checks = true` and `panic = "unwind"`:
an arithmetic overflow becomes a panic that every exported entry point
catches, instead of a silently wrapped length inside `spoolsv.exe`. (Running
out of memory, a stack overflow or a panic while unwinding still abort the
process; see [Security model](#security-model-and-residual-risks).)

Artifacts:

* `target/<target>/release/rongta_mon.dll` - the port monitor
* `target/<target>/release/rongta-tool.exe` - the command-line tool
* `target/<target>/release/rongta-gui.exe` - the graphical tool
* `target/<target>/release/rongta_ui.dll` - the Windows printer-properties plug-in

`rongta_mon.dll` exports only `InitializePrintMonitor2`; `rongta_ui.dll`
exports only `DllGetClassObject` and `DllCanUnloadNow`.

### Releases

CI (`.github/workflows/build.yml`) runs on Ubuntu only. It pins every action
to a commit SHA, pins the Rust toolchain and cargo-xwin, builds with
`--locked`, never restores the build cache into a tag build, and checks every
shipped PE file:

* it fails if a binary statically imports a known C/C++ runtime DLL
  (`vcruntime*`, `msvcp*`, `api-ms-win-crt-*`, `ucrtbase`, the mingw
  runtimes, `concrt*`). This is a denylist, not proof that only OS DLLs are
  imported, and delay-load imports are not inspected;
* it fails if the CFG bit or `DependentLoadFlags` 0x800 is missing.

What CI does **not** do: run anything on Windows, run clippy or rustfmt, or
verify signatures after signing.

Release contents:

* Each zip contains the four binaries, this `README.md` and a
  `SHA256SUMS.txt`. The `docs/` folder is not in the zip; read it in the
  repository at the release tag.
* Tagged releases (`v*`) also carry a top-level `SHA256SUMS.txt` and, when
  GitHub allows it, a build-provenance attestation (`gh attestation verify
  <zip> -R OWNER/REPO`). The attestation step is allowed to fail (it is
  unavailable for private repositories on some plans), so a release can lack
  it. It covers the zips as repacked by the signing job and names the release
  workflow run.
* Branch and pull-request builds are uploaded as workflow artifacts named
  `rongta-<arch>`, each holding `rongta-<12-char sha>-<arch>.zip`. For a
  pull request the sha is GitHub's synthetic merge commit, not the PR's head
  commit. These builds are never signed.

Signing is optional and off by default; see [Code signing](#code-signing).

## Code signing

**Signing is optional. In the default Windows configuration, unsigned builds
install and print exactly like signed ones.** Releases are currently
unsigned. Nothing in this project checks a signature:

* `rongta_mon.dll` is registered with `AddMonitorW`. The spooler loads
  user-mode port monitors without a signature check.
* The driver is installed with `AddPrinterDriverExW` (`DRIVER_INFO_3`, no INF
  and no catalog). That non-package install runs no driver-signing check.
  This is also why a package-aware INF was not used: it would need a signed
  catalog (see `docs/design.md`).
* `rongta_ui.dll` is a user-mode UniDrv OEM UI plug-in, loaded without a
  signature requirement.
* `UNIDRV.DLL`, `UNIDRVUI.DLL` and `UNIRES.DLL` are Microsoft-signed inbox
  files taken from the running Windows.
* `rongta-tool.exe` and `rongta-gui.exe` have no embedded manifest and no
  version resource; nothing in them depends on a signature.
* The installer itself checks only each file's PE machine type, never an
  Authenticode signature.

### When unsigned binaries do matter

* **SmartScreen and Mark-of-the-Web.** A zip downloaded from GitHub carries
  the Mark-of-the-Web, and Explorer passes it on to the extracted files.
  Starting `rongta-gui.exe` or `rongta-tool.exe` from Explorer can then show
  "Windows protected your PC". Signing alone does not reliably remove this:
  SmartScreen reputation builds up over time, and since 2024 EV certificates
  no longer get it at once. Avoid the prompt by verifying the zip and then
  running `Unblock-File` on it before extracting (see
  [Installing](#installing-the-printers-in-windows)). Whether a launch from an
  elevated command prompt also triggers the prompt has not been verified;
  unblocking the zip makes the question moot. The UAC prompt for an unsigned
  program says "Unknown publisher"; that is cosmetic.
* **App Control for Business (WDAC) with user-mode code integrity
  enforced.** Unsigned `rongta_mon.dll` will not load into `spoolsv.exe`, so
  the ports are missing and nothing prints. Unsigned `rongta_ui.dll` gives no
  Rongta property page, and the EXEs are blocked. Either add file-hash rules
  (they work unsigned but must be updated for every release) or sign the
  release and add a publisher rule for that certificate.
* **Smart App Control** (Windows 11 clean installs, in enforcement mode)
  blocks unsigned code that has no cloud reputation. It is built on App
  Control, so DLLs are covered too. Its exact behaviour for a DLL loaded into
  `spoolsv.exe` has not been verified.
* **Windows Protected Print Mode** (Windows 11 24H2 and later, opt-in) allows
  only Microsoft's inbox IPP/Mopria class driver. The Rongta UniDrv driver,
  the OEM UI page and (assume) the port monitor cannot be used with it,
  signed or not.
* **Point and Print / shared queues.** Since KB5005652 (August 2021),
  non-administrators cannot install a printer driver from `\\server\queue`
  by default (`RestrictDriverInstallationToAdministrators=1`), signed or not.
  Signing this non-package driver would not change that: an administrator
  must install the driver on each client (for example with `rongta-tool
  install` on the client). The Rongta page is read-only on printer
  connections anyway.
* **Antivirus/EDR and Attack Surface Reduction rules** (for example "Block
  executable files unless they meet a prevalence, age, or trusted list
  criterion") may block or flag unsigned, rarely seen EXEs, and an unsigned
  DLL loaded into `spoolsv.exe`.

### Enabling signing later

The `sign` job in `build.yml` signs the four binaries of every tagged
release with `osslsigncode` when a PKCS#12 (PFX) file is configured. What
kind of certificate you can use decides the route:

* **Publicly trusted certificate (SmartScreen reputation, any machine).**
  Since 1 June 2023 the CA/Browser Forum requires the private key of every
  publicly trusted OV or EV code-signing certificate to be generated and kept
  on certified hardware (a token or an HSM). A public CA therefore no longer
  hands out a PFX that could be stored as a GitHub secret, and the existing
  PFX path cannot use such a certificate. Use a cloud signer instead, which
  needs workflow changes:
  * **Azure Artifact Signing** (formerly Trusted Signing; check the current
    product and GitHub action names) is the simplest. Microsoft issues
    short-lived certificates that chain to a root Windows trusts, so a
    timestamp is mandatory. The workflow logs in with `azure/login` over
    OpenID Connect, so no secret is stored. Eligibility depends on identity
    validation (organisations with a verifiable history; individual
    developers only in some countries; check the current terms). Changes
    needed: `permissions: id-token: write` on the `sign` job (it now inherits
    only `contents: read`); a federated credential in Azure for the subject
    `repo:OWNER/REPO:environment:release-signing`; the identity needs the
    "Certificate Profile Signer" role (check the current role name);
    repository or environment variables for the endpoint, account and
    certificate profile; and a signer that supports the service, either
    Microsoft's action on a `windows-latest` runner or
    [jsign](https://ebourg.github.io/jsign/) on Linux. The `osslsigncode` step
    as written cannot use it.
  * **A CA-issued OV/EV certificate in a cloud HSM** (for example DigiCert
    KeyLocker, SSL.com eSigner, or Azure Key Vault Premium with jsign). The
    `sign` step must be replaced with that vendor's tool.
* **Self-signed or enterprise-CA certificate (your own machines only).** The
  existing PFX path works today. It helps only on machines that trust the
  certificate, for example for an App Control publisher rule or a Trusted
  Publishers deployment through Group Policy. It gives no SmartScreen
  benefit. A self-signed certificate can be made with PowerShell:

  ```powershell
  $cert = New-SelfSignedCertificate -Type CodeSigningCert `
      -Subject "CN=Example Org receipt-printer build" `
      -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddYears(3)
  $pw = Read-Host -AsSecureString "PFX password"
  Export-PfxCertificate -Cert $cert -FilePath signing.pfx -Password $pw
  [Convert]::ToBase64String([IO.File]::ReadAllBytes("signing.pfx")) | Set-Clipboard
  ```

To set up the PFX path in GitHub:

1. Create the environment **Settings > Environments > `release-signing`**
   before the first tag. If it does not exist, GitHub creates it unprotected
   the first time a tag build references it.
2. Under **Deployment branches and tags**, allow only tags matching `v*`.
   Add **required reviewers**. Then also add a tag ruleset (**Settings >
   Rules > Rulesets**) that limits who may create `v*` tags. Without these,
   anyone with write access can push a tag, or a workflow change on a branch
   that names the same environment, and run code next to the key.
3. Add the environment secrets `WINDOWS_SIGNING_PFX_BASE64` (the base64 of
   the PFX, as produced above or with `base64 -w0 signing.pfx`) and, if the
   PFX has a password, `WINDOWS_SIGNING_PFX_PASSWORD`. Do not use repository
   secrets.
4. Optionally set `SIGNING_TIMESTAMP_URL` as a repository or environment
   variable. The default is `http://timestamp.digicert.com`; it must be an
   RFC 3161 time-stamping service (`osslsigncode -ts`).

Side effects to know about:

* The `sign` job runs for every `v*` tag, in the `release-signing`
  environment, whether or not a secret is set, and `release` waits for it.
  With required reviewers, every tagged release, signed or unsigned, waits
  for manual approval.
* Secrets never reach pull-request builds: the `sign` job only runs for tag
  pushes, and GitHub does not pass secrets to workflows from forks.
* The job never checks out or builds code and treats the build's zips as
  untrusted input: it accepts only the expected regular files with matching
  checksums, reads them with Python's `zipfile` instead of extracting them,
  and writes the released zips from a fixed file list. The secrets are only
  in the environment of the step that decodes them into files. The decoded
  key file stays on disk until the cleanup step, though, and in between the
  job runs `sudo apt-get install osslsigncode` (an unpinned Ubuntu package,
  with root-run package scripts) and `osslsigncode` itself.
* Every signature carries the description "Rongta receipt printer driver"
  (`osslsigncode -n`). The certificate subject identifies whoever owns the
  signing key, not Rongta; this project is not vendor software.
* CI does not verify the signatures it makes. Check a signed file on Windows
  with `Get-AuthenticodeSignature .\rongta-tool.exe` or on Linux with
  `osslsigncode verify -in rongta-tool.exe`.

## Using the tool

`rongta-tool --help` and `rongta-tool <command> --help` describe every
option. The commands:

```text
# Printers and device I/O (USB)
rongta-tool list                       # connected printers with stable IDs
rongta-tool info                       # details of the selected printer
rongta-tool id                         # manufacturer/model/serial, VID:PID, path, port
rongta-tool status                     # paper/cover/error status (DLE EOT 1-4)
rongta-tool test                       # short ESC/POS test receipt, then a partial cut
rongta-tool init                       # ESC @
rongta-tool cut --feed 3 --mode full   # feed 3 lines, then cut (mode: full|partial, default partial)
rongta-tool send --hex "1b 40 0a"      # raw bytes
rongta-tool send --text "Hello"        # raw UTF-8 bytes of the text
rongta-tool gui [--demo]               # start the graphical tool

# Settings
rongta-tool settings list              # every setting with its value
rongta-tool settings set density 12 [--apply]
rongta-tool settings apply             # send the settings to the printer
rongta-tool settings save | load | reset
rongta-tool settings export --file rp80.ini
rongta-tool settings import --file rp80.ini

# Windows integration (see "Installing the printers in Windows")
rongta-tool install [--dll <path>]     # program files, monitor, driver, one queue per printer
rongta-tool uninstall [--monitor]      # remove the Rongta queues (and the monitor)
rongta-tool queues                     # list the Rongta queues
rongta-tool ports [list]               # ports known to the monitor
rongta-tool ports delete "RongtaUSB PORT:ID-5_2a5d1e1_0_2"  # remove an unused port
rongta-tool monitor install --dll <path> | uninstall | status

# Generated driver data
rongta-tool driver models              # known models and driver variants
rongta-tool driver gpd --paper 80 --dpi 203 [--file out.gpd]
```

Notes on individual commands:

* `test` prints a fixed ESC/POS receipt ("RONGTA", "Printer test", ...) and
  cuts. The printer's built-in self test (`GS ( A`) is only sent by the
  GUI's "Self test" button.
* `id` shows the fields parsed from the printer's IEEE-1284 ID, not the raw
  ID string; `info` shows the same plus the identity and USB instance.
* `send --hex` takes two-digit hex pairs; spaces and commas are ignored and
  `0x` prefixes are not accepted (`"1b 40 0a"`, `"1B,40,0A"` and `"1B400A"`
  are the same). `send --text` sends the text's UTF-8 bytes as they are: no
  code-page conversion and no line feed is added.
* `cut --feed` counts lines (0-255, default 1).
* `status` prints a one-line summary and then a Rust debug dump of the
  decoded report. The dump is meant for people, not scripts, and its format
  may change. When the printer was opened but some answer was missing or
  invalid, stderr gets `valid answers (registers 1-4): 12 -- ..` (`--` where
  a register gave no valid answer) before the error; earlier failures (lock
  busy, open or identity-check failure, no printer) print only the error.
  A register is asked again once only after an invalid answer; a read or
  write timeout fails that register at once. A silent printer therefore
  costs about four times `--timeout` (up to eight with garbled answers),
  plus the device-lock wait, the input draining before each request and the
  1284 ID re-enumeration done after opening; treat this as approximate.
* `gui` starts `rongta-gui` next to the tool or, on Windows, in
  `%ProgramFiles%\Rongta`; it never searches `PATH` on Windows. It returns
  as soon as the GUI has started. Run elevated, it starts an elevated GUI
  from that folder, so keep the tool in an administrator-only folder.
* `rongta-gui` itself accepts `--demo` (simulated printers) and
  `--self-check` (render every page and dialog headlessly, then exit).
  `--demo` does not sandbox anything: saving writes real settings files for
  the fake ports, and on Windows the Windows page creates real queues and
  port records for the fake printers.

### Several printers

With more than one printer connected, every device and settings command
needs `--port` or `--id`; otherwise it fails and lists the candidates.

```text
> rongta-tool list
RongtaUSB PORT:SN-A1B2C3                         0FE6:811E  --id serial:A1B2C3
RongtaUSB PORT:ID-5&2a5d1e1&0&2                  0FE6:811E  --id instance:5&2a5d1e1&0&2  [serial shared with another printer]
RongtaUSB PORT:ID-5&2a5d1e1&0&3                  0FE6:811E  --id instance:5&2a5d1e1&0&3  [serial shared with another printer]

> rongta-tool test --id serial:A1B2C3
> rongta-tool status --port "RongtaUSB PORT:ID-5&2a5d1e1&0&2"
> rongta-tool settings set density 12 --apply --id "ID-5&2a5d1e1&0&3"
```

* `--port` must be the exact (case-sensitive) port name that `list` shows.
* `--id` accepts `serial:X`, `instance:Y` or a port token (`SN-X`, `ID-Y`).
  Matching is exact and case-sensitive (`serial:a1` does not find `A1`). An
  `ID-<instance>` token also finds a printer that is identified by serial,
  because a USB instance always names exactly one device. Serial values with
  unusual characters are sanitized the same way as port names, so copy the
  value from `list`.
* Instance values contain `&`, which `cmd.exe` and PowerShell treat as an
  operator: always quote them (`--id "instance:5&2a5d1e1&0&2"`).
* `--port` and `--id` may appear before or after the subcommand, and cannot
  be combined.
* Without either, device and settings commands only run when exactly one
  printer is connected; otherwise they fail and list the candidates.
* When two printers report the same USB serial number (or serials that
  differ only in letter case), both are identified by their USB port
  (`instance:...`, shown by `list`), because a cloned serial must never steer
  one printer's jobs to another. Such an identity normally follows the USB
  socket: if you swap the printers between sockets, the names swap too.
  (That is the case for printers without a USB serial-number descriptor;
  for one that has such a descriptor, Windows' instance ID is that serial
  and follows the printer instead. Not verified with real printers.)

`--port`, `--id` and `--timeout` are accepted by every command (clap lists
them everywhere) but only used by `info`, `id`, `status`, `test`, `init`,
`cut`, `send` and `settings`. `list`, `ports` (including `ports delete`,
which takes the port name as its own argument), `monitor`, `install`,
`uninstall`, `queues`, `driver` and `gui` ignore them without an error.
`install` always handles every connected printer.

`--timeout` (1 to 3600000 ms, default 3000) bounds every read and write and
the wait for the device lock of the commands that talk to the printer
(`status`, `test`, `init`, `cut`, `send`, `settings apply`, `settings set
--apply`). It does not affect `list`, `info` or `id`. The GUI has no timeout
option and always uses 3 s. While a spooled job is printing, a device command
waits for it and fails with "busy" after the timeout.

### Exit status and output

* Success exits 0. Any error prints `error: ...` to stderr and exits 1. A
  command-line usage error (unknown command or option, bad value) exits 2.
  Results go to stdout, warnings to stderr.
* `status` exits 1 unless the printer gives a valid answer to all four
  `DLE EOT` requests.
* `list` with no printer prints "no USB printer found" and exits 0.
* `ports` prints the ports it found and then exits 1 if USB enumeration
  failed (the list is then incomplete).
* `monitor status` exits 0 whether or not the monitor is registered (read
  its output), and only prints a warning when the tool's architecture does
  not match Windows.
* `gui` exits 0 as soon as the GUI process has started.
* `settings save/set/import/reset` exit 1 when the INI was saved but the
  registry could not be updated; `settings set --apply` can exit 1 after both
  saving and applying, for the same reason.
* `install` exits 1 when any step failed, and also when some ports differ
  only in letter case (those printers get no queue), even if everything else
  was installed.
* `rongta-gui`: an unknown argument exits 1, `--help` exits 0,
  `--self-check` exits 0 when every page rendered; a rendering failure there
  is a panic and exits 101.

## Settings

### Where settings are stored

There are three separate stores. Knowing which is which explains most
surprises:

1. **Your settings profiles** (per user, INI files), used by the GUI and
   CLI. On Windows they are in `%APPDATA%\Rongta` (the roaming profile). If
   `APPDATA` is not set, a relative `rongta` folder in the current directory
   is used. On other systems they are in `$XDG_CONFIG_HOME/rongta` or
   `~/.config/rongta`. Files:
   * `RongtaUSB_PORT_<token>.ini` for a port whose token has only upper-case
     letters, digits, `-` and `.` (for example `RongtaUSB_PORT_SN-A1B2C3.ini`),
     otherwise `<readable name>~<16 hex digits>.ini` (for example for an
     `ID-5&2a5d1e1&0&2` port);
   * `default.ini`, the default profile;
   * `<profile file name>.lastsync` next to a port's profile (see below);
   * files named by v0.2.0 and earlier are still read.
2. **The per-port registry store** of the port monitor,
   `HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor\Ports\<port>\Settings`.
   It is edited on the printer's **Rongta** property page and readable by
   every user. Writing needs an elevated administrator: open the printer
   properties elevated, since an unelevated administrator gets a permission
   error under UAC (not verified on Windows). It never holds the Wi-Fi
   key.
3. **The Windows queue's own print settings** (Printer properties >
   Advanced/Device Settings and Printing preferences): paper size, density,
   speed, code page, font, cut, feed, buzzer, drawer and so on. These come
   from the generated GPD and are what Windows print jobs use.

The first two are kept in step by the GUI and CLI. **The third is separate.**
Each Windows print job sends the queue's own mode settings at the start of
the document, so a density set with `rongta-tool settings set density 12
--apply` or on the Rongta page lasts only until the next Windows job, which
sends the queue's density instead. The port monitor never sends the values
from the registry store. The queues' defaults (including the default Paper
Cut option) come from the built-in defaults, not from your profile or the
port's values. To change how Windows jobs print, change the queue's printing
preferences.

### How a profile is loaded

When a printer is selected (GUI or CLI), its settings are built like this:

1. the port's own profile file, else a file name an earlier version used for
   it, else `default.ini`, else the built-in defaults. A port without a
   profile of its own therefore starts from `default.ini`;
2. then values from the per-port registry store are laid on top, when the
   port has a registry entry (the installer creates them):
   * if the port's own profile file exists **and** has a `.lastsync` file, a
     registry value wins only if it differs from the value recorded in
     `.lastsync`, that is, if it was changed (on the property page) since you
     last saved this printer's settings. A user without administrator rights
     therefore keeps their own changes instead of seeing them revert;
   * otherwise (the profile came from a legacy name or `default.ini`, or
     there is no `.lastsync`) every registry value wins.

`.lastsync` is written when you save a printer's settings while that
printer's port has a registry entry. Before `install` has created the entry,
no `.lastsync` is written, so the first load after `install` takes every
registry value.

Profiles written by earlier versions are loaded value by value; values that
no longer validate are skipped with a warning. Imports are strict.

### Settings commands

* `settings list` prints every setting with a display form that may include
  units (`3 lines`, `80 mm (576 dots)`). The Wi-Fi key is shown as `********`.
* `settings set <id> <value>`: `<id>` is the name `settings list` shows.
  Values are a bare integer for numbers (`12`, not `12 lines`), on/off,
  true/false, yes/no or 1/0 for toggles, and an option label
  (case-insensitive, as shown by `list`) or its number for choices. Out of
  range values are refused with an error; the GUI shows each setting's range
  and help.
* `settings save/set/import/reset` write the INI profile, then the changed
  values to the registry store (administrator rights needed; without them the
  command exits 1 after saving the INI). `settings import` saves at once.
* `settings apply` sends the configuration to the printer only. It never
  feeds, cuts, beeps or opens the cash drawer, and it does not update the
  registry store.
* `settings load` shows which profile file is used and the merged values.
  "none saved for <port> (using ...default.ini)" is printed even when
  `default.ini` does not exist either (the built-in defaults are then used).
  The line about merged port monitor settings is printed whenever the port
  has a registry entry; without a profile of its own all registry values are
  merged.
* `settings export --file` writes all settings **including the Wi-Fi key in
  plain text**.
* With no printer connected, `list/save/set/import/reset/export` use
  `default.ini`, while `apply` and `load` fail with "no printer connected".
  If USB enumeration fails and no `--port`/`--id` was given, the commands
  only warn and also use `default.ini`, even if printers are attached.

### Settings that are stored but never sent

Only the "mode" settings have an ESC/POS encoding (density, speed, paper
width, code page, font, Chinese mode, panel buttons, alignment, inverse,
line spacing, left margin) and are sent by "Apply". Feed lines, cut mode,
auto cut, buzzer and drawer kick are end-of-job actions, and **in this
version your profile's or a port's values for them never reach the printer
or the queue either**: neither the GUI, the CLI nor the monitor sends an
end-of-job sequence, and the queue's Paper Cut, Feed Lines, Buzzer and Cash
drawer defaults come from the built-in defaults; change them in the queue's
printing preferences. **The device-configuration settings
are stored only and this version has no way to send them to the printer**:
Wi-Fi (mode, SSID, key), network (DHCP, IP, mask, gateway, port), serial
(baud, bits, parity, stop bits, handshake), black mark, heat time/interval,
logo slot, paper save, auto reprint and print mode. The GUI labels them
"device configuration".

`paper_width` is sent as the 203 dpi dot count (384, 512 or 576 dots) on
every printer, including the 180 dpi 80 mm model, whose head is 512 dots
wide.

### The Wi-Fi key

The Wi-Fi key is never written to the registry. It is, however, stored in
plain text in your INI profiles under `%APPDATA%\Rongta` (which roams with
your profile), and `rongta-tool settings export` always includes it. The GUI
exports without it unless "Export secrets" is ticked. Treat profiles and CLI
exports as secrets, or clear the key before sharing them.

### GUI and CLI differences

| | GUI | CLI |
|---|---|---|
| Import | loads the file; you must press Save | saves the profile and the registry at once |
| Defaults / reset | resets the editor only; Save to keep | `settings reset` saves |
| Apply | sends to the printer, **then writes the changed values to the registry store** (no INI save, no `.lastsync`, so the next load treats them as property-page changes) | `settings apply` sends to the printer only |
| `default.ini` | cannot be edited (Save and Load need a selected printer) | used whenever no printer is selected |
| Export/import path | defaults to the relative `rongta-settings.ini`, resolved against the GUI's working directory (System32 or `%ProgramFiles%\Rongta` when started from the property page or a shortcut); type an absolute path | the `--file` path |
| Barcode, QR, logo, formatted text, editable test page, built-in self test | Tools page | not available (use `send`) |

## Installing the printers in Windows

### Before you start

* **Remove the vendor's Rongta driver first.** The vendor installer
  registers a port monitor with the same name, "RongtaUSB Printer Monitor"
  (`RongtaUSBMon.dll`). While it is registered, `install` sees the name,
  does not register this project's monitor, and the spooler keeps loading
  the vendor DLL; `monitor status` also says "registered". Vendor queues use
  vendor driver names, so `install` neither keeps nor moves them, creates a
  second queue for each printer, and those queues block `uninstall
  --monitor`. Use the vendor's uninstaller, or delete the vendor queues (and
  optionally their drivers) in Settings or Print Management, then run
  `rongta-tool monitor uninstall` (it removes the registration by name,
  whichever DLL it points to) and restart the Print Spooler. The vendor's
  uninstaller has not been tested with this project.
* **Verify and unblock the download.** Check the zip against the release's
  `SHA256SUMS.txt` (`Get-FileHash .\rongta-<ver>-x64.zip`) or with `gh
  attestation verify <zip> -R OWNER/REPO` when an attestation exists. Then
  run `Unblock-File .\rongta-<ver>-x64.zip` before extracting, so the
  extracted programs do not carry the Mark-of-the-Web (see
  [Code signing](#code-signing)).
* **Extract into a folder only administrators can modify**, for example a
  new folder under `%ProgramFiles%`. The elevated installer copies its files
  from the folder it was started from and checks only their architecture,
  not a signature.
* **Run elevated.** Neither program has a manifest, so Windows never asks
  for elevation by itself: open an administrator command prompt, or
  right-click `rongta-gui.exe` > Run as administrator. Without elevation,
  `install` reports errors for the program-files copy, the System32 copy, the
  monitor and the driver. `install`, `uninstall`, `monitor install/uninstall`
  and `ports delete` need administrator rights; `queues`, `ports` and
  `monitor status` do not.
* Connect every printer you want a queue for.

### Install

```text
rongta-tool install              # uses rongta_mon.dll next to the tool
rongta-tool install --dll C:\path\to\rongta_mon.dll
```

`install`:

1. refuses to run when the package's architecture differs from Windows;
2. copies `rongta-gui.exe`, `rongta-tool.exe`, `rongta_ui.dll` and
   `rongta_mon.dll` into an administrator-only `%ProgramFiles%\Rongta`;
3. copies `rongta_mon.dll` (the one next to the tool, or `--dll`) into
   System32 and registers the port monitor. With `--dll` the System32 copy
   and the `%ProgramFiles%\Rongta` copy can differ. `--dll` is needed only
   when there is no `rongta_mon.dll` next to the tool and the monitor is not
   registered yet; whatever it names is loaded by the spooler as SYSTEM, so
   only point it at a file in an administrator-only folder;
4. installs the four "Rongta Receipt ..." UniDrv drivers;
5. creates one normal Windows print queue per **connected** USB printer,
   with a port record in the registry.

Every printer then appears in Settings > Bluetooth & devices > Printers &
scanners, with its settings in the standard printer property sheets and a
**Rongta** page.

* With no printer connected, `install` installs everything else and creates
  no queue, without a message. Queues and port records are only created for
  printers connected at install time: **run `install` again after connecting
  another printer.**
* Re-running `install` keeps existing Rongta queues and adds queues for new
  printers. It is not a no-op: for every connected printer it rewrites the
  port record (`Identity`, `DevicePath`, and `Timeout` reset to 3000 ms) and
  the port's registry settings from your profile merged with the registry
  values (as described in [How a profile is loaded](#how-a-profile-is-loaded)).
  Exception: when moving an older queue to its new port has to wait for a
  spooler restart (the running monitor does not list the new port yet, or a
  monitor restart is pending), that printer's port record and settings are
  left unchanged until the next `install` run after the restart.
* If `install` replaced a file that was in use, the old file is renamed to
  `<name>.<pid>-<ns>.old` and deleted at the next reboot when that can be
  scheduled. For `rongta_mon.dll` loaded by the spooler, `install` asks you
  to restart the Print Spooler (`net stop spooler && net start spooler`, or
  reboot). A running `rongta-gui.exe`/`rongta-tool.exe` in
  `%ProgramFiles%\Rongta` keeps running the old version until restarted.
* **After a monitor update that asks for a spooler restart, new printers may
  get no queue** (the running monitor does not know their port yet, so
  creating the queue fails). Restart the Print Spooler and run `install`
  again.
* Ports whose names differ only in letter case get no queue, and `install`
  exits non-zero.

The GUI's **Windows printers** page offers the same building blocks, with
differences (start the GUI elevated):

* "Install port monitor" copies the program files to
  `%ProgramFiles%\Rongta` and registers the monitor from there. Press it
  first, also after an upgrade: "Install driver + create queues" never
  installs or updates the monitor, and reports "the Rongta port monitor is
  not installed" if it is missing (it still installs the drivers and tries
  the queues).
* "Install driver + create queues" uses the printer list from the last
  Refresh, and does not skip ports that differ only in letter case.
* There is no monitor removal in the GUI. "Remove all Rongta queues" asks for
  confirmation; the CLI's `uninstall` does not.

More detail (what is written where, the property page, port resolution):
[`docs/windows-integration.md`](docs/windows-integration.md).

### Ports

Ports appear automatically, one per connected printer, named
`RongtaUSB PORT:SN-<serial>` or `RongtaUSB PORT:ID-<USB instance>`. The
Windows "Add Port", "Configure Port" and "Delete Port" buttons are not
supported for this monitor: it ships no monitor UI DLL, and its `MonitorUI`
query returns `ERROR_INVALID_PARAMETER`. What Windows then shows (an error
message, which one, or nothing) has not been observed. There is no
command to add a port: a port for a printer that is not connected exists only
if `install` recorded it. `rongta-tool ports delete <name>` removes a
recorded port that no queue uses. It edits the registry directly, so the
spooler may list the port until it restarts, and a connected printer's port
stays listed while it is connected. To move a queue to another port, use the
Ports tab of the printer's properties.

## Upgrading from v0.2.0 and earlier

v0.2.0 and earlier named every port after the printer's USB instance with
`&` written as `_` (`RongtaUSB PORT:ID-5_2a5d1e1_0_2`): they never read
serial numbers. This version names the same printer `ID-5&2a5d1e1&0&2` or
`SN-<serial>`. The workspace version number is still 0.2.0, so builds cannot
be told apart by version; use the release tag or the checksums.

1. Close `rongta-gui`.
2. Run the new `rongta-tool install` elevated, with the printers connected
   **in the same USB sockets as before**.
3. If it asks for a Print Spooler restart, restart the spooler and run
   `install` again. The first run cannot move queues while the old monitor is
   loaded; those queues stay on their old port (which the new monitor still
   prints to) and `install` warns. New printers may also get no queue until
   the restart.

What `install` does with old queues:

* A Rongta queue on the old-style port of a connected printer is moved to the
  printer's new port instead of getting a second queue. The old port's
  property-page settings are kept, and the old port is removed when nothing
  else uses it.
* Only printers that are connected, in the socket they used before, are
  matched: the old name is derived from the current USB instance. A queue
  whose printer is unplugged or has moved to another socket is not moved; it
  keeps its old port (which no device matches any more), and a moved printer
  gets a second, new queue. Delete the stale queue, then remove its port with
  `rongta-tool ports delete <name>`.
* The old per-user settings files are still read.

Manual cleanup after upgrading:

* **`%ProgramData%\Rongta`.** v0.2.0 staged GPDs and UniDrv copies in
  `%ProgramData%\Rongta\driver` and copied `rongta-gui.exe` to
  `%ProgramData%\Rongta`. Nothing in this version uses that folder. It is
  user-writable, so the installer does not delete it (an elevated recursive
  delete there could be redirected): delete it by hand
  (`rmdir /s /q "%ProgramData%\Rongta"`).
* **`ToolPath`.** v0.2.0 pointed the `ToolPath` registry value at the
  user-writable `%ProgramData%\Rongta\rongta-gui.exe`. This version rewrites
  it to `%ProgramFiles%\Rongta\rongta-gui.exe` when, after the install's
  copy step, that folder holds `rongta-gui.exe`: copied by this run, or
  already there when no `rongta-gui.exe` ships next to the installer. A
  failed copy leaves it unchanged. Nothing in this project reads `ToolPath` any more, but check it
  after upgrading.
* Install also deletes stored secrets (old plaintext `wifi_key` values) from
  the port registry, and the monitor does the same at every spooler start.

## Uninstalling

```text
rongta-tool uninstall            # remove the Rongta queues
rongta-tool uninstall --monitor  # also remove the port monitor
```

* `uninstall` asks for no confirmation. It removes every queue whose driver
  is one of the "Rongta Receipt ..." drivers. If removing any queue fails, it
  stops with an error before the `--monitor` step.
* `--monitor` then unregisters the monitor and deletes
  `System32\rongta_mon.dll`, or schedules the deletion for the next reboot if
  the spooler still has it loaded. A monitor that is not registered is not an
  error.
* `--monitor` fails with "still used by print queues" if **any** queue still
  prints to a `RongtaUSB PORT:` port, whatever its driver (for example a
  Generic/Text queue pointed at the port, or vendor queues), or if a deleted
  queue still has jobs (Windows only marks it for deletion). Delete or move
  those queues, let the jobs drain or cancel them, then run `rongta-tool
  monitor uninstall`.

What stays behind, and how to remove it by hand:

| Leftover | Remove with |
|---|---|
| The four "Rongta Receipt 58mm/76mm/80mm/80mm 180dpi" drivers | Print Management or `printui /s /t2` (Drivers tab), or PowerShell `Get-PrinterDriver \| Where-Object Name -like "Rongta Receipt*" \| Remove-PrinterDriver` |
| `%ProgramFiles%\Rongta` (program files, possible `*.old` files) | delete the folder (elevated) |
| `HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor` (`ToolPath`, port records, Rongta-page settings) | without `--monitor` it stays; whether the spooler deletes it on monitor removal has not been verified; delete it with `regedit` if it remains |
| `System32\rongta_mon.dll.*.old` | delete after a reboot, if a scheduled deletion failed |
| Per-user `%APPDATA%\Rongta` (profiles, `.lastsync`, Wi-Fi key) | delete the folder for each user |
| `%ProgramData%\Rongta` from v0.2.0 | delete the folder |

## Security model and residual risks

The full threat model is in [`docs/design.md`](docs/design.md#threat-model).
In short:

* **Privileged code.** `rongta_mon.dll` runs inside `spoolsv.exe` as SYSTEM.
  Its inputs (the USB device's 1284 ID, the registry, XcvData callers) are
  bounded and validated, and XcvData changes need print-server administrator
  rights. Ordinary panics are caught at every entry point, but running out of
  memory, a stack overflow or a panic during unwinding still abort the
  process, which takes down the Print Spooler (or the property-sheet host
  for `rongta_ui.dll`).
* **The spooler can be bypassed.** The inbox `usbprint` device interface is
  normally openable read/write by any local user (Windows' default, not set
  by this project). Any local user can print directly to a printer, or read
  its status, without the queue's ACLs, pausing or auditing. `rongta-tool`
  and `rongta-gui` add no capability an unprivileged user lacks.
* **The device lock is advisory.** Any local user can hold the lock, or
  create an object with its name first. While a lock the monitor can open is
  held, the first job waits two 15 s periods and then prints without it, and
  every later job on that port waits 15 s before printing unlocked. If the
  name is squatted by an object the monitor cannot open (access denied, or
  another object type), the monitor prints unlocked at once, with no wait.
  The GUI and CLI do not fall back: in both cases they fail with "busy" or
  "cannot lock". A local user can therefore delay printing,
  interleave their own output and block the front ends, but not stop spooled
  printing.
* **USB enumeration is slow for silent devices.** Every port listing queries
  each printer's 1284 ID (up to about 3 s for a device that does not answer),
  and any user can trigger a listing in the spooler.
* **A USB serial number is not authentication.** A device with a Rongta
  VID/PID that reports a victim printer's serial receives that queue's jobs
  while the real printer is absent. An `ID-` (instance) port prints to
  whatever known printer is in that USB socket (for printers without a USB
  serial-number descriptor, whose instance ID is location-based).
* **Other vendors' devices.** The VID/PID list, inherited from the original
  driver, includes some IDs of other brands (for example `04B8:0202`,
  `0A5F:00DC`). Any `usbprint` device with a listed ID gets a RongtaUSB port,
  and `install` creates a Rongta queue for it.
* **Case-insensitive registry.** Ports whose names differ only in case share
  one registry key. This is detected only among printers connected at the
  same time; a printer reporting serial `AB12` connected later can take over
  the stored record of port `SN-ab12`.
* **Secrets.** The Wi-Fi key is kept out of the registry but stored in plain
  text in per-user INI profiles and CLI exports. The port registry store is
  readable by every user. Rongta-page writes are protected only by the ACL
  the port keys inherit from the spooler's `Monitors` key (administrators).
* **Installer trust.** The elevated installer trusts the folder it runs from
  and any `--dll` path: it checks architecture, not signatures. Elevated
  `rongta-tool gui` starts `rongta-gui.exe` from the tool's folder. The
  elevated `install` reads the user's settings folder from the `APPDATA`
  environment variable (falling back to a relative folder); the values are
  validated before they reach the registry.
* **Binary hardening.** Release builds link the CRT statically, carry CFG
  (partial: the precompiled standard library is not instrumented) and load
  static imports from System32 only (Windows 10 1607+). Both programs also
  restrict run-time DLL loading to System32 at start-up; if that call fails
  the default search order is kept without a message. GNU builds have none of
  the load-time protection.
* **Release integrity.** Releases are unsigned by default; verify
  `SHA256SUMS.txt` or the attestation (when present). See
  [Code signing](#code-signing) for the signing job's own limits.

## Known limitations / not yet verified on hardware

Not yet run on Windows or a real printer. Everything below is only
cross-compiled for Windows; where its logic is platform-independent it is
unit-tested on Linux, but the `#[cfg(windows)]` Win32 code (port monitor
entry points, OEM UI, installer, USB I/O) has never run:

* the IEEE-1284 ID query (`IOCTL_USBPRINT_GET_1284_ID` = `0x220034`), its
  response format and length-prefix handling;
* overlapped I/O, timeouts, cancellation and partial-write counts;
* the cross-process device lock (including across sessions) and its DACL;
* the port monitor as loaded by `spoolsv.exe` (MONITOR2 ABI, including the
  32-bit calling convention), `SetJob` through `spoolss.dll`, and how the
  spooler retries a job after `ERROR_BUSY` or `ERROR_DEVICE_NOT_CONNECTED`;
* `AddMonitorW`, `AddPrinterDriverExW`, UniDrv file discovery, queue creation
  and queue migration;
* the Rongta property page and its "Open full tool" launch;
* `DLE EOT` answers from real Rongta firmware;
* the generated GPD on a real UniDrv: raster band spacing, per-page feed and
  cut order, paper sizes;
* what printui or the Settings app show for the Add/Configure/Delete Port
  buttons (the monitor has no UI DLL);
* writing the Rongta page from an unelevated property sheet (expected to
  fail with a permission error even for an administrator under UAC);
* whether `rongta-gui` starts in VMs, Remote Desktop sessions and on ARM64
  devices (it needs an OpenGL 2.0+ driver).

Known limitations:

* USB only. COM, LPT and network printers, UDP printer search, firmware
  download, PDF417 and page mode from the original `PrinterTool` were not
  carried over. Barcode, QR, logo and formatted-text printing are in the GUI
  only.
* Device-configuration settings (Wi-Fi, network, serial, black mark, heat,
  logo slot, paper save, auto reprint, print mode) are stored but cannot be
  sent to the printer.
* "Apply" sends the paper width as 203 dpi dot counts on every model, and
  every queue offers all three paper sizes (58/76/80 mm), even on a 58 mm
  printer.
* The Rongta page and your profiles do not change how Windows print jobs
  print; the queue's own printing preferences do (see
  [Where settings are stored](#where-settings-are-stored)).
* The only end-of-document cut is "Partial cut at end of document" (no
  full cut at the end), and the Feed Lines feed runs after every page, also
  with that option or "Do not cut".
* No command adds a port; the Windows Add/Configure/Delete Port dialogs are
  not supported (no monitor UI DLL). How printui or the Settings app react
  to them has not been observed on Windows.
* Queues are created only for printers connected during `install`.
* The monitor ignores the spooler's `SetPortTimeOuts`; the port's registry
  `Timeout` (100-120000 ms, default 3000) is used, and `install` resets it.
* The workspace version is still 0.2.0, the same as the previous release.

## What was reimplemented

| Original component                | Replacement                | Notes |
|-----------------------------------|----------------------------|-------|
| `ToolUseDll.dll` device layer     | `rongta-usb`               | USB transport, enumeration, identity. COM/LPT/network transports, UDP search and firmware download were dropped |
| `PrinterTool.exe` ESC/POS logic   | `rongta-escpos` + `rongta-tool` | Commands, status, test pages. No PDF417 or page mode |
| `RongtaUSBMon.dll` port monitor   | `rongta-mon`               | All three architectures |
| `RongtaUSBMonUI.dll` add-port UI  | `rongta-tool ports`, XcvData | No dialog. `ports delete` removes unused ports; adding a port needs a custom XcvData `AddPort` client (or `install`) |
| OEM UI DLL (`*UI*.DLL`)           | `rongta-ui`                | Settings page in the normal Windows printer properties |
| `DriverInstall.exe` / `RongTaDriverInstall.exe` | `rongta-driver` + `rongta-tool install` | Port monitor, UniDrv driver and one queue per printer |
| `PrinterTool.exe` GUI             | `rongta-gui` + `rongta-tool` | Native GUI and a scriptable CLI. USB printers only |

Microsoft's `UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL` and the GPD data files
are not Rongta code and are kept as-is; see `docs/design.md` for the reasoning.

## Documentation

These files are in the repository (not in the release zip):

* [`docs/windows-integration.md`](docs/windows-integration.md) - what is
  installed where, the property page, ports, upgrade and uninstall details
* [`docs/design.md`](docs/design.md) - Rust architecture, how the
  multi-printer defect was fixed, threat model
* [`docs/reverse-engineering.md`](docs/reverse-engineering.md) - per-binary
  findings from the decompilation
