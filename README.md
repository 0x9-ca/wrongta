# Rongta receipt-printer driver - Rust reimplementation

This repository contains a clean-room Rust reimplementation of the Rongta
thermal receipt-printer driver stack and its `PrinterTool` companion app, plus
the tooling used to reverse engineer the original binaries. It is not vendor
software and is not published by Rongta.

The most important behavioral change is that **several identical printers can
be used over USB at the same time**. The original stack addressed a device by
its VID/PID pair and always opened the first match, so a second printer of the
same model was unreachable. Two RP332 printers on one PC have been tested, each
printing through its own queue.

Wrongta 0.4.0 removed its custom port monitor. Queues use the USB ports
Windows assigns to each printer, such as `USB001` and `USB003`. See
[docs/design.md](docs/design.md#printing-through-windows-usb-ports) for the reasons.

> **Status: tested successfully on real hardware.** Version 0.4.0 works on
> Windows 11 26H2 (x64) with two Rongta RP332 printers connected by USB at the
> same time. Both printers print through their own Windows queue. Driver
> installation, the settings app, queue settings, status queries, paper save,
> print width mode and [stored logos](#stored-logos) were tested as well. The
> x86 and ARM64 packages have been built and have never been run. See
> [Hardware test status](#hardware-test-status) for the full list and for what
> has not been tested.

## Layout

```
crates/
  rongta-usb/       USB printer discovery + I/O with stable per-device identity
  rongta-escpos/    ESC/POS command builder and status parser
  rongta-settings/  Settings model shared by the GUI, CLI and driver
  rongta-app/       Application state shared by the GUI and CLI
  rongta-monreg/    Port-name/setting validators, the USB ID opt-in store (shared rlib)
  rongta-driver/    UniDrv GPD generation, driver + queue installation
  rongta-ui/        OEM UI plug-in: Rongta settings page in Windows printer properties
  rongta-tool/      CLI wrongta-tool.exe (replaces PrinterTool.exe / ToolUseDll.dll workflows)
  rongta-gui/       GUI wrongta-gui.exe (replaces the PrinterTool.exe windows)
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
`wrongta-gui` additionally needs a working OpenGL 2.0 or later driver (it
draws with eframe's `glow` backend). It will not start where only Windows'
built-in OpenGL 1.1 software fallback is available, which can be the case in
some VMs, Hyper-V basic display, some Remote Desktop sessions and ARM64
devices without the OpenGL compatibility pack; none of this has been tested.
`wrongta-tool` has no such requirement.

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

The release profile keeps `overflow-checks = true` and `panic = "unwind"`
so that integer overflow triggers a panic. See
[Security model](#security-model-and-residual-risks).

Artifacts:

* `target/<target>/release/wrongta-tool.exe` - the command-line tool
* `target/<target>/release/wrongta-gui.exe` - the graphical tool
* `target/<target>/release/wrongta_ui.dll` - the Windows printer-properties plug-in

`wrongta_ui.dll` exports only `DllGetClassObject` and `DllCanUnloadNow`.

### Releases

CI (`.github/workflows/build.yml`) runs the host tests on Linux, builds
the x86, x64 and ARM64 packages, and tests the removal of the old `Ports`
key and of old Wi-Fi keys against the real registry on an elevated Windows
runner. It pins every action
to a commit SHA, pins the Rust toolchain and cargo-xwin, builds with
`--locked`, never restores the build cache into a tag build, and checks every
shipped PE file:

* it fails if a binary statically imports a known C/C++ runtime DLL
  (`vcruntime*`, `msvcp*`, `api-ms-win-crt-*`, `ucrtbase`, the mingw
  runtimes, `concrt*`). This is a denylist, not proof that only OS DLLs are
  imported, and delay-load imports are not inspected;
* it fails if the CFG bit or `DependentLoadFlags` 0x800 is missing.

CI does not run clippy, run rustfmt or verify signatures after signing.

Release contents:

* Each zip contains the three binaries, this `README.md` and a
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

**Signing is optional for the three Wrongta binaries.** The installer
checks the architecture and file permissions of the program files it
copies. It does not require an Authenticode signature on them.

The installer calls `AddPrinterDriverW` (`DRIVER_INFO_3`) with files in the
spooler's driver directory. The default driver uses a generated
`WRONGTA_*.GPD` and four Windows UniDrv files. The installer verifies the
Microsoft signatures on `UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL` and
`STDNAMES.GPD`. The hidden option `wrongta-tool install --ui-plugin` also
registers the OEM UI plug-in `wrongta_ui.dll` and its generated INI file.
The installer checks the owner and write permissions of that DLL and its
folder in the same way as for the program files.

### When unsigned binaries do matter

* **SmartScreen and Mark-of-the-Web.** A zip downloaded from GitHub carries
  the Mark-of-the-Web, and Explorer passes it on to the extracted files.
  Starting `wrongta-gui.exe` or `wrongta-tool.exe` from Explorer can then show
  "Windows protected your PC". Signing alone does not reliably remove this:
  SmartScreen reputation builds up over time, and since 2024 EV certificates
  no longer get it at once. Avoid the prompt by verifying the zip and then
  running `Unblock-File` on it before extracting (see
  [Installing](#installing-the-printers-in-windows)). Whether a launch from an
  elevated command prompt also triggers the prompt has not been verified;
  unblocking the zip makes the question moot. The UAC prompt for an unsigned
  program says "Unknown publisher"; that is cosmetic.
* **App Control for Business (WDAC) with user-mode code integrity
  enforced.** App Control can block both unsigned executables and the
  optional `wrongta_ui.dll` property page. Either add file-hash rules
  (they work unsigned but must be updated for every release) or sign the
  release and add a publisher rule for that certificate.
* **Smart App Control** (Windows 11 clean installs, in enforcement mode)
  blocks unsigned code that has no cloud reputation. It is built on App
  Control, so DLLs are covered too. Its exact behaviour for a DLL loaded into
  `spoolsv.exe` has not been verified.
* **Windows Protected Print Mode** (Windows 11 24H2 and later, opt-in) allows
  only Microsoft's inbox IPP/Mopria class driver. This excludes the Rongta
  UniDrv driver and its optional OEM UI page regardless of signing.
* **Point and Print / shared queues.** Since KB5005652 (August 2021),
  non-administrators cannot install a printer driver from `\\server\queue`
  by default (`RestrictDriverInstallationToAdministrators=1`), signed or not.
  Signing this non-package driver would not change that: an administrator
  must install the driver on each client (for example with `wrongta-tool
  install` on the client). The Rongta page is read-only on printer
  connections anyway.
* **Antivirus/EDR and Attack Surface Reduction rules** (for example "Block
  executable files unless they meet a prevalence, age, or trusted list
  criterion") may block or flag rarely seen unsigned executables and the
  optional UI plug-in.

### Enabling signing later

The `sign` job in `build.yml` signs the three binaries of every tagged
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
  with `Get-AuthenticodeSignature .\wrongta-tool.exe` or on Linux with
  `osslsigncode verify -in wrongta-tool.exe`.

## Using the tool

`wrongta-tool --help` and `wrongta-tool <command> --help` describe the public
options for the following commands.

```text
# Printers and device I/O (USB)
wrongta-tool list                       # connected printers with stable IDs
wrongta-tool info                       # details of the selected printer
wrongta-tool id                         # manufacturer/model/serial, VID:PID, path, port
wrongta-tool status                     # paper/cover/error status (DLE EOT 1-4)
wrongta-tool test                       # short ESC/POS test receipt, then a partial cut
wrongta-tool init                       # ESC @
wrongta-tool cut --feed 3 --mode full   # feed 3 lines, then cut (mode: full|partial, default partial)
wrongta-tool send --hex "1b 40 0a"      # raw bytes
wrongta-tool send --text "Hello"        # raw UTF-8 bytes of the text
wrongta-tool gui [--demo]               # start the graphical tool

# Settings
wrongta-tool settings list              # every setting with its value
wrongta-tool settings set paper_width 80 [--apply]
wrongta-tool settings apply             # send the settings to the printer
wrongta-tool settings save | load | reset
wrongta-tool settings export --file rp80.ini
wrongta-tool settings import --file rp80.ini

# Windows integration (see "Installing the printers in Windows")
wrongta-tool install                    # program files, drivers and Windows USB queues
wrongta-tool install --include-id 04B8:0202  # also handle a non-Rongta ID from the known list
wrongta-tool usb-ids [list]             # handled USB IDs (Rongta's own and allowed ones)
wrongta-tool usb-ids add 04B8:0202 | remove 04B8:0202  # change the allowed IDs (elevated)
wrongta-tool uninstall [--monitor]      # remove queues and optionally the old Wrongta monitor
wrongta-tool queues                     # list the Rongta queues
wrongta-tool ports [list]               # printers by port name, their USB port and queues
wrongta-tool monitor status | uninstall # check registration or remove the old Wrongta monitor
wrongta-tool queue-settings <queue> [--set SETTING=OPTION] [--all-users]

# Generated driver data
wrongta-tool driver models              # known models and driver variants
wrongta-tool driver gpd --paper 80 --dpi 203 [--file out.gpd]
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
* `gui` starts `wrongta-gui` next to the tool or, on Windows, in
  `%ProgramFiles%\Wrongta`; it never searches `PATH` on Windows. It returns
  as soon as the GUI has started. Run elevated, it starts an elevated GUI
  from that folder, so keep the tool in an administrator-only folder.
* `wrongta-gui` itself accepts `--demo` (simulated printers) and
  `--self-check` (render every page and dialog headlessly, then exit).
  In `--demo` mode, saving still writes real profile files and the
  **Windows printers** tab still acts on the local Windows installation.

### Several printers

With more than one printer connected, every device and settings command
needs `--port` or `--id`; otherwise it fails and lists the candidates.

The following example uses three fictional printers.

```text
> wrongta-tool list
Front counter                    USB001   serial DEMO001              0FE6:811E  --id serial:DEMO001
Kitchen                          USB002   serial DEMO002              0FE6:811E  --id instance:5&1&0&2  [serial shared with another printer]
(no Windows queue)               USB003   serial DEMO002              0FE6:811E  --id instance:5&1&0&3  [serial shared with another printer]

> wrongta-tool test --id "serial:<serial>"
> wrongta-tool status --port "RongtaUSB PORT:ID-<instance>"
> wrongta-tool settings set paper_width 80 --apply --id "instance:<instance>"
```

* `list` names each printer by its Rongta print queues as Windows lists them
  now (a queue renamed in Windows shows its new name), found by the Windows
  USB port (`USB001`, ...) behind the printer, never by queue name.
* `--port` takes the printer's settings key `RongtaUSB PORT:<token>`, exact
  and case-sensitive, where `<token>` is the `SN-` or `ID-` token of its
  identity. `--id` is simpler.
* `--id` accepts `serial:X`, `instance:Y` or a port token (`SN-X`, `ID-Y`).
  Matching is exact and case-sensitive. An `ID-<instance>` token also finds
  a printer identified by serial because a USB instance always names
  exactly one device. Copy the value from `list` because the tool sanitizes
  unusual characters in serial numbers.
* Instance values can contain `&`, which `cmd.exe` and PowerShell treat as an
  operator, so quote the entire value, as in `--id "instance:<instance>"`.
* `--port` and `--id` may appear before or after the subcommand, and cannot
  be combined.
* With one connected printer, device and settings commands select it by
  default. With none connected, some settings commands use `default.ini`
  (see [Settings commands](#settings-commands)).
* When two printers report the same USB serial number (or serials that
  differ only in letter case), both are identified by their USB port
  (`instance:...`, shown by `list`), because a cloned serial must never steer
  one printer's jobs to another. Such an identity normally follows the USB
  socket: if you swap the printers between sockets, the names swap too.
  If Windows uses a USB serial number as the instance ID, that ID follows
  the printer. This behavior remains unverified on hardware.

`--port`, `--id` and `--timeout` are accepted by every command (clap lists
them everywhere) but only used by `info`, `id`, `status`, `test`, `init`,
`cut`, `send` and `settings`. Other commands ignore them.

`--timeout` (1 to 3600000 ms, default 3000) bounds every read and write and
the wait for the device lock of the commands that talk to the printer
(`status`, `test`, `init`, `cut`, `send`, `settings apply`, `settings set
--apply`). It does not affect `list`, `info` or `id`. The GUI has no timeout
option and uses 3 s.

Before opening the device, the GUI and CLI check local queues on its
Windows USB port. Wrongta decides once per queue. A printing
flag, an unknown status flag or any other active state blocks all direct
access because even a status query could insert bytes into print data.
Otherwise, finished jobs, paused jobs and jobs in paused queues allow
direct access. A job marked as deleted, printed or complete counts as
finished unless it is spooling or restarting. Windows can mark a job as
retained while it is still printing, so a job marked only as retained
blocks both commands and status queries in an unpaused queue. If such a
job remains in the queue after it has printed, remove it to restore
access. Wrongta ignores the retained flag when other flags are set. The
rule for stopped jobs applies only after Windows clears the printing
flag.

If the printer option "Hold mismatched documents" is on, Windows holds
a job whose settings do not match the printer. A held job alone allows
the `status` query, as does a job stopped by a printer fault. A
spooling or restarting job counts as stopped if Windows reports a
fault for it. Windows can skip a held job and start the next one.

A waiting job (status exactly `0`) blocks the query even behind a held
job unless a printer fault has stopped an earlier job that Windows
does not hold. In a queue with one port, this exception lets you check
whether the printer has run out of paper while later jobs wait. In a
queue with several ports, any waiting job blocks the query because
Windows can send it to this port.
Any held, stopped, waiting or active job blocks all other commands.

If a queue blocks access and Windows is not printing normally in that
queue, the message lists each cause Windows reports for the stopped job.
The printer may be out of paper or offline, user action may be needed, a
printer error may have occurred, or the printer driver may be unable to
print the job. If Windows reports no such cause, the busy message gives
the queue name and job count. Because Windows does not always report
these problems, the busy message also advises users to check the paper,
cover and power if the printer has stopped and to remove any printed
document that remains in the queue. For a queue with several ports, the
message names the queue because the stopped job can belong to another
port.

If the queue service is unavailable, Wrongta treats the port as idle only
when Windows confirms that the Print Spooler service has stopped.

### Exit status and output

* Success exits 0. Any error prints `error: ...` to stderr and exits 1. A
  command-line usage error (unknown command or option, bad value) exits 2.
  Results go to stdout, warnings to stderr.
* `status` exits 1 unless the printer gives a valid answer to all four
  `DLE EOT` requests.
* `list` with no printer prints "no USB printer found" and exits 0.
* If Windows queue enumeration fails, `ports` lists the printers and their
  ports and exits 1. If USB enumeration fails, it exits 1 without a list.
* `monitor status` exits 0 after a successful check, including when no
  monitor is registered. An architecture mismatch produces a warning if
  the tool can start. Both x86 programs refuse to run on 64-bit Windows.
* `gui` exits 0 as soon as the GUI process has started.
* For a profile setting, `settings set --apply` saves the profile after
  validation and before sending, so a failed send can leave a saved change.
* `install` exits 1 on installation errors or if printer selectors differ
  only in letter case. It skips those printers during queue creation.
* `wrongta-gui`: an unknown argument exits 1, `--help` exits 0,
  `--self-check` exits 0 when every page rendered; a rendering failure there
  is a panic and exits 101.

## Settings

### Where settings are stored

Wrongta uses per-user profiles and Windows queue settings.

1. **Your settings profiles** (per user, INI files), used by the GUI and
   CLI. On Windows they are in `%APPDATA%\Wrongta` (the roaming profile). If
   `APPDATA` is not set, a relative `wrongta` folder in the current directory
   is used. On other systems they are in `$XDG_CONFIG_HOME/wrongta` or
   `~/.config/wrongta`. Files:
   * `RongtaUSB_PORT_<token>.ini` for tokens of up to 96 uppercase letters,
     digits, hyphens or periods, otherwise `<readable name>~<16 hex digits>.ini`
   * `default.ini`, the default profile
   * profile files named by v0.2.0 and earlier (see
     [How a profile is loaded](#how-a-profile-is-loaded))
2. **Windows queue settings** come from the generated GPD. Each Windows
   job starts with the queue's mode settings, which replace temporary
   settings sent directly to the printer. The INI files omit queue settings.

When Wrongta runs as administrator and other programs of the same user
do not, it uses the user's ordinary rights to create `%APPDATA%\Wrongta`
and to write directly to settings files there. Otherwise, any program
running as that user could redirect the folder and use Wrongta's
elevated rights to overwrite a file only administrators may change. If
Wrongta cannot prepare or use ordinary rights, it reports an error and
writes no settings file.
With these rights, Wrongta refuses settings files that are links and
saves only to a local disk because a share on the same PC would restore
administrator rights for the write. Wrongta reports an error for every
network folder, including user profiles stored on a company server, so
start Wrongta normally to save settings there.

Wrongta reads settings with its own rights. With UAC off or without
elevation, Wrongta writes settings with its own rights. Regardless of
elevation, Wrongta uses its own rights to write reports, machine-wide
settings and exports to paths you enter.

Use **Settings > Windows queue settings** or `wrongta-tool queue-settings
<queue>` to inspect a queue. "Save for me" changes your preferences.
"Save for every user (administrator)" changes the defaults for everyone.
Cash drawer and panel button settings apply to every user. The CLI requires
elevation and `--all-users` to change them.

The optional Rongta property page in Windows saves changes to your profile
and omits queue settings and actions. When the profile is editable, the
page directs you to the **Windows queue settings** tab in the Wrongta
Printer Tool.

"Save for every user (administrator)" starts `wrongta-tool.exe` with
elevated privileges. The property page's "Open full tool" button starts
`wrongta-gui.exe`. Both launch only the installed copy in
`%ProgramFiles%\Wrongta` after checking the ownership and write permissions
of the folder and executable. For the administrator prompt, Wrongta passes
Windows the machine-wide start command for programs, because each user can
change their own. A GUI that already runs as administrator starts the
checked file directly.

Versions up to v0.3.0 kept machine-wide settings under the old port
monitor's registry key, which the installer leaves in place (see
[Uninstalling](#uninstalling)). Versions before v0.3.0 could store a Wi-Fi
key there in plain text, which any user of the PC can read. Both installers
delete that value before they install the driver. After driver installation, both installers remove
`HKLM\SOFTWARE\wrongta\Ports`, which only development builds used. If
removal fails, installation continues with a warning. The parent key and its
USB ID list remain.

### How a profile is loaded

When a printer is selected (GUI or CLI), its settings are built like this:

1. the port's own profile file, else a file name an earlier version used for
   it, else `default.ini`, else the built-in defaults. A port without a
   profile of its own therefore starts from `default.ini`;
2. nothing else is laid on top. The legacy per-port registry store is not
   read, and `.lastsync` files of earlier versions are ignored.

Profiles written by earlier versions are loaded value by value; values that
no longer validate are skipped with a warning. Queue settings and the retired
`feed_lines` and `line_spacing` keys are skipped because the Windows queue
stores these settings. Imports reject any other line they cannot use and
report each setting they skip for this reason.

### Settings commands

* `settings list` prints every setting with a display form that may include
  units (`11 mm`, `80 mm (576 dots)`). The Wi-Fi key is shown as `********`.
* `settings set <id> <value>`: `<id>` is the name `settings list` shows.
  Values are a bare integer for numbers (for example, `12`), on/off,
  true/false, yes/no or 1/0 for toggles, and an option label
  (case-insensitive, as shown by `list`) or its number for choices. Out of
  range values are refused with an error; the GUI shows each setting's range
  and help.
* `settings save/set/import/reset` write the INI profile only. `settings
  import` saves at once. To change a Windows queue setting, use
  `queue-settings` with the exact queue name from `queues`.
* `settings apply` and the GUI's "Send now (lasts until the next job)"
  send only the profile's mode settings, currently just paper width.
  They omit queue settings and skip `ESC @` because initializing the
  printer would reset modes controlled by the queue. Neither operation
  feeds paper, cuts it, sounds the buzzer or opens the cash drawer.
* For a queue mode, `settings set <id> <value> --apply` sends the profile's
  mode settings followed by that one queue setting without saving any changes.
* Before saving or sending anything, `settings set --apply` rejects
  unsupported settings, stored-only settings, physical actions and any
  value it cannot send. It also rejects individual configuration group
  settings so you can see the exact bytes and a warning in the GUI
  before it sends anything. Check all values in the group first, then
  use its **Apply** button in the GUI.
* `settings load` shows which profile file is used and the loaded values.
  "none saved for <port> (using ...default.ini)" is printed even when
  `default.ini` does not exist either (the built-in defaults are then used).
* `settings export --file` writes the profile **including the Wi-Fi key in
  plain text**.
* With no printer connected, `list/save/set/import/reset/export` use
  `default.ini`. The commands `apply`, `load` and `set --apply` require a
  printer. If USB enumeration fails without an explicit selector, the CLI
  warns and uses the same fallback.

### Settings that are stored but never sent

Windows jobs use the queue's Paper Cut, Feed after print, Buzzer and Cash
drawer settings. The profile's auto cut setting has no effect on those jobs.

The GUI labels serial settings (baud, bits, parity, stop bits and handshake)
and auto reprint "stored only, not sent". The "Print stored logo" button
uses the selected logo slot.

### Rongta configuration groups (RP332)

Rongta publishes no command bytes for the RP332's device settings. wrongta
uses the frames Rongta's own PrinterTool V2.63.0 sends, read by static
disassembly (`crates/rongta-escpos/src/rp332.rs`). Each group requires
its own Apply button and confirmation. Paper save and print width mode are
confirmed on the RP332. Black mark, Ethernet address, Ethernet MAC address and
alarm settings remain unverified on it. For no group has a test shown whether
the values survive switching the printer off.

* Black mark: length, width, print start and cut position after the mark,
  and black mark on or off. Rongta says to power the printer off and on
  after enabling it.
* Paper save: delete blank space at the top and below, and the cut rates
  of line interval, line feed and barcode height.
* Print width mode: Rongta's "80 print mode" (80 mm or 58 mm).
* Ethernet address: DHCP, or a static IP, mask and gateway (a static
  address turns DHCP off first), and the duplex mode.
* Ethernet MAC address, on its own.
* Sound and light alarm (beep, light), and a cutter count query that logs
  the raw answer.

The printer cannot report any of these values back. The app keeps the
values in the editor until you change or reload them. Save the profile to
keep them and note the old values from the self-test page before applying
a group. The `1F 77` command is never sent: Rongta uses it for
Wi-Fi and for the "76 mm paper mode" of other models.

### Stored logos

In Settings, open "Logo / firmware" and find "Stored logos". Add images in
slot order, starting with slot 1. Choose "Upload to printer" to send the
list or "Clear all logos" to write one blank image measuring 8 by 8 dots.

Uploading or clearing replaces every stored logo, including logos saved by
other programs. Wrongta cannot read them back to save a copy first. Rongta
recommends at most 10 writes per day, counting both uploads and clears.

Check the list before you confirm, and keep the printer on until the
operation finishes.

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

To check the result, select a slot and click "Print stored logo"
(`FS p n 0`). Selecting 0 disables the button.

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

Uploading and clearing are off while Wrongta runs as administrator and
other programs of the same user do not, because those programs could
redirect the folder that holds the saved copies. Start Wrongta normally to
manage stored logos. "Print stored logo" still works.

### Not supported on the RP332

No working command is known for these settings, so they are stored in
profiles only and never sent: print density, print speed, heat time and
interval, print mode (page mode), the TCP port and Wi-Fi. Rongta sets
density only as Light or Dark inside one base write that also resends
baud, parity, code page and six other fields. wrongta no longer sends the
Epson density and speed command (GS ( K). The old percentage `paper_save`
setting is replaced by the five paper save settings above.

Changing heat time and print speed in Rongta's tools had no effect on
the RP332. In a printer test, the RP332 ignored the page mode command
(`ESC L`).

`paper_width` is sent as the 203 dpi dot count (384, 512 or 576 dots) on
every printer, including the 180 dpi 80 mm model, whose head is 512 dots
wide.

### The Wi-Fi key

The Wi-Fi key is never written to the registry. It is, however, stored in
plain text in your INI profiles under `%APPDATA%\Wrongta` (which roams with
your profile), and `wrongta-tool settings export` always includes it. The GUI
exports without it unless "Export secrets" is ticked. Treat profiles and CLI
exports as secrets, or clear the key before sharing them.

### GUI and CLI differences

| | GUI | CLI |
|---|---|---|
| Import | loads the file into the editor, and Save keeps the changes. The Activity log lists skipped queue settings | saves the profile immediately and prints a warning for each skipped queue setting |
| Defaults / reset | resets the editor only; Save to keep | `settings reset` saves |
| Send settings | "Send now (lasts until the next job)" sends settings without saving | `settings apply` sends settings without saving |
| `default.ini` | cannot be edited (Save and Load need a selected printer) | used whenever no printer is selected |
| Export/import path | The default path is `rongta-settings.ini` in the GUI's working directory. The property page starts the GUI in `%ProgramFiles%\Wrongta`, so use an absolute path to select another folder. | The CLI uses the `--file` path. |
| Stored logos | Open "Logo / firmware" in Settings to upload, clear or print stored logos. | The CLI has no dedicated command for stored logos. |
| Barcode, QR, direct image printing, formatted text, editable test page, built-in self test | Tools page and the "Self test" button on the Dashboard | not available (use `send`) |

## Installing the printers in Windows

### Before you start

* **Check for an earlier installation.** `wrongta-tool monitor status`
  checks "RongtaUSB Printer Monitor", a name shared by earlier Wrongta
  versions and the vendor's driver. If another DLL is registered under
  that name, the command identifies the DLL. An existing monitor can stay
  registered during installation. The vendor's uninstaller remains
  untested with this project.
* **Verify and unblock the download.** Check the zip against the release's
  `SHA256SUMS.txt` (`Get-FileHash .\rongta-<ver>-x64.zip`) or with `gh
  attestation verify <zip> -R OWNER/REPO` when an attestation exists. Then
  run `Unblock-File .\rongta-<ver>-x64.zip` before extracting, so the
  extracted programs do not carry the Mark-of-the-Web (see
  [Code signing](#code-signing)).
* **Extract into a folder only administrators can modify**, for example a
  new folder under `%ProgramFiles%`. The elevated installer copies its files
  from the folder containing the running executable. It refuses to
  install from a folder or file that is a link, or that an account other
  than SYSTEM, Administrators or TrustedInstaller owns or can write, and it
  reads each file through one handle that keeps it from being changed until
  the copy is done. If the installer reports that your account owns the
  folder, give it to the Administrators group from an elevated prompt with
  `icacls "<folder>" /setowner *S-1-5-32-544 /T /C` (UNVERIFIED which owner
  Explorer or `Expand-Archive` gives files extracted elevated).
* **Run elevated.** Neither program has a manifest, so Windows never asks
  for elevation by itself: open an administrator command prompt, or
  right-click `wrongta-gui.exe` > Run as administrator. Use an elevated prompt
  for `install`, `uninstall` and `monitor uninstall`. The commands `queues`,
  `ports` and `monitor status` need no elevation.
* Connect every printer you want a queue for.

### Install

Run `wrongta-tool install` from an administrator command prompt. The CLI
handles the RP332 (`0FE6:811E`) and any additional USB IDs an administrator
has allowed. It skips printers whose `--port` names differ only in letter
case and reports an error. For printers with missing or shared serial
numbers, see [Queues, ports and serial numbers](#queues-ports-and-serial-numbers).

When standard input and output are both terminals, `install` checks for
possible queue moves before installing drivers. For each eligible connected
printer whose Windows USB port has no queue, it asks whether to move an
existing Rongta queue to that port. It offers only queues that use the
printer's driver variant and print to a single USB port that matches no
connected printer.

The default answer is **no**. Keep that answer if the queue's own printer
is only switched off or unplugged. After the move, jobs waiting in the
queue will print on the new printer. Enter `y` or `yes` to approve a move.
Without a terminal, `install` moves no queues. In either case, the installer
prints a warning for each Rongta queue that remains unmatched on a single USB port.

1. The installer checks that the package matches the Windows architecture
   and copies `wrongta-gui.exe`, `wrongta-tool.exe` and `wrongta_ui.dll`
   to `%ProgramFiles%\Wrongta`.
2. It installs the UniDrv variants needed by the connected printers it
   handles. If there are none, it installs all four variants and creates
   no queues. A required driver that is already installed is kept when its
   registration and files match the ones this version would install.
   Otherwise the installer names the differences and stops before queue
   creation. Remove that driver in Print Management or with
   `printui /s /t2` before retrying.
3. After installing the drivers, it removes the
   `HKLM\SOFTWARE\wrongta\Ports` key of development builds and sets up
   one queue per eligible printer on its Windows USB port. The default
   driver uses the standard UniDrv property pages.

If the installer stops the Print Spooler to restore driver files in use,
it always tries to restart the service, even if the stop times out or
the restore fails.

If a program file is in use during replacement, the installer renames the
old copy to `<name>.<pid>-<ns>.old` and tries to schedule its deletion at
the next reboot. Restart any running copies to use the new version.

In the elevated GUI, press "Refresh", then choose **Windows printers >
Install driver + create queues**. The GUI uses the last refreshed printer
list and the same installer. It reports serial number problems and leaves
the Windows serial flag unchanged. "Check" looks for an old Wrongta monitor.
"List queues" lists the Rongta queues, and "Remove all Rongta queues" asks
for confirmation before deleting them.

See [`docs/windows-integration.md`](docs/windows-integration.md) for details
on installation locations, the property page and ports.

### Ports

`wrongta-tool ports` lists each printer's `RongtaUSB PORT:<token>` selector,
its Windows USB port and the Rongta queues on that port. Windows assigns
the USB port. If a printer has no valid USB port, the installer cannot
create its queue. Check in Device Manager that the printer uses "USB
Printing Support" before retrying.

## Upgrading from v0.3.0 and earlier

1. Close `wrongta-gui` and connect the printers to their original USB
   sockets. In v0.2.0 and earlier, port names came from the USB instance,
   which can depend on the socket.
2. Follow [Install](#install). The driver of an earlier version differs from
   the current one, so the installer stops and names it. Remove that driver
   before retrying. Windows may require you to remove the queues that use it
   first.
3. Check the result with `wrongta-tool ports`. Once no queue uses the old
   monitor, follow the [monitor removal instructions](#uninstalling).

The installer leaves queues on old `RongtaUSB PORT:` ports in place.
If Windows assigned a printer a different USB port, `install` may
[offer to move its queue](#install). After any confirmed moves, the
installer keeps an existing Rongta queue on each eligible printer's
Windows USB port or creates one if none exists.

Manual cleanup after upgrading:

* **Renamed programs and folders.** In v0.3.0 and earlier the programs were `rongta-gui.exe`,
  `rongta-tool.exe` and `rongta_ui.dll` in `%ProgramFiles%\Rongta`, with the
  profiles in `%APPDATA%\Rongta`. This version reads only
  `%ProgramFiles%\Wrongta` and `%APPDATA%\Wrongta`. Move the profiles to the
  new folder (file names stay the same) and delete the old program folder.

* **`%ProgramData%\Rongta`.** v0.2.0 staged GPDs and UniDrv copies in
  `%ProgramData%\Rongta\driver` and copied `rongta-gui.exe` to
  `%ProgramData%\Rongta`. Nothing in this version uses that folder. It is
  user-writable, so the installer does not delete it (an elevated recursive
  delete there could be redirected): delete it by hand
  (`rmdir /s /q "%ProgramData%\Rongta"`).

### Queues, ports and serial numbers

When Windows cannot distinguish RP332 printers by serial number, queues
follow USB sockets. If the printers share a known USB revision, the CLI
asks before setting `IgnoreHWSerNum` for that model and revision. If you
agree, installation stops there. Unplug and reconnect the printers, then
run `wrongta-tool install` again.

When the serial check finds a problem, the CLI offers to print an
identification receipt through each matching local queue after queue
setup. Each print requires confirmation. To repeat the check later, run
`wrongta-tool identify <queue>` with the printer connected.

`wrongta-tool serial-flag status` and `wrongta-tool serial-flag remove` find
the flag in the registry even with no printer connected. Removal requires
elevation. After removal, unplug and reconnect the printers. `uninstall`
reports any remaining flag and leaves it in place.

## Uninstalling

```text
wrongta-tool uninstall            # remove the Rongta queues
wrongta-tool uninstall --monitor  # also remove the old Wrongta monitor
wrongta-tool monitor status       # check the shared monitor name
wrongta-tool monitor uninstall    # remove the old Wrongta monitor only
```

* `uninstall` removes all local queues using one of the four "Rongta
  Receipt ..." drivers without confirmation. If any removal fails, the
  command exits before the optional `--monitor` step.
* `monitor uninstall` and the `--monitor` step unregister "RongtaUSB Printer
  Monitor" only if its DLL is `rongta_mon.dll`. If Windows reports that
  queues still use the monitor, move or remove those queues and retry
  `wrongta-tool monitor uninstall`.
* Both commands delete `System32\rongta_mon.dll` if present or schedule
  deletion at reboot if the file is in use. A missing registration is
  harmless. If the name points to another DLL, both commands still try
  to delete the old Wrongta DLL, leave the other registration and DLL
  intact, and return an error. Use the vendor's uninstaller for its monitor.

What stays behind, and how to remove it by hand:

| Leftover | Remove with |
|---|---|
| Installed "Rongta Receipt" driver variants (58mm, 76mm, 80mm or 80mm 180dpi) | Print Management or `printui /s /t2` (Drivers tab), or PowerShell `Get-PrinterDriver \| Where-Object Name -like "Rongta Receipt*" \| Remove-PrinterDriver` |
| `%ProgramFiles%\Wrongta` (program files, possible `*.old` files) | delete the folder (elevated) |
| `HKLM\SOFTWARE\wrongta` (allowed USB IDs) | Remove extra IDs with `wrongta-tool usb-ids remove VID:PID` from an elevated prompt. |
| Legacy `HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor` | It is unverified whether Windows deletes this key on removal. Check `monitor status` before deleting any leftover key. |
| `System32\rongta_mon.dll.*.old` | delete after a reboot, if a scheduled deletion failed |
| Per-user `%APPDATA%\Wrongta` (profiles, Wi-Fi key and any legacy `.lastsync` files) | delete the folder for each user |
| `%ProgramData%\Rongta` from v0.2.0 | delete the folder |

## Security model and residual risks

The full threat model is in [`docs/design.md`](docs/design.md#threat-model).
In short:

* **Optional UI plug-in.** `wrongta_ui.dll` catches ordinary panics at its
  entry points. Running out of memory, a stack overflow or a panic during
  unwinding can still terminate the host process.
* **The spooler can be bypassed.** The inbox `usbprint` device interface is
  normally openable read/write by any local user (Windows' default, not set
  by this project). Any local user can print directly to a printer, or read
  its status, without the queue's ACLs, pausing or auditing. `wrongta-tool`
  and `wrongta-gui` add no capability an unprivileged user lacks.
* **The device lock is advisory.** A local user can block direct access
  by holding the lock or creating an object with its name. Windows print
  jobs do not take this lock. The GUI and CLI check for queued jobs before
  opening a device, so a job that starts or resumes after the check can overlap
  direct USB traffic.
* **USB enumeration is slow for silent devices.** The GUI and CLI can
  spend about 3 s querying the IEEE-1284 ID of an unresponsive printer.
* **A USB serial number is not authentication.** A device can report
  another printer's identifiers. With socket-bound queues, moving printers
  between sockets changes which printer receives each queue's jobs.
* **Other vendors' devices.** The VID/PID list, inherited from the original
  driver, includes some IDs of other brands (for example `04B8:0202`,
  `0A5F:00DC`). Only `0FE6:811E`, the ID the RP332 reports, is handled
  without asking. Another ID from the list is handled only after an
  administrator allows it (`install --include-id VID:PID` or `usb-ids add`).
  The allowed IDs are stored in `HKLM\SOFTWARE\wrongta` (`IncludeUsbIds`),
  whose trusted owners and writers are SYSTEM, Administrators and
  TrustedInstaller. If another account owns the key or has write access,
  the programs ignore the list and refuse updates.
* **Secrets.** The Wi-Fi key is stored in plain text in per-user INI
  profiles and CLI exports. GUI exports include it when "Export secrets"
  is selected.
* **Installer trust.** The elevated installer checks the source folder
  and each program file for trusted ownership and write permissions.
  It copies each file through the handle it checked. The installer relies
  on those permissions and the user's verification of the release for
  the authenticity of the Wrongta binaries. See [Code signing](#code-signing).
* **Binary hardening.** Release builds link the CRT statically, carry CFG
  (partial: the precompiled standard library is not instrumented) and load
  static imports from System32 only (Windows 10 1607+). Both programs also
  restrict run-time DLL loading to System32 at start-up; if that call fails
  the default search order is kept without a message. GNU builds have none of
  the load-time protection.
* **Release integrity.** Releases are unsigned by default; verify
  `SHA256SUMS.txt` or the attestation (when present). See
  [Code signing](#code-signing) for the signing job's own limits.

## Hardware test status

### Tested successfully

Version 0.4.0 passed these tests on Windows 11 26H2 (x64) with Rongta RP332
printers connected by USB.

| Area | Result |
|---|---|
| Two identical printers at once | One queue per printer on its own Windows USB port. Both queues print. |
| Installation | The driver and the queues install. Running `install` again keeps the driver and the queues. |
| Windows queue settings | Saved for the current user and for every user, and read back. |
| Printer properties | The cash drawer and panel button settings save. |
| Configuration groups | Paper save removes blank lines and shortens barcodes, and print width mode narrows and restores the print area. Setting them back restores the earlier output. |
| Status query | With the queue empty: "online" with paper loaded, "offline, paper out" after the roll was removed. With the cover open, `DLE EOT 1` reports "offline". |
| Paper runs out during a job | All waiting slips printed intact after the paper was replaced. Wrongta refused direct access meanwhile, as designed. |
| Stored logos | Upload, reload after a restart, print from slots 1 and 2, clear, and refusal while the cover is open. See [Stored logos](#stored-logos). |

Status queries, configuration groups and logo uploads use direct USB access,
so they exercised Wrongta's own overlapped reads and writes as well.

### Not tested yet

* The x86 and ARM64 packages, and driver variants other than 80 mm at 203 dpi
* Printers other than the RP332
* Moving a queue to another Windows USB port during installation, and how
  Windows assigns USB ports after printers are unplugged, swapped between
  sockets or restarted, including the effect of `IgnoreHWSerNum`
* The black mark, Ethernet address, Ethernet MAC address and alarm groups, and
  whether any configuration group survives switching the printer off
* Interrupted logo uploads, logos larger than 200 x 128 dots and the capacity
  of the RP332's logo memory
* Printing barcodes, QR codes, images and formatted text from the Tools page,
  and the queue's buzzer setting. No test of them is recorded.
* IEEE-1284 ID queries (`IOCTL_USBPRINT_GET_1284_ID` = `0x220034`), their
  response formats and the handling of the length prefix. Printing works
  without a valid answer, so the tests above do not show whether they succeed.
* Partial writes, cancelling a write that is blocked and unplugging a printer
  during a transfer
* The cross-process device lock, including use across sessions and its DACL
* The optional Rongta property page, including "Open full tool", saving
  from an unelevated property sheet and whether Windows loads
  `wrongta_ui.dll` inside `spoolsv.exe`
* Replies to `DLE EOT` 2 through 4 with the cover open, and replies for other
  printer states such as an error
* Exact raster band spacing, the feed and cut order of jobs with several
  pages, and the 58 mm and 76 mm paper sizes of the generated GPD
* Whether `wrongta-gui` starts in VMs, Remote Desktop sessions and on ARM64
  devices (it needs an OpenGL 2.0+ driver)

## Known limitations

* Wrongta does not query the printer while a job has the printing flag
  set. Windows may have sent only part of the job, so a query could
  corrupt it. Without a query, Wrongta cannot read the paper status from
  the printer and can identify an out-of-paper condition only if Windows
  reports it for the job. In an RP332 test with the paper out and more
  jobs waiting, Windows kept the printing flag set on the first job for
  the full 150 seconds of observation and reported no fault for the job
  or printer. Wrongta refused the status query, and the slips printed
  intact after the paper was replaced.
* USB only. COM, LPT and network printers, UDP printer search, firmware
  download, PDF417 and page mode from the original `PrinterTool` were not
  carried over. Barcode, QR, logo and formatted-text printing are in the GUI
  only.
* Serial settings and auto reprint are stored but not sent.
  Density, speed, heat, page mode, the TCP port and Wi-Fi are not supported
  on the RP332. Black mark, paper save, print width mode, Ethernet and the
  alarm are sent only by their own Apply buttons (see "Rongta configuration
  groups").
* "Send now (lasts until the next job)" uses 203 dpi dot counts for paper
  width on every model. Every queue offers all three paper sizes
  (58/76/80 mm), even on a 58 mm printer.
* The optional Rongta page edits your profile. Windows jobs use the queue's
  settings (see [Where settings are stored](#where-settings-are-stored)).
* The only end-of-document cut is "Partial cut at end of document" (no
  full cut at the end), and the Feed after print feed runs after every page, also
  with that option or "Do not cut".
* Queue creation requires a connected printer with a Windows USB port.

## What was reimplemented

| Original component                | Replacement                | Notes |
|-----------------------------------|----------------------------|-------|
| `ToolUseDll.dll` device layer     | `rongta-usb`               | USB transport, enumeration, identity. COM/LPT/network transports, UDP search and firmware download were dropped |
| `PrinterTool.exe` ESC/POS logic   | `rongta-escpos` + `wrongta-tool` | Commands, status, test pages. No PDF417 or page mode |
| OEM UI DLL (`*UI*.DLL`)           | `rongta-ui`                | Optional Rongta page in Windows printer properties |
| `DriverInstall.exe` / `RongTaDriverInstall.exe` | `rongta-driver` + `wrongta-tool install` | UniDrv driver and one queue per printer on its Windows USB port |
| `PrinterTool.exe` GUI             | `wrongta-gui` + `wrongta-tool` | Native GUI and a scriptable CLI. USB printers only |

The driver uses Microsoft's `UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL` and
`STDNAMES.GPD` unchanged. Wrongta generates the printer GPD files. See
[docs/design.md](docs/design.md#microsoft-components) for the reasoning.

## Documentation

These files are in the repository (not in the release zip):

* [`docs/windows-integration.md`](docs/windows-integration.md) - what is
  installed where, the property page, ports, upgrade and uninstall details
* [`docs/design.md`](docs/design.md) - Rust architecture, how the
  multi-printer defect was fixed, threat model
* [`docs/reverse-engineering.md`](docs/reverse-engineering.md) - per-binary
  findings from the decompilation
* [`docs/ui-readability.md`](docs/ui-readability.md) - type sizes, colours
  and text scaling of the GUI
