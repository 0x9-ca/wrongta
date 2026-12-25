# Development

Building, testing, releasing and signing Wrongta. [design.md](design.md)
explains how the programs work and why, [windows-integration.md](windows-integration.md)
what is installed on a PC, and the [README](../README.md) how to use them.

## Layout

```
crates/
  rongta-usb/       USB printer discovery and I/O with a stable identity per device
  rongta-escpos/    ESC/POS commands: builder, status parser, decoder, preview, templates, test sheets
  rongta-settings/  Settings model shared by the window, the command line and the driver
  rongta-image/     Reads PNG, JPEG and BMP and turns them into printer dots
  rongta-app/       Everything the window and the command line share
  rongta-monreg/    Validators for port names and settings, the store of allowed USB IDs
  rongta-driver/    Generated UniDrv GPDs, installation of drivers and queues
  rongta-ui/        wrongta_ui.dll, the optional Rongta page in Windows' printer properties
  rongta-tool/      wrongta-tool.exe, the command-line program
  rongta-gui/       wrongta-gui.exe, the window
docs/               This documentation. docs/examples is compiled into wrongta-tool
tools/              Scripts for CI and one for the reverse-engineering work (see below)
```

`vendor/` (the original package) and `work/` (the output of the
reverse-engineering work) are proprietary and exist only in the maintainers'
local checkouts. Both are in `.gitignore`, and nothing in the build needs them.

| File in `tools/` | Purpose |
|---|---|
| `cargo_version.sh` | Prints the version from `Cargo.toml` |
| `check_pe.py` | Checks the Windows binaries of a release. Its head lists the checks |
| `expect_tests.sh` | Fails when a test that needs a special machine did nothing |
| `smoke_test.sh` | Starts the programs of an unpacked package on Windows |
| `windows_resources.rs` | Version information and manifest of both programs, used by their build scripts |
| `inno_extract.py` | Unpacks the vendor's Inno Setup installers |
| `test_*.py` | Tests of the Python scripts: `python3 -m unittest discover -s tools` |

## What was reimplemented

| Original component | Replacement | Notes |
|---|---|---|
| `ToolUseDll.dll`, device layer | `rongta-usb`, `rongta-app` | USB, and raw TCP on port 9100. COM and LPT ports, the UDP printer search and firmware download were dropped |
| `PrinterTool.exe` | `wrongta-gui`, `wrongta-tool`, `rongta-escpos` | Page mode was dropped |
| OEM UI DLL (`*UI*.DLL`) | `rongta-ui` | Optional Rongta page in Windows' printer properties |
| `RongtaUSBMon.dll` | none | Queues print to the USB ports of Windows |
| `DriverInstall.exe`, `RongTaDriverInstall.exe` | `rongta-driver`, `wrongta-tool install` | UniDrv driver and one queue per printer |

The driver uses Microsoft's `UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL` and
`STDNAMES.GPD` unchanged ([reasons](design.md#microsoft-components)).

## Building

| Platform | Rust target |
|---|---|
| Windows x86 | `i686-pc-windows-msvc` |
| Windows x64 | `x86_64-pc-windows-msvc` |
| Windows ARM64 | `aarch64-pc-windows-msvc` |

The programs need Windows 10 version 1607 or later. The minimum supported Rust
version is 1.95 because of eframe and egui 0.38. CI uses Rust 1.100.1.

One-time setup:

```sh
rustup target add i686-pc-windows-msvc x86_64-pc-windows-msvc aarch64-pc-windows-msvc
cargo install cargo-xwin --locked     # CI pins cargo-xwin 0.25.0
```

`cargo xwin` downloads the MSVC runtime library and the Windows SDK from
Microsoft on first use. These files are under Microsoft's license terms, which
you accept by using it. CI sets `XWIN_VERSION=17` for the Visual Studio 2022
manifest. The versions inside that manifest are not pinned and change when
Microsoft updates it, unless `XWIN_CRT_VERSION` and `XWIN_SDK_VERSION` are set.

By default cargo-xwin 0.25 downloads only the x86_64 and aarch64 libraries.
The 32-bit build needs `x86` in `XWIN_ARCH`, or it does not link.

```sh
export XWIN_ARCH=x86,x86_64,aarch64
cargo xwin build --workspace --release --locked --target i686-pc-windows-msvc
cargo xwin build --workspace --release --locked --target x86_64-pc-windows-msvc
cargo xwin build --workspace --release --locked --target aarch64-pc-windows-msvc
```

The results are `wrongta-tool.exe`, `wrongta-gui.exe` and `wrongta_ui.dll` in
`target/<target>/release/`. The DLL exports only `DllGetClassObject` and
`DllCanUnloadNow`.

Do not set `RUSTFLAGS` or `CARGO_ENCODED_RUSTFLAGS`. They replace the hardening
flags in `.cargo/config.toml`, which for the MSVC targets

* link the C runtime statically, so no Visual C++ Redistributable is needed;
* turn on Control Flow Guard for the code compiled here. The precompiled Rust
  standard library is not instrumented, so the coverage is partial;
* set `DependentLoadFlags`, so static imports are loaded from System32 only
  (from Windows 10 version 1607).

The release profile keeps `overflow-checks = true` and `panic = "unwind"`: an
integer overflow stops with an error instead of a wrong number, and the guards
at the DLL boundary work.

The `windows-gnu` targets (mingw-w64) build too and are handy for development.
GNU ld cannot write the flags for Control Flow Guard and System32-only
imports. Such a build loads some DLLs from its own folder before any code
runs, so never run it elevated from a folder that other users can write.

## Testing

```sh
cargo test --workspace --locked            # also runs on Linux and macOS
cargo lint                                 # compiler warnings and the Clippy lints that point at bugs are errors
python3 -m unittest discover -s tools
```

Most of both programs runs on Linux, with simulated printers:

```sh
cargo run -p rongta-gui -- --demo                   # the window with made-up printers
cargo run -p rongta-gui -- --demo --self-check      # draws every page once, without a window
cargo run -p rongta-tool -- --simulate paper-out status
cargo run -p rongta-tool -- emulate --render        # a network printer without paper
WRONGTA_SHOTS=/tmp/shots cargo test -p rongta-gui every_place_is_drawn   # pictures of every page
```

`--demo` and `--simulate` save real settings files. Set `XDG_CONFIG_HOME` (or
`APPDATA` on Windows) to a scratch folder to keep them apart. The pictures take
about five minutes in a debug build. [design.md](design.md#testing) lists what
the tests cover. `rustfmt` is not used on this code base, so please do not
reformat files.

## Continuous integration

`.github/workflows/build.yml` runs for pushes to `main`, pull requests, `v*`
tags and by hand.

| Job | What it does |
|---|---|
| test | Tests and `cargo lint` on Linux, the tests of the Python scripts, and for a tag that it is `v` plus the version in `Cargo.toml` |
| windows-test | Tests and `cargo lint` on Windows |
| registry-test | Elevated on Windows: removal of the old registry entries, settings files saved with the user's rights, file and lock code of the installer |
| build | The packages for x86, x64 and ARM64, checked with `check_pe.py` |
| smoke-test | Starts the packaged x64 and ARM64 programs, loads `wrongta_ui.dll` on x64, and checks that the x86 programs refuse to run on 64-bit Windows |
| sign, release | Only for a `v*` tag, after all other jobs |

All actions are pinned to a commit, Rust and cargo-xwin to a version. Tag
builds use no build cache. CI has no printer, so no job prints anything.
[design.md](design.md#continuous-integration) has the details.

`advisories.yml` runs `cargo audit` every week. GitHub switches scheduled
workflows of a public repository off after 60 days without activity. Turn the
workflow on again on the Actions page when that happens. Dependabot opens pull
requests for the crates and actions every month. A pull request does not run
the sign and release jobs, so try updates of their actions with a pre-release
tag.

## Releases

1. Set the version in `Cargo.toml` and commit it with the new `Cargo.lock`.
2. Push the tag `v<version>`, for example `v0.5.0`. CI stops when it differs
   from `Cargo.toml`. A version with a hyphen, such as `0.5.0-rc.1`, becomes a
   GitHub pre-release.
3. Approve the `release-signing` environment if it has required reviewers. This
   is also needed for an unsigned release.

A release has `rongta-<tag>-x86.zip`, `-x64.zip` and `-arm64.zip`, a
`SHA256SUMS.txt` for them and, when GitHub allows it, a build-provenance
attestation. The attestation step may fail, for example in private repositories
on some plans, so a release can lack it.

* Each zip has exactly five files: the three binaries, `README.md` and
  `SHA256SUMS.txt`. The sign job refuses anything else. `docs/` is not in the
  zip, so the README has to make sense without its links and pictures.
* Builds of `main`, of pull requests and manually started builds are workflow
  artifacts named `rongta-<arch>` with `rongta-<12 characters of the
  commit>-<arch>.zip` inside. For a pull request the commit is GitHub's merge
  commit. These builds are never signed.
* The debug symbols (PDB files) are the workflow artifact `symbols-<arch>`.
  Artifacts expire, so keep the symbols of a release if you want to read crash
  dumps later.
* The generated GPDs must stay the same as in the published versions, or every
  PC keeps its old driver. A test checks this.
  See [Changing a generated driver](design.md#changing-a-generated-driver).

## Signing releases

Signing is optional and off by default. The README says [what unsigned programs
mean for users](../README.md#code-signing). The installer never requires a
signature on Wrongta's own files.

The `sign` job signs the three binaries of a tagged release with `osslsigncode`
when a PKCS#12 (PFX) file is configured. The certificate you can get decides
how.

* **Publicly trusted certificate.** Since June 2023 the private key of such a
  certificate has to be generated and kept on certified hardware, so a public CA
  no longer hands out a PFX, and the job cannot use the certificate as it is.
  A cloud signer needs changes to the workflow:
  * **Azure Artifact Signing** (formerly Trusted Signing; check the current
    names and terms). The workflow logs in with OpenID Connect, so no secret is
    stored. The `sign` job then needs `permissions: id-token: write`, Azure a
    federated credential for `repo:OWNER/REPO:environment:release-signing` with
    the role for signing with the certificate profile, and the step a signer
    that knows the service: Microsoft's action on a Windows runner, or
    [jsign](https://ebourg.github.io/jsign/) on Linux.
  * **A certificate in the cloud HSM of a CA or in Azure Key Vault Premium.**
    Replace the `sign` step with the tool of that service.
* **Self-signed certificate or one of your own CA.** This works with the job as
  it is, and helps only on PCs that trust the certificate, for example for an
  App Control publisher rule. SmartScreen does not care about it.

Make a self-signed certificate outside of the checkout and delete the file
afterwards. Keep one backup offline.

```powershell
$cert = New-SelfSignedCertificate -Type CodeSigningCert `
    -Subject "CN=Example Org receipt-printer build" `
    -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddYears(3)
$pfx = Join-Path $env:TEMP signing.pfx
$pw = Read-Host -AsSecureString "PFX password"
Export-PfxCertificate -Cert $cert -FilePath $pfx -Password $pw
[Convert]::ToBase64String([IO.File]::ReadAllBytes($pfx)) | Set-Clipboard
Remove-Item $pfx
```

Set up GitHub:

1. Create the environment **Settings > Environments > `release-signing`**
   before the first tag. Otherwise GitHub creates it without protection when
   the first tag refers to it.
2. Allow only tags matching `v*` under **Deployment branches and tags** and add
   **required reviewers**. Add a tag ruleset (**Settings > Rules > Rulesets**)
   that limits who may create, update and delete `v*` tags. Without these, any
   person with write access can run code next to the key.
3. Add the secrets below to the environment, not to the repository.

| Name | Kind | Meaning |
|---|---|---|
| `WINDOWS_SIGNING_PFX_BASE64` | secret | The PFX file in base64 (`base64 -w0 signing.pfx`). Without it the release is unsigned |
| `WINDOWS_SIGNING_PFX_PASSWORD` | secret | Its password, if it has one |
| `SIGNING_REQUIRED` | variable | Set it to `true` once signing works. A release then stops when the certificate is missing. Every value except empty or `false` counts as required |
| `SIGNING_TIMESTAMP_URL` | variable | An RFC 3161 time-stamping service. Default `http://timestamp.digicert.com` |

Things to know:

* The `sign` job does not check out or build code. It treats the packages as
  untrusted input, takes only the five expected files with matching checksums,
  and writes the zips anew from a fixed list. The key file stays on the runner's
  disk until the cleanup step. In between the job installs and runs
  `osslsigncode` from Ubuntu, which is not pinned.
* Secrets do not reach pull requests. The job only runs for tags.
* Every signature has the description "Rongta receipt printer driver". The
  certificate names the owner of the key, not Rongta.
* CI does not check the signatures it makes. Use
  `Get-AuthenticodeSignature .\wrongta-tool.exe` on Windows or `osslsigncode
  verify -in wrongta-tool.exe` on Linux.
