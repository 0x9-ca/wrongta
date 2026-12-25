# Audit findings

A team of AI agents (Claude) examined version 0.4.0 of Wrongta (commit
[`faa7e66`](https://github.com/0x9-ca/wrongta/tree/faa7e66)) on 25 December 2026. This is the full list
of what they reported, with the state in
[pull request 3](https://github.com/0x9-ca/wrongta/pull/3).

**407 findings were reported. 381 are fixed, 6 are partly fixed, 16 are open, and 4 were
rejected** because a second look showed no defect.

| Severity | Fixed | Partly fixed | Open | Total |
|---|---|---|---|---|
| Medium | 51 | 0 | 3 | 54 |
| Low | 225 | 5 | 9 | 239 |
| Nit | 105 | 1 | 4 | 110 |
| All | 381 | 6 | 16 | 403 |

Nothing was rated high or critical. How to read the list:

* **Several findings can have the same cause**, because the agents worked separately. The
  number of different defects is smaller than the number of findings.
* **Fixed does not mean tested on a printer.** The fixes passed automatic tests and trials
  with simulated printers. See [Not tested yet](../README.md#not-tested-yet).
* A second agent checked the findings and set the severity. It added 26 findings of its own,
  which nobody checked a second time before the repair. 19 are marked "likely but not proven".
* The state comes from the reports of the agents that made the repairs. Where these reports
  were incomplete or did not agree, the code was checked again.
* The descriptions are the agents' own words about 0.4.0. Names of pages and buttons can be
  different now. File links lead to 0.4.0.

**Contents:** [Open](#open) | [Partly fixed](#partly-fixed) | [All findings](#all-findings) |
[Rejected](#rejected) | [Second review](#second-review)

## Open

| Finding | Severity | Problem | Why it is open |
|---|---|---|---|
| `escpos-0` | Medium | Both buzzer options send an ESC B duration (50 and 120) far outside the documented range 1..=9, so "Short beep" and "Long beep" are ignored or beep for seconds after every job | The driver file sets these times, and any change to it means that installed drivers and queues have to be removed first. The `beep` command and the window send only documented values |
| `virtual-printer-jobs-1` | Medium | Any nonzero queue "Left margin" cuts off the right edge of every full-width Windows page | Needs a change of the driver file. The README names it as a limit and says to choose a narrower paper size |
| `virtual-printer-jobs-5` | Medium | By default every Windows job leaves the printer in Chinese character mode, which garbles accented text in later raw jobs | The default is in the driver file. The help text explains the effect. The `text` command and the window switch the mode off for their own text |
| `driver-gpd-9` | Low | The Buzzer options send durations of 50 and 120 in ESC B, while the vendor driver sends 1, so "Short beep" may be long or be ignored | Same cause as `escpos-0` |
| `virtual-printer-jobs-2` | Low | The Buzzer option sends beep times of 50 and 120, but Rongta documents only 1 to 9 | Same cause as `escpos-0` |
| `virtual-printer-jobs-0` | Low | Code page 17 is labelled "PC866 (Cyrillic \#2)" but Rongta's table maps it to WPC1253 (Greek); PC866 is page 7, which is not offered | The label is in the driver file, which this version keeps unchanged. The help text says what the page is according to Rongta |
| `escpos-x0` | Low | Code page option 17 is labelled "PC866 (Cyrillic \#2)", but Rongta's table assigns 17 to Windows-1253 (Greek); PC866 is 7 and is not offered | Same cause as `virtual-printer-jobs-0` |
| `driver-gpd-3` | Low | The 180 dpi variant's page is 3694.6 mm long, more than the 16-bit dmPaperLength field in DEVMODE can hold, because the 203 dpi page height is reused unscaled | Needs a change of the driver file |
| `virtual-printer-jobs-14` | Low | The test pages cut 60 dots after the last line, less than the app's own 88-dot feed default, so the cut may go through the text | Only a printed page can show whether the cut goes through the text. The short test page still sends the bytes of 0.4.0 |
| `escpos-10` | Low | Raster and QR data can contain DLE DC4 / DLE EOT sequences, which Rongta documents as executed wherever they occur, so an image can open the cash drawer | Needs a test on a printer. Changing picture data without proof would damage pictures |
| `virtual-printer-jobs-4` | Low | Five queue options (Code page, Font, Chinese mode, Alignment, White on black) never change a printed Windows page | Not explained to the user yet. A line in the window, the README and the help is missing |
| `driver-gpd-6` | Low | Code page, Font, Chinese mode and White on black are offered as Windows print settings but cannot change a normal Windows job, because the GPD prints everything as raster | Same cause as `virtual-printer-jobs-4` |
| `virtual-printer-jobs-15` | Nit | "Full cut after each page" may only give a partial cut | Needs a full cut on a real printer, and the label is in the driver file |
| `usb-18` | Nit | Paper status is reported as unreadable during a job, although usbprint.sys offers a status request that does not use the data pipe | A proposal that needs a test on a printer |
| `parser-fuzz-sanitizer-3` | Nit | FILE\_WRITE\_RIGHTS leaves out FILE\_WRITE\_ATTRIBUTES, which is enough on its own to turn an empty folder into a junction | A stricter check could refuse installations that work today. It first needs a look at the real permissions on Windows. The case needs an unusual permission that an administrator would have to grant |
| `stateful-fault-injection-11` | Nit | If the program ends between the two renames of a logo save, the next start restores the older set and deletes the newer complete one that the printer already holds | Left on purpose. The window is a moment between two renames, and the other order could bring back logos that were cleared |

## Partly fixed

| Finding | Severity | Problem | State |
|---|---|---|---|
| `usb-x0` | Low | `usb-ids add`, `usb-ids remove` and `install --include-id` replace a stored ID list they could not read, without saying so | A list that cannot be read is no longer replaced. Single damaged entries in a readable list are still dropped |
| `usb-10` | Low | An abandoned device lock is treated as a normal acquisition, so a command can be sent into the middle of the crashed holder's unfinished transfer | The log tells it when another Wrongta program was already waiting for the printer. Otherwise Windows gives no sign that the last program was killed |
| `gui-images-15` | Low | Add image hides the real reason for a rejected file and the supported formats are not stated anywhere | The message names the reason, and the README names the formats. The fields for a path in the window do not |
| `gui-images-16` | Low | A failed local save after a successful upload cannot be repeated without uploading again, and Windows makes such failures likely while another program has a saved PNG open | Saving the copies is tried again for a short time. A button to save them again later is missing |
| `build-ci-16` | Low | There is no automated check for advisories, lints, MSRV or outdated pinned actions | Dependabot, a weekly check for known vulnerabilities and lint rules are there. The oldest supported Rust version is not built |
| `docs-25` | Nit | "Print stored logo" is documented as only FS p n 0, but it also resets the printer, feeds and cuts | The window says that it feeds and cuts, but not that it resets the printer first |

## All findings

### Administrator rights

14 findings.

**`app-privilege-0`** `wrongta-tool settings set` replaces a whole saved profile with built-in defaults when the file cannot be read<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:723](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L723)
<details><summary>What could happen</summary>

A profile holds one byte that is not UTF-8 (edited in Notepad as ANSI, for example SSID "café"), or is locked or unreadable for a moment. The user runs `wrongta-tool settings set auto_reprint on`. read\_profile returns PrinterSettings::default() plus a warning. settings\_app prints the warning and carries on, and save\_local then writes the defaults plus the one change over the file. The IP address, SSID and Wi-Fi key are gone and the exit code is 0. `settings save` has the same problem.

</details>

**`app-privilege-x0`** The GUI's Save also replaces an unreadable profile with built-in defaults, and its message says only one setting failed to load<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:2261](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2261)
<details><summary>What could happen</summary>

A printer's profile contains one byte that is not UTF-8. The user selects the printer, sees a short message about '1 saved setting(s)', changes something and presses Save. Every other saved value is replaced by its default and the GUI reports 'Settings saved'.

</details>

**`app-privilege-2`** Profile saves truncate the file in place, so a failed or interrupted save leaves an empty profile that later loads as defaults without any warning<br>
Medium. **Fixed**. [crates/rongta-app/src/user_files.rs:70](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/user_files.rs#L70)
<details><summary>What could happen</summary>

1\) The disk is full, the quota is reached, or a POS PC loses power while the GUI or CLI saves. The old profile has already been truncated, and the next start silently shows the defaults. 2) The property page or a CLI command reads the profile while the GUI saves it. It sees an empty or partial file, gets defaults with no warning, and save\_port\_setting (whose "could not be read whole" guard relies on warnings) writes defaults plus one value back. The elevated path has the same flaw and even ignores WriteMode::Replace: it calls set\_len(0) and then write\_all.

</details>

**`app-privilege-1`** When USB enumeration fails the CLI says "using the default profile" but never loads it, and the next `settings set` overwrites default.ini with built-in defaults<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:707](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L707)
<details><summary>What could happen</summary>

enumerate() fails (a SetupAPI error on Windows, or any non-Windows host). settings\_app prints "warning: ...; using the default profile" and continues with the App::new() state, which is PrinterSettings::default(). `settings list` and `settings export` then show values that are not in the profile. `settings set` or `settings save` writes those defaults over a valid default.ini, with exit code 0.

</details>

**`app-privilege-x1`** Saving one value on the Rongta property page hides a profile stored under a v0.2.0 file name, so the app then shows defaults for everything else<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:1323](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1323)
<details><summary>What could happen</summary>

A printer with a serial number (port SN-...) has only a profile from v0.2.0, named after its USB instance (ID-...). The app loads it through the connected printer's legacy name. The property page does not know that name, shows defaults, and on the first edit writes a new SN- file from defaults plus that edit. From then on the app loads the new file and the old values no longer appear. The old file stays on disk. It needs the hidden --ui-plugin option and an upgrade from v0.2.0 or earlier.

</details>

**`app-privilege-3`** The GUI's default export path is a bare relative name, so Export fails in the installed app and an elevated GUI can drop the file (with the Wi-Fi key) in System32<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:1839](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L1839)
<details><summary>What could happen</summary>

1\) The user starts the installed wrongta-gui.exe from its folder, or through the property page's "Open full tool", and presses Export with the prefilled path. The working directory is %ProgramFiles%\\Wrongta, so an ordinary user always gets "Cannot write rongta-settings.ini: Access is denied" with no hint which folder was meant. 2) The user follows the README and uses Run as administrator. Windows resets the working directory of an elevated program to the system directory, so Export writes C:\\Windows\\System32\\rongta-settings.ini and reports only "Wrote rongta-settings.ini". With "Export secrets" ticked, the plain-text Wi-Fi key sits in a folder every local user can read, which is the exposure the installer removes from the old registry key.

</details>

**`app-privilege-4`** The GUI and CLI never say that they run elevated or under another account, so settings saved in an "over the shoulder" elevated window land in the administrator's profile<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:1383](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L1383)
<details><summary>What could happen</summary>

A cashier has a standard account. Following the README, someone right-clicks wrongta-gui.exe, chooses Run as administrator and types a different administrator's password to install the driver. They stay in that window, edit the settings, press Save, and use "Save for me" on the queue tab. The profile goes to the administrator's %APPDATA%\\Wrongta and the per-user DEVMODE to the administrator's account. The next normal start under the cashier's account shows defaults, though the GUI said "Settings saved". Stored logos are also disabled with a false reason ("a folder that other programs of this user can change"), because the elevated token is of type Full even though the profile is not shared.

</details>

**`app-privilege-6`** The GUI gives up on the elevated tool after 120 s and reports failure while the tool keeps running and can still change the queue<br>
Low. **Fixed**. [crates/rongta-app/src/elevate.rs:15](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/elevate.rs#L15)
<details><summary>What could happen</summary>

WMI is slow or broken after a Windows update. The user saves the cash drawer setting for every user. The elevated tool's ConnectServer call alone may take up to 2 minutes, followed by property reads that wait up to 30 s per row. At 120 s the GUI reports "did not finish in time", re-reads the old value and enables the button again. The hidden elevated tool finishes later and changes the queue anyway. A second click starts a second elevated tool alongside the first.

</details>

**`app-privilege-7`** Install and remove never check for administrator rights first, so an ordinary start gives raw "Access is denied" errors with no way to continue<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4334](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4334)
<details><summary>What could happen</summary>

A user double-clicks wrongta-gui.exe and presses "Install driver + create queues". Copying the program files fails with "cannot create C:\\Program Files\\Wrongta: Access is denied. (os error 5)", but install\_all\_with continues with the registry cleanup and driver steps and collects more errors. Nothing in the output says to run the program as administrator. "Remove all Rongta queues" and `wrongta-tool install`, `uninstall` and `usb-ids add` behave the same way.

</details>

**`app-privilege-8`** The programs have no embedded manifest, so the x86 build is subject to UAC virtualization and a manifest file planted next to an exe is honoured<br>
Low. **Fixed**. [.cargo/config.toml:17](https://github.com/0x9-ca/wrongta/blob/faa7e66/.cargo/config.toml#L17)
<details><summary>What could happen</summary>

1\) On 32-bit Windows, an unelevated x86 GUI exporting to the default path in %ProgramFiles%\\Wrongta can report "Wrote rongta-settings.ini" while Windows stores the file in %LOCALAPPDATA%\\VirtualStore, and an unelevated `usb-ids add` can write to the user's virtual registry store instead of HKLM. 2) Someone runs the extracted wrongta-tool.exe as administrator from a folder where another account can create files. A planted wrongta-tool.exe.manifest that names a private assembly can redirect a static import to a DLL in that folder. /DEPENDENTLOADFLAG:0x800 restricts the search path, not side-by-side redirection.

</details>

**`app-privilege-9`** CI never exercises the decision to use reduced rights: the runner has UAC disabled and the test calls `reduced()` directly<br>
Low. **Fixed**. [crates/rongta-app/src/user_files.rs:654](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/user_files.rs#L654)
<details><summary>What could happen</summary>

A maintainer breaks shares\_profile\_with\_unelevated (wrong constant or token class) or inverts the condition in win::run. Every CI job still passes, and elevated saves go back to following junctions with administrator rights, which is the hole this module exists to close. The documentation also does not say that saving from an elevated window with a split token has not been checked on a real PC.

</details>

**`app-privilege-x2`** A replace-style settings write leaves its temporary file behind when writing that file fails<br>
Nit. **Fixed**. [crates/rongta-app/src/user_files.rs:75](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/user_files.rs#L75)
<details><summary>What could happen</summary>

The disk is full while the property page or the text size setting is saved. The temporary file is created but cannot be written, and the function returns without deleting it. Property page saves use a name with the process id, so each failing process leaves another `<profile>.ini.tmp-<pid>`, which may hold part of a profile including the Wi-Fi key.

</details>

**`app-privilege-x3`** A failed installation says the installer copied the program files even when that copy failed<br>
Nit. **Fixed**. [crates/rongta-driver/src/install.rs:2877](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2877)
<details><summary>What could happen</summary>

The program files cannot be copied (no administrator rights, or a source folder that is not trusted) and the driver step fails as well. The report contains the copy error and then says 'The driver step failed after the installer copied the program files to C:\\\\Program Files\\\\Wrongta', which is not true.

</details>

**`app-privilege-5`** An elevated Wrongta reads settings files with administrator rights through a folder the unelevated user controls, and with no size, type or link check<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:1207](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1207)
<details><summary>What could happen</summary>

Malware running unelevated as the same user turns %APPDATA%\\Wrongta into a junction to C:\\Users\\Other\\AppData\\Roaming\\Wrongta, or redefines APPDATA in the user's registry environment. The user starts Wrongta as administrator, and it loads the other user's profile, including wifi\_key. The malware then swaps the junction for a real folder, and when the user presses Save the values are written with ordinary rights into a file the malware can read. Lines of a non-profile file that hold a `=` or a section name are also echoed in the Activity log. Pointing APPDATA at a pipe makes the elevated window hang, and a huge file is read into memory whole.

</details>

### Build, release and tools

21 findings.

**`build-ci-0`** A failing elevated Windows test does not stop a release: neither sign nor release depends on registry-test<br>
Medium. **Fixed**. [.github/workflows/build.yml:280](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L280)
<details><summary>What could happen</summary>

A maintainer pushes tag v0.5.0. The only job that runs project code on Windows (registry-test: removal of HKLM keys, refusal of registry links, reduced-rights file writes from an elevated process) fails. build needs only test (Linux), sign needs only build and release needs only sign, so the packages are still signed and published while the run shows red.

</details>

**`build-ci-1`** No CI step ever starts a shipped binary, and the workspace unit tests never run on Windows<br>
Medium. **Fixed**. [.github/workflows/build.yml:57](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L57)
<details><summary>What could happen</summary>

A change makes wrongta-gui.exe or wrongta-tool.exe fail to load or start on Windows (missing import, start-up panic, DLL-search hardening problem, Windows-only branch wrong). CI stays green because it only cross-compiles on Linux and parses PE headers. The user is the first to find out. The README already states that the x86 and ARM64 packages have never been run.

</details>

**`build-ci-4`** The elevated user-rights CI step passes when its name filter matches no test<br>
Medium. **Fixed**. [.github/workflows/build.yml:90](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L90)
<details><summary>What could happen</summary>

Someone renames or moves the user\_files module or its test. `cargo test ... --lib user_files` then runs 0 tests and exits 0, so the only automated check that an elevated Wrongta cannot be redirected into overwriting protected files disappears without a red build. The same happens if the variable name in the workflow and in the test drift apart, because the test returns early and is reported as ok.

</details>

**`build-ci-2`** The release tag is never compared with the Cargo version, so a v0.5.0 release can ship binaries that report 0.4.0<br>
Low. **Fixed**. [.github/workflows/build.yml:222](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L222)
<details><summary>What could happen</summary>

The maintainer merges new work, forgets to bump workspace.package.version and pushes v0.5.0 (or a typo such as vNext). CI publishes rongta-v0.5.0-x64.zip whose `wrongta-tool --version` prints 0.4.0. Users and bug reports then name the wrong version, and nothing else in the binaries identifies the build.

</details>

**`build-ci-3`** inno\_extract.py: --max-total-mib does not limit what is written, so a tiny installer can fill the disk<br>
Low. **Fixed**. [tools/inno_extract.py:966](https://github.com/0x9-ca/wrongta/blob/faa7e66/tools/inno_extract.py#L966)
<details><summary>What could happen</summary>

Someone runs the extractor on an untrusted installer. One compressed chunk is referenced by many file entries (same location, or overlapping data entries). The chunk is counted once, but its content is written once per destination. With the defaults (1 GiB chunk, 4 GiB total, 64 MiB header stream) a small installer can request hundreds of thousands of 1 GiB files and fill the disk, with exit status 0 until the disk is full.

</details>

**`build-ci-5`** The PE check does not verify the machine type or the ASLR, high-entropy and NX bits<br>
Low. **Fixed**. [.github/workflows/build.yml:156](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L156)
<details><summary>What could happen</summary>

A matrix or target-dir mistake puts x64 binaries into the ARM64 (or x86) package, or a linker-flag change drops DYNAMICBASE/NXCOMPAT. The step named 'Check PE imports and hardening' passes. In the first case the package is published under the wrong architecture, and the installer refuses it only on the user's machine.

</details>

**`build-ci-6`** The Windows binaries carry no version resource, and the GUI cannot say which version it is<br>
Low. **Fixed**. [Cargo.toml:16](https://github.com/0x9-ca/wrongta/blob/faa7e66/Cargo.toml#L16)
<details><summary>What could happen</summary>

A user or admin has %ProgramFiles%\\Wrongta\\wrongta-gui.exe and wrongta\_ui.dll installed and wants to know which release they are, for example after a partial update or for a bug report. Explorer's Details tab is empty, `(Get-Item x).VersionInfo` is blank and `wrongta-gui --version` is an error. The files in a release zip are also all dated 1980-01-01, so the date does not help.

</details>

**`build-ci-7`** The executables have no application manifest, so UAC file and registry virtualization applies to the x86 build<br>
Low. **Fixed**. [crates/rongta-tool/Cargo.toml:12](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/Cargo.toml#L12)
<details><summary>What could happen</summary>

On 32-bit Windows 10 (a supported target) a standard user or non-elevated administrator runs a wrongta-tool command that writes to %ProgramFiles% or HKLM\\SOFTWARE without elevating. Windows can redirect the write to the per-user VirtualStore instead of returning access denied, so a machine-wide change can seem to work, or fail later with a confusing message, while nothing changed for the machine.

</details>

**`build-ci-8`** No .gitattributes: a CRLF checkout on Windows fails the host tests<br>
Low. **Fixed**. [crates/rongta-monreg/src/lib.rs:640](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-monreg/src/lib.rs#L640)
<details><summary>What could happen</summary>

A contributor clones on Windows with core.autocrlf=true, the usual Git for Windows choice, and runs `cargo test --workspace --locked` as the README describes. A source-scanning test fails although the code is correct. The same would hit a future windows-latest test job.

</details>

**`build-ci-9`** One corrupt chunk makes inno\_extract.py abandon every remaining file and report a parse error<br>
Low. **Fixed**. [tools/inno_extract.py:970](https://github.com/0x9-ca/wrongta/blob/faa7e66/tools/inno_extract.py#L970)
<details><summary>What could happen</summary>

A slightly damaged installer has one bad chunk. A checksum mismatch in one file is reported and extraction continues with exit 1, as documented. A chunk that fails to decompress, has a bad magic or is too short raises out of extract(): all later chunks are skipped, the 'wrote N files' summary is not printed and the exit status is 2, documented as 'could not be parsed'.

</details>

**`build-ci-10`** inno\_extract.py exits 0 although a listed file was skipped because its data location is invalid<br>
Low. **Fixed**. [tools/inno_extract.py:948](https://github.com/0x9-ca/wrongta/blob/faa7e66/tools/inno_extract.py#L948)
<details><summary>What could happen</summary>

A corrupt or crafted installer lists {app}\\important.dll with location 77 in a table of one entry. The file is not extracted, only a warning appears and the exit status is 0, so a script treats the extraction as complete.

</details>

**`build-ci-11`** inno\_extract.py prints attacker-controlled bytes to the terminal unescaped<br>
Low. **Fixed**. [tools/inno_extract.py:699](https://github.com/0x9-ca/wrongta/blob/faa7e66/tools/inno_extract.py#L699)
<details><summary>What could happen</summary>

Someone runs the tool on an untrusted installer in a terminal. The 64-byte version field is decoded as Latin-1 and printed raw before it is validated, so it can carry ESC sequences that retitle or clear the window or, in some terminals, write the clipboard. File names can also carry C1 control characters into the collision warning. On a stdout that cannot encode the characters, the tool stops with a traceback before extracting.

</details>

**`build-ci-13`** tools/inno\_extract.py has no tests, and CI never runs it<br>
Low. **Fixed**. [tools/inno_extract.py:940](https://github.com/0x9-ca/wrongta/blob/faa7e66/tools/inno_extract.py#L940)
<details><summary>What could happen</summary>

An edit breaks a path check, a limit or the CALL/JMP transform. Nothing notices, because the only checks are manual runs against proprietary installers that a clone does not have. docs/reverse-engineering.md records that this already happened once: the first version silently corrupted 200 of 398 data entries.

</details>

**`build-ci-14`** A pre-release tag is published as a full release and becomes 'Latest'<br>
Low. **Fixed**. [.github/workflows/build.yml:479](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L479)
<details><summary>What could happen</summary>

The maintainer pushes v0.5.0-rc.1 so that testers can try it on hardware. It matches `v*`, and the release step sets neither prerelease nor make\_latest, so GitHub presents the candidate as the latest stable release to everyone.

</details>

**`build-ci-15`** A release silently goes out unsigned if the signing secret disappears after signing was set up<br>
Low. **Fixed**. [.github/workflows/build.yml:374](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L374)
<details><summary>What could happen</summary>

The owner has configured signing and rolled out an App Control publisher rule. Later the secret is deleted, renamed or stored in the wrong environment. The next tag prints a notice, skips signing and publishes unsigned binaries, which the owner's machines then block.

</details>

**`build-ci-16`** There is no automated check for advisories, lints, MSRV or outdated pinned actions<br>
Low. **Partly fixed**, see [above](#partly-fixed). [.github/workflows/build.yml:1](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L1)
<details><summary>What could happen</summary>

A vulnerability is published for one of the 293 locked packages (image decoding and GUI crates parse user files, partly in an elevated process), or an action pin goes stale. Nobody is told, because CI only builds the lockfile. Likewise the documented minimum Rust 1.95 is never compiled, so a newer std API can break it unnoticed.

</details>

**`build-ci-18`** .gitignore does not cover the signing key file the README tells you to create, or .claude/<br>
Low. **Fixed**. [.gitignore:1](https://github.com/0x9-ca/wrongta/blob/faa7e66/.gitignore#L1)
<details><summary>What could happen</summary>

Following 'Enabling signing later' in a checkout, the owner runs Export-PfxCertificate -FilePath signing.pfx. A later `git add -A` stages the private code-signing key. Agent worktrees below .claude/worktrees can be staged by accident in the same way, as embedded repositories.

</details>

**`build-ci-12`** inno\_extract.py takes quadratic time on colliding names and does not limit path depth<br>
Nit. **Fixed**. [tools/inno_extract.py:1104](https://github.com/0x9-ca/wrongta/blob/faa7e66/tools/inno_extract.py#L1104)
<details><summary>What could happen</summary>

A small crafted installer gives thousands of files with different contents the same name. For every file \_unique() restarts at \~2 and tests all earlier suffixes, so the tool appears to hang. A destination with thousands of components also creates a directory tree deeper than PATH\_MAX that many programs cannot open.

</details>

**`build-ci-17`** Debug symbols of release builds are thrown away<br>
Nit. **Fixed**. [.github/workflows/build.yml:244](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L244)
<details><summary>What could happen</summary>

A user sends a crash dump of wrongta-gui.exe, or of a Windows process that had wrongta\_ui.dll loaded. The matching PDB no longer exists. It cannot be rebuilt reliably, because the README says the MSVC CRT and SDK versions are not pinned.

</details>

**`build-ci-19`** The documentation leaves out the elevated user-rights test when it describes CI<br>
Nit. **Fixed**. [README.md:148](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L148)
<details><summary>What could happen</summary>

A maintainer reading the README or design.md to learn what CI covers on Windows does not find the test for writing settings from an elevated process, and may drop the step or assume the behaviour is untested.

</details>

**`build-ci-20`** Manifest leftovers: unused rongta-monreg dependency in rongta-gui and a duplicated windows-sys feature in rongta-usb<br>
Nit. **Fixed**. [crates/rongta-gui/Cargo.toml:35](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/Cargo.toml#L35)
<details><summary>What could happen</summary>

A maintainer looking at who can reach the HKLM store code sees the GUI listed as a user of rongta-monreg although it makes no such call. Host clippy prints an unused-dependency warning for it on every run.

</details>

### Command line

32 findings.

**`cli-0`** When USB enumeration fails, the settings commands say 'using the default profile' but never load default.ini, so 'settings set/save' overwrites it with built-in defaults<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:703](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L703)
<details><summary>What could happen</summary>

default.ini holds the user's values. SetupDi enumeration returns an error (on Linux/macOS it always does). `wrongta-tool settings set density 3` prints 'warning: cannot enumerate printers...; using the default profile', starts from the BUILT-IN defaults, changes one value and saves over default.ini. Every other stored value, including the Wi-Fi SSID and key, is lost with exit 0. `settings list` shows and `settings export` writes the built-in defaults instead of the profile. On Windows the trigger is rare, but the loss is certain when it happens.

</details>

**`cli-1`** Commands that write a profile replace one that could not be read whole, dropping the values that failed to load (all of them if the file is unreadable)<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:713](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L713)
<details><summary>What could happen</summary>

A profile was saved as UTF-16 by an editor, is briefly unreadable (sharing violation, access denied), or was written by a newer version with an unknown key. `wrongta-tool settings set density 3` prints one warning, then writes defaults plus density=3 over the file and exits 0. `settings save` does the same with no change requested.

</details>

**`cli-2`** Profiles are saved by truncating and rewriting the file in place, so a concurrent CLI run or a failed write wipes the whole profile<br>
Medium. **Fixed**. [crates/rongta-app/src/user_files.rs:70](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/user_files.rs#L70)
<details><summary>What could happen</summary>

(1) A script runs several `wrongta-tool settings set ...` at once, or one runs while the GUI saves. One process reads the file just after another truncated it, sees an empty but valid profile, and saves defaults plus its own change. (2) The disk or quota is full: the file is truncated first, then the write fails, leaving a 0-byte profile that later loads as defaults with no warning.

</details>

**`cli-3`** 'uninstall --port X' and 'uninstall --id X' silently ignore the selector and remove every Rongta queue without asking<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:78](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L78)
<details><summary>What could happen</summary>

A PC has two printers. The user wants to remove one queue and runs `wrongta-tool uninstall --port "RongtaUSB PORT:SN-A"` (or `--id serial:A`) elevated. The options are accepted and ignored, all Rongta queues are deleted, and the exit code is 0. `install --id serial:A` likewise sets up queues for every printer.

</details>

**`cli-5`** A connected Rongta printer with another USB ID is reported as 'no USB printer found'; the hint telling the user to allow its ID is unreachable code<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:919](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L919)
<details><summary>What could happen</summary>

The user connects a Rongta printer whose ID is known but not automatic (for example 0FE6:8800). `list` says 'no USB printer found' with exit 0. `install` sets up all four driver variants, creates no queue, says nothing about it and exits 0. Nothing mentions `usb-ids add` or `--include-id`.

</details>

**`cli-8`** 'settings list' and 'settings load' show built-in defaults for queue settings as if they were current values<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:746](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L746)
<details><summary>What could happen</summary>

The queue's code page is PC858 or its cut is NoCut. `wrongta-tool settings list`, described as 'Show every setting and its current value', always prints code\_page PC437 (US), feed\_mm 11 mm, chinese\_mode On and so on, because profiles no longer store these settings. A user checking the configuration gets wrong values.

</details>

**`cli-x0`** Two printers of different models whose USB instance IDs are equal get the same identity and port name, so neither can be selected and both share one settings profile<br>
Low. **Fixed**. [crates/rongta-usb/src/lib.rs:303](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/lib.rs#L303)
<details><summary>What could happen</summary>

An administrator allows a second known ID (for example 04B8:0202). That printer and an RP332 both use the USB serial number 00000000, so Windows gives both the instance ID 00000000, and their IEEE-1284 serials are missing or equal. Both become `RongtaUSB PORT:ID-00000000`. `--id` and `--port` answer '2 printers match; select one by its USB instance' and list the same value twice, `ports` hides the second printer, both use the same profile file, and `install` skips both with a message about letter case. With only the default USB ID this cannot happen, because Windows does not give two devices of one model the same instance ID.

</details>

**`cli-4`** No administrator command checks for elevation first; 'install' asks its questions, then fails with raw access errors and wrongly claims the program files were copied<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:897](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L897)
<details><summary>What could happen</summary>

The most common install mistake: `wrongta-tool install` from a normal prompt. It may first ask to set IgnoreHWSerNum or to move a queue. After 'y' it fails with 'cannot set IgnoreHWSerNum: Access is denied'. Otherwise it reports 'cannot create ...\\Wrongta: Access is denied', then fails in the driver step and adds 'The driver step failed after the installer copied the program files to ...', although nothing was copied. No message says to run it as administrator. `queue-settings Q --set buzzer=V1 --all-users` fails with only 'cannot open queue Q (error 5)'. usb-ids add/remove, serial-flag remove, uninstall and monitor uninstall behave alike.

</details>

**`cli-6`** 'settings import' of an empty or partial file resets every setting the file does not mention, including the stored Wi-Fi key, and reports success<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:868](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L868)
<details><summary>What could happen</summary>

(1) The GUI exports without the Wi-Fi key by default. Importing that file with the CLI saves at once and blanks the stored key without notice. (2) A 0-byte file, such as a failed export, is 'imported' and turns the whole profile into defaults. (3) A file with one line, density=4, resets everything else.

</details>

**`cli-7`** A closed or full stdout makes println! panic: exit code 101 and work left half done ('settings import' and 'settings reset' save nothing, 'set --apply' saves but never sends)<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:878](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L878)
<details><summary>What could happen</summary>

Output is piped to a reader that has gone away, or redirected to a full disk. The command panics with a Rust panic message and exits 101, which is not one of the documented codes 0, 1 and 2. Because progress lines are printed between steps, the work stops midway: import and reset print before persisting; `settings set X --apply` prints after saving and before sending; `uninstall --monitor` prints 'removed queue' lines before removing the monitor (by reading).

</details>

**`cli-9`** 'settings set' and 'settings apply' report success for settings that are never sent to the printer, without saying so<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:842](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L842)
<details><summary>What could happen</summary>

The user runs `settings set density 3`, `settings set alarm_beep on` and then `settings apply`. All exit 0, and apply prints 'The tool sent the profile's mode settings to ...'. Only the paper width was sent. The user concludes the printer is broken.

</details>

**`cli-10`** The CLI cannot show which values a profile setting accepts, and its errors do not name them<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:764](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L764)
<details><summary>What could happen</summary>

`settings set speed fast` gives 'speed: unknown option fast', `settings set paper_width 57` gives 'paper\_width has no option 57', and '58 mm' is refused because the full label is '58 mm (384 dots)'. No CLI command lists the valid labels or numbers, so a user without the GUI has to guess.

</details>

**`cli-11`** INI files with a UTF-8 byte order mark are misread: import fails with a misleading error, and a saved profile silently gets corrupted text values<br>
Low. **Fixed**. [crates/rongta-settings/src/ini.rs:164](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L164)
<details><summary>What could happen</summary>

A user edits a profile or an exported file and saves it as 'UTF-8 with BOM' (an editor option, and what Windows PowerShell 5.1 `Set-Content -Encoding UTF8` writes). `settings import` fails with 'line 1: expected key=value'. If the file is the stored profile, the format marker is not recognised, text is decoded with the old literal rules, and the next `settings set` stores the damaged value for good.

</details>

**`cli-12`** 'list' and the selection errors print --id values unquoted although they usually contain '&', so copying them into cmd.exe or PowerShell fails or runs another command<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:1372](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1372)
<details><summary>What could happen</summary>

A printer without a serial is listed as `--id instance:5&2a5d1e1&0&2`. Pasted into cmd.exe as `wrongta-tool test --id instance:5&2a5d1e1&0&2`, the shell splits it at each & and runs the parts as commands. PowerShell reports a syntax error. A device that reports the serial `X&calc` is listed as `--id serial:X&calc`; pasting that starts calc.

</details>

**`cli-13`** '--port' rejects the port names that 'list' and 'ports' display (USB001) without a hint, and 'list' never shows the name it wants<br>
Low. **Fixed**. [crates/rongta-tool/src/select.rs:79](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/select.rs#L79)
<details><summary>What could happen</summary>

`list` shows 'USB003' for a printer and the --port help says 'Target port name, exactly as listed'. The user runs `wrongta-tool test --port USB003` and gets 'no printer for port "USB003"'. `--port "ID-5&1&0&3"` (the token without its prefix) is refused too, while --id accepts it.

</details>

**`cli-14`** '(no Windows queue)' is shown for a printer that does have a Windows queue using another driver<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:1374](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1374)
<details><summary>What could happen</summary>

The printer on USB001 has a queue that uses the vendor's driver or 'Generic / Text Only'. `list` and `ports` say '(no Windows queue)'. A job in that queue then makes `status` or `test` refuse with a busy message naming a queue the tool just said does not exist.

</details>

**`cli-15`** 'queue-settings' can apply only the print ticket half of a request, and exits 0 when the printer properties could not be read<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:1479](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1479)
<details><summary>What could happen</summary>

(1) `queue-settings Q --set buzzer=V1 --set drawer_kick=V1 --all-users`: the ticket is written, then the WMI call fails. The command exits 1 with only the property error, not saying that buzzer was already changed for every user. (2) `queue-settings Q` when WMI is broken prints 'could not read them: ...' to stdout and exits 0, so a script sees success with half the data.

</details>

**`cli-16`** 'identify' exits 0 when nothing was printed, and cannot print at all without a terminal<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:1201](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1201)
<details><summary>What could happen</summary>

A remote support script runs `wrongta-tool identify "Rongta RP332 (X)"` with redirected input or output. The tool prints the question, 'no (no terminal to ask on)' and 'Not printed.', then exits 0, so the script records success. No option confirms in advance.

</details>

**`cli-17`** One failed identification print ends 'install' early and hides the installation's own errors<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:994](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L994)
<details><summary>What could happen</summary>

Installation finishes with errors on a PC whose printers have serial problems. The user agrees to print a receipt through the first queue and StartDocPrinter fails. install returns with only that print error. The remaining queues are never offered, and the final 'installation finished with errors' and 'no queue was created for ...' messages are skipped.

</details>

**`cli-18`** 'install' prints its warnings and errors to stdout, although the README says they go to stderr<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:976](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L976)
<details><summary>What could happen</summary>

An administrator runs `wrongta-tool install > install.log` or collects only stderr. The reasons for a failure ('error: The driver step failed...') go to stdout, and stderr holds only 'error: installation finished with errors'.

</details>

**`cli-19`** The help for 'install' says it 'Asks before changing any Windows setting', but it installs drivers and queues and deletes registry data without asking<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:171](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L171)
<details><summary>What could happen</summary>

An administrator reads `install --help`, expects a confirmation and runs the command to see what it would do. It immediately copies files, registers printer drivers, creates queues and deletes HKLM\\SOFTWARE\\wrongta\\Ports and old Wi-Fi keys. With --include-id the USB ID is stored in HKLM before anything else.

</details>

**`cli-21`** 'gui' keeps the caller's stdout and stderr open, so a pipe or a captured call blocks until the GUI is closed<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:683](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L683)
<details><summary>What could happen</summary>

A script runs `$x = wrongta-tool gui` or `wrongta-tool gui | tee log`. The tool exits at once, but the caller waits until the user closes the GUI, because the GUI process inherited the write end of the pipe. README says the command 'returns as soon as the GUI has started'.

</details>

**`cli-22`** A masked Wi-Fi key is shown even when no key is stored, so a user cannot verify that it was cleared<br>
Low. **Fixed**. [crates/rongta-settings/src/lib.rs:1589](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1589)
<details><summary>What could happen</summary>

README advises clearing the Wi-Fi key before sharing a profile. After `settings set wifi_key ""` or `settings reset`, the CLI still prints 'Wi-Fi key: \*\*\*\*\*\*\*\*' and `settings list` shows \*\*\*\*\*\*\*\*, as if a key were stored. The loss of a key through an import is hidden in the same way.

</details>

**`cli-23`** With a printer connected the CLI cannot reach default.ini, and with the printer switched off the same command silently edits default.ini instead of the printer's profile<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:709](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L709)
<details><summary>What could happen</summary>

(1) A user with a connected printer wants to change the default profile for future printers: impossible in the CLI, and the GUI cannot edit it either. (2) `settings set paper_width 58` runs in a script while the only printer is off. It changes default.ini and exits 0; the printer's own profile is unchanged, so the setting seems to be lost once the printer is on. `settings reset` acts on the wrong file in the same way.

</details>

**`cli-x1`** A failed settings write from the Rongta property page leaves a temporary file in the profile folder although the caller asked for its removal<br>
Nit. **Fixed**. [crates/rongta-app/src/user_files.rs:75](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/user_files.rs#L75)
<details><summary>What could happen</summary>

The disk or quota is full while the property page saves a setting. The save reports an error and the old profile is intact, but `RongtaUSB_PORT_<token>.ini.tmp-<pid>` stays in %APPDATA%\\Wrongta. Each failing process adds another file. Such a file can hold part of the profile, including the Wi-Fi key. This becomes more relevant if the CLI and GUI saves switch to the same mode (finding 2).

</details>

**`cli-20`** 'uninstall' prints nothing when there is no Rongta queue to remove<br>
Nit. **Fixed**. [crates/rongta-tool/src/main.rs:1306](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1306)
<details><summary>What could happen</summary>

The user runs `wrongta-tool uninstall` on a PC whose queues use another driver, or runs it a second time. There is no output and the exit code is 0, so it is unclear whether anything was removed. Nothing mentions that drivers and program files remain.

</details>

**`cli-24`** The refusal of the command 1F 77 in 'send' is bypassed by any leading byte<br>
Nit. **Fixed**. [crates/rongta-tool/src/main.rs:422](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L422)
<details><summary>What could happen</summary>

`send --hex "1f 77 01"` is refused with '1F 77 (Wi-Fi / 76 mm paper mode) is never sent to an RP332'. `send --hex "1b 40 1f 77 01"`, a natural way to write it after an initialise, is sent with exit 0. The message and README ('The `1F 77` command is never sent') promise protection that raw sends do not get.

</details>

**`cli-25`** Bad values are reported late and with exit code 1, although the README says a bad value exits 2<br>
Nit. **Fixed**. [crates/rongta-tool/src/main.rs:836](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L836)
<details><summary>What could happen</summary>

`settings set nosuch 1` or `settings import --file missing.ini` with two printers connected reports '2 printers connected, select one', and only after fixing that the real mistake. Each attempt may wait about 3 s per unresponsive device during enumeration. `--id X test --port Y` enumerates USB before reporting that both were given. A script that uses code 2 to detect usage errors misses `send --hex zz`, `settings set density 99`, `queue-settings Q --set bad` and `driver gpd --paper 99`, which all exit 1.

</details>

**`cli-26`** 'queue-settings' needs the exact letter case of a queue name while 'identify' does not, and the error claims it is not a Rongta queue<br>
Nit. **Fixed**. [crates/rongta-tool/src/main.rs:1462](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1462)
<details><summary>What could happen</summary>

`wrongta-tool identify "kitchen"` works for the queue 'Kitchen'. `wrongta-tool queue-settings "kitchen"` answers 'kitchen is not a Rongta print queue (see `wrongta-tool queues`)', which is wrong, because Windows treats printer names without regard to case.

</details>

**`cli-27`** A serial conflict caused only by letter case is reported as '1 printers report the serial of ...'<br>
Nit. **Fixed**. [crates/rongta-tool/src/select.rs:119](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/select.rs#L119)
<details><summary>What could happen</summary>

Two printers report the serials ABC123 and abc123. `--id serial:ABC123` fails with '1 printers report the serial of "serial:ABC123"; select one by its USB instance instead' and lists one printer, which does not explain why a serial reported by one printer cannot be used.

</details>

**`cli-28`** 'settings load' names default.ini as the source even when that file does not exist<br>
Nit. **Fixed**. [crates/rongta-tool/src/main.rs:854](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L854)
<details><summary>What could happen</summary>

On a new PC `settings load` prints 'profile: none saved for RongtaUSB PORT:SN-a (using C:\\...\\default.ini)'. The user looks for that file and it is not there; the values are the built-in defaults.

</details>

**`cli-29`** Leftovers in rongta-tool: an unused normal dependency that warns on every build, a misplaced doc comment, wrong 'serial-flag' help and unreachable case-collision handling<br>
Nit. **Fixed**. [crates/rongta-tool/Cargo.toml:23](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/Cargo.toml#L23)
<details><summary>What could happen</summary>

Every build prints 'warning: unused dependency `rongta-monreg`', which hides real warnings. `serial-flag --help` tells users it needs connected printers. Maintainers keep code and documentation for a letter-case collision that enumeration already prevents.

</details>

### Documentation

31 findings.

**`docs-x0`** Saving a profile truncates the file first, so a full disk or a crash during the save erases every setting, and the next load shows built-in defaults with no warning<br>
Medium. **Fixed**. [crates/rongta-app/src/lib.rs:1386](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1386)
<details><summary>What could happen</summary>

The disk or quota is full, or the program is killed, while the GUI's Save or `wrongta-tool settings set` writes a profile. The old profile, including the Wi-Fi key and the noted configuration group values that the printer cannot report back, is gone. An empty INI parses without any problem line, so the next start silently shows the defaults.

</details>

**`docs-1`** A profile that is not valid UTF-8 (or cannot be read) loads as defaults, and the next CLI `settings set` or GUI Save replaces the whole file<br>
Medium. **Fixed**. [crates/rongta-app/src/lib.rs:1206](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1206)
<details><summary>What could happen</summary>

A user edits default.ini or a printer profile in an editor that saves ANSI and types an SSID with an accented letter. The next `wrongta-tool settings set serial_baud 9600` prints one warning and writes the file with all other values at their defaults. README:590-591 says profiles are "loaded value by value; values that no longer validate are skipped with a warning", which leads the user to expect that only one value is lost.

</details>

**`docs-2`** HARDWARE STATUS: docs/reverse-engineering.md still says no printer hardware or Windows host was available and that runtime behaviour is static evidence only<br>
Medium. **Fixed**. [docs/reverse-engineering.md:142](https://github.com/0x9-ca/wrongta/blob/faa7e66/docs/reverse-engineering.md#L142)
<details><summary>What could happen</summary>

A reader checking whether the protocol findings are proven reads "No printer hardware or Windows host was available in this environment, so runtime behaviour is derived from static evidence only" and "No target was ever executed" (lines 3-4), and concludes that nothing in the project was tried on a printer.

</details>

**`docs-3`** HARDWARE STATUS: the README status box and the opening claim never say outright that 0.4.0 passed, and omit the status query result<br>
Medium. **Fixed**. [README.md:17](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L17)
<details><summary>What could happen</summary>

The README is the only document in the release zip. A user reads "Testing ... covered driver installation ..." and cannot tell whether the tests succeeded or for which version. The status results (online, offline with the cover open, offline and paper out) appear only at line 1027, inside a list headed "not yet verified on hardware". The main feature, two identical printers at once (lines 8-11), has no note that it was proven with two identical RP332s.

</details>

**`docs-9`** A known Rongta printer whose USB ID is not yet allowed is invisible: every command says "no USB printer found" and the hint that names `usb-ids add` can never print<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:919](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L919)
<details><summary>What could happen</summary>

A user connects a Rongta printer that reports 0FE6:8800 and runs `wrongta-tool list` or `install`. The output is "no USB printer found", or install adds all four drivers and no queue. The GUI says "Connect a Rongta USB printer and press Refresh." Nothing says that the printer was seen and only needs `usb-ids add 0FE6:8800`. No command or document prints the list of accepted IDs either.

</details>

**`docs-0`** After a failed USB enumeration, CLI settings commands say "using the default profile" but use the built-in defaults, and the next save overwrites default.ini<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:703](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L703)
<details><summary>What could happen</summary>

default.ini holds print\_width\_mode=58 and a Wi-Fi key. Enumeration fails (on Windows a SetupDiGetClassDevsW/SetupDiEnumDeviceInterfaces error, on every non-Windows host always). `settings set black_mark_length 777` warns "using the default profile", then writes a file with every other value back at its built-in default. `settings save` does the same. `settings export` writes an empty wifi\_key although README:625 and README:768 say the export always includes it. README:627-630 promises the opposite: "If USB enumeration fails without an explicit selector, the CLI warns and uses the same fallback" (default.ini).

</details>

**`docs-x1`** A UTF-8 byte order mark makes `settings import` fail and makes a saved profile load with the old text syntax<br>
Low. **Fixed**. [crates/rongta-settings/src/ini.rs:159](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L159)
<details><summary>What could happen</summary>

A user edits an exported INI file with a tool that writes a UTF-8 BOM, for example Windows PowerShell 5.1 `Set-Content -Encoding UTF8`. `settings import` then refuses the whole file. If a profile is edited that way, it loads with a warning about line 1, and quoted or tab-escaped text values are read literally and saved back with the quotes as part of the value.

</details>

**`docs-4`** HARDWARE STATUS: "Overlapped I/O" is listed as wholly unverified in three documents although the tested status queries, group applies and logo uploads run through it<br>
Low. **Fixed**. [README.md:1022](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L1022)
<details><summary>What could happen</summary>

A maintainer plans hardware tests from this list and repeats what is already proven, or a user believes direct USB I/O was never exercised.

</details>

**`docs-5`** HARDWARE STATUS: windows-integration.md omits the second logo test and the ESC &#64; step, so it presents a test of an older command sequence as the current state<br>
Low. **Fixed**. [docs/windows-integration.md:400](https://github.com/0x9-ca/wrongta/blob/faa7e66/docs/windows-integration.md#L400)
<details><summary>What could happen</summary>

A reader of windows-integration.md sees only the first GUI logo test. That test predates sending ESC &#64; before FS q, and the document does not say so. It also never says that an upload or clear sends ESC &#64;, which discards buffered text and resets print modes for a receipt another program is printing.

</details>

**`docs-6`** HARDWARE STATUS: the README section on configuration groups never says that paper save and print width mode were confirmed on the RP332, nor that persistence after power-off is untested<br>
Low. **Fixed**. [README.md:646](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L646)
<details><summary>What could happen</summary>

A user reads which groups "remain unverified" and has to infer that the other two work. The user also expects paper save to stay set after switching the printer off, which nobody has tested.

</details>

**`docs-7`** HARDWARE STATUS: the IEEE-1284 and raster entries in the unverified lists are broader than what is really open<br>
Low. **Fixed**. [README.md:1020](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L1020)
<details><summary>What could happen</summary>

The lists say 1284 ID queries and "raster band spacing, per-page feed and cut order, and paper sizes" are unverified. A reader takes this as "identification and raster printing never worked on hardware", although two RP332s were enumerated and printed through UniDrv queues.

</details>

**`docs-8`** HARDWARE STATUS, TRULY NOT TESTED: the README limitations list omits several open items that other documents or sections name<br>
Low. **Fixed**. [README.md:1014](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L1014)
<details><summary>What could happen</summary>

The README is the only document in the zip, and its status box points to this list for what is untested. A user with a 58 mm printer, a black-mark roll or an Ethernet model finds no warning there.

</details>

**`docs-10`** The GUI tags "Automatic cut" and "Auto reprint" as "Windows property sheet" settings, but the driver has no such options<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4679](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4679)
<details><summary>What could happen</summary>

A user sees "Auto reprint (Windows property sheet, stored only, not sent)" and looks for it in the Windows printer properties, where it does not exist. README:637-639 says the GUI labels auto reprint "stored only, not sent" and does not mention the other tag. It also leaves out Automatic cut and Logo slot, which carry the same "stored only" label.

</details>

**`docs-11`** README says "The 1F 77 command is never sent", but `send` and the GUI's raw data box refuse it only as the first two bytes<br>
Low. **Fixed**. [README.md:664](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L664)
<details><summary>What could happen</summary>

A user relies on the statement and pastes a captured vendor sequence into `wrongta-tool send --hex "1b 40 1f 77 01"`. The 1F 77 frame goes to the printer.

</details>

**`docs-12`** `settings list` and `settings load` print fixed built-in values for the 11 Windows queue settings as if they were current<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:746](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L746)
<details><summary>What could happen</summary>

A user changes the cut to "Do not cut" and the cash drawer to On in the queue, then runs `wrongta-tool settings list`. It shows cut\_mode "Partial cut", feed\_mm "11 mm" and drawer\_kick "Off" whatever the queue holds. README:339 calls this "every setting with its value" and README:598 "prints every setting".

</details>

**`docs-13`** The GUI's "Send text" button in the Raw data group sends the text from a different group, not the field next to it<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4037](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4037)
<details><summary>What could happen</summary>

On the Tools page a user types into the only text field of "Raw data" and clicks "Send text". The printer prints the content of the "Text and formatting" field instead, by default "Hello from wrongta-tool". The README does not describe the button.

</details>

**`docs-14`** `install --help` promises "Asks before changing any Windows setting", which is not true<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:171](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L171)
<details><summary>What could happen</summary>

An administrator runs `install` to see what it would do and expects a question before each change. It copies program files, stores --include-id values in HKLM, deletes old Wi-Fi key values and HKLM\\SOFTWARE\\wrongta\\Ports, installs drivers and creates queues without asking.

</details>

**`docs-15`** Three more CLI help texts contradict the code or the README<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:358](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L358)
<details><summary>What could happen</summary>

(1) A script author reads that `monitor status` "always exits 0" and does not handle exit 1. (2) A user believes `serial-flag` needs the printer connected. (3) A user copies the example ID "density" into `settings set density 8 --apply` and is refused.

</details>

**`docs-16`** The command lists in README and windows-integration.md omit existing commands<br>
Low. **Fixed**. [README.md:325](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L325)
<details><summary>What could happen</summary>

A user with two printers that share a serial number looks in the command overview for a way to tell them apart or to undo the USB flag and finds neither `identify` nor `serial-flag`.

</details>

**`docs-17`** queue-settings option values are not explained in the README<br>
Low. **Fixed**. [README.md:355](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L355)
<details><summary>What could happen</summary>

A user wants to turn the cut off for every user from a script. The README shows only `--set SETTING=OPTION` and refers to `queue-settings` from line 608, but gives no valid setting or option name.

</details>

**`docs-18`** The settings-folder and uninstall tables omit files that Wrongta writes<br>
Low. **Fixed**. [README.md:523](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L523)
<details><summary>What could happen</summary>

An administrator who cleans up or excludes files by the README's list misses the text size file, the logo copies and the driver backup folders, or takes them for foreign files.

</details>

**`docs-20`** The documents understate CI: the elevated Windows runner also tests user-rights saving, and the PE check also covers the subsystem<br>
Low. **Fixed**. [README.md:146](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L146)
<details><summary>What could happen</summary>

A maintainer who changes user\_files.rs reads that the Windows job only tests registry removal and does not know that a real-Windows test covers the code.

</details>

**`docs-21`** reverse-engineering.md inventories PrinterTool V2.59.0, but the RP332 frames in the code come from V2.63.0, which the document never mentions<br>
Low. **Fixed**. [docs/reverse-engineering.md:14](https://github.com/0x9-ca/wrongta/blob/faa7e66/docs/reverse-engineering.md#L14)
<details><summary>What could happen</summary>

A maintainer who wants to recheck a configuration frame opens the inventoried V2.59.0 binary and may not find the handler, because the frames were read from another version.

</details>

**`docs-23`** The model list does not contain the RP332, the only tested printer, and no document says so<br>
Low. **Fixed**. [docs/windows-integration.md:53](https://github.com/0x9-ca/wrongta/blob/faa7e66/docs/windows-integration.md#L53)
<details><summary>What could happen</summary>

A user with an RP332 runs `wrongta-tool driver models`, does not find the printer and assumes that it is unsupported.

</details>

**`docs-24`** The Stored logos sections omit accepted image formats, drag and drop, and scaling to the profile's paper width<br>
Low. **Fixed**. [README.md:669](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L669)
<details><summary>What could happen</summary>

A user tries a GIF or SVG and gets "Choose a readable image file". Another user has paper\_width 58 in the profile and wonders why a 576-dot logo is stored 384 dots wide, although README:703-707 names only the 576-dot limit.

</details>

**`docs-19`** ui-readability.md says text-size.txt is always written to a temporary file and renamed, which is not true for an elevated GUI with a split token<br>
Nit. **Fixed**. [docs/ui-readability.md:70](https://github.com/0x9-ca/wrongta/blob/faa7e66/docs/ui-readability.md#L70)
<details><summary>What could happen</summary>

A maintainer relies on the atomic replace. In an elevated GUI a crash or full disk during the write can leave an empty text-size.txt, and the same applies to profiles.

</details>

**`docs-22`** windows-integration.md's list of printing options omits Orientation, Paper Source and the page length limit<br>
Nit. **Fixed**. [docs/windows-integration.md:70](https://github.com/0x9-ca/wrongta/blob/faa7e66/docs/windows-integration.md#L70)
<details><summary>What could happen</summary>

A user printing a long report or a landscape page finds options that the document does not list, and nothing explains why long output splits into pages with a feed and cut after each.

</details>

**`docs-25`** "Print stored logo" is documented as only FS p n 0, but it also resets the printer, feeds and cuts<br>
Nit. **Partly fixed**, see [above](#partly-fixed). [README.md:700](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L700)
<details><summary>What could happen</summary>

A user prints a stored logo to check a slot while another program is building a receipt and is surprised that the print modes are reset and the paper is cut.

</details>

**`docs-26`** Upgrade step 1 names wrongta-gui, but v0.3.0 and earlier shipped rongta-gui.exe<br>
Nit. **Fixed**. [README.md:881](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L881)
<details><summary>What could happen</summary>

A user upgrading from v0.3.0 is told to close `wrongta-gui`, which does not exist on that PC. The old rongta-gui.exe stays open, and deleting %ProgramFiles%\\Rongta (line 903) then fails because the file is in use.

</details>

**`docs-27`** Small contradictions about the busy message, the old monitor warning and the USB flag report<br>
Nit. **Fixed**. [README.md:480](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L480)
<details><summary>What could happen</summary>

A reader who compares the documents with the program's messages finds different contents.

</details>

**`docs-28`** Stale code comments contradict the documents<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:666](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L666)
<details><summary>What could happen</summary>

A maintainer reading the comment believes that 1F 77 is a valid paper mode command for the RP332 and removes the guard.

</details>

### Driver files

14 findings.

**`driver-gpd-0`** 58 mm Rongta printers that report the model name "58Series2" are not recognised, so install gives them the 80 mm driver and the right third of every receipt is lost<br>
Medium. **Fixed**. [crates/rongta-driver/src/models.rs:43](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/models.rs#L43)
<details><summary>What could happen</summary>

A 58 mm Rongta printer whose 1284 model field is "58Series2" (or "USB 58Series2") is connected and `wrongta-tool install` runs. find\_model returns None, so model\_for\_printer falls back to GENERIC\_MODEL (80 mm, 203 dpi). Install adds only "Rongta Receipt 80mm" and creates an 80 mm queue. Windows then renders 576-dot rasters and sends GS W 576 to a 384-dot head, so columns 385 to 576 do not print. Install shows no warning. The only workaround is to find Paper Size and change it to 58 mm by hand.

</details>

**`driver-gpd-x0`** A connected receipt printer whose known USB ID is not allowed yet is never mentioned: the installer's "allow it with wrongta-tool usb-ids add" hint can never be printed<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:919](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L919)
<details><summary>What could happen</summary>

A user connects a Rongta printer with another ID from the known table, for example 0FE6:8800, and runs `wrongta-tool install`. The printer is dropped during enumeration, so the list is empty. Install adds all four driver variants, creates no queue, prints only the driver lines and exits with success. `list` and `ports` do not mention the printer either (`ports` says "no printers connected"). Nothing tells the user that the printer was seen or that `usb-ids add 0FE6:8800` or `--include-id` would enable it.

</details>

**`driver-gpd-1`** RP76 and RP76III are treated as 203 dpi thermal GS v 0 printers, but the vendor driver describes them as 160 x 144 dpi impact printers with 400 or 440 dots per line<br>
Low. **Fixed**. [crates/rongta-driver/src/models.rs:50](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/models.rs#L50)
<details><summary>What could happen</summary>

An RP76, RP76II or RP76III is connected and its USB ID is allowed. Install picks "Rongta Receipt 76mm", which renders 512 dots at 203 dpi and sends GS v 0 raster bands. The vendor's own driver uses a different resolution, width and data format for this printer. At best the page has the wrong scale and is cut at the right. If the firmware does not implement GS v 0, the raster bytes print as pages of random characters.

</details>

**`driver-gpd-2`** Install offers IgnoreHWSerNum when the flag cannot help, and accepting it can take a stable port away from a printer that has a good serial number<br>
Low. **Fixed**. [crates/rongta-driver/src/serials.rs:117](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/serials.rs#L117)
<details><summary>What could happen</summary>

Case A: one RP332 without a USB serial number. Windows already ties it to the socket, so the flag changes nothing for it. The CLI still explains the flag and asks to set it. Answering yes ends the run with "Nothing else was installed" and asks for a replug and a second install, with no gain. Case B: printer 1 has no serial and printer 2 has a unique one. check\_serials reports NoSerial for printer 1 and the same prompt appears. Answering yes makes Windows ignore printer 2's good serial, so it gets a new instance and probably a new USB port, and its working queue is left on a port without a printer.

</details>

**`driver-gpd-3`** The 180 dpi variant's page is 3694.6 mm long, more than the 16-bit dmPaperLength field in DEVMODE can hold, because the 203 dpi page height is reused unscaled<br>
Low. **Open**, see [above](#open). [crates/rongta-driver/src/gpd.rs:357](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/gpd.rs#L357)
<details><summary>What could happen</summary>

An RP807 gets "Rongta Receipt 80mm 180dpi". Each PaperSize option is PAIR(w, 26182) in 1/180 inch units, which is 36946 tenths of a millimetre. DEVMODE.dmPaperLength is a signed short in tenths of a millimetre, so the default paper length does not fit and wraps to about -28591. Programs that read the paper length from the DEVMODE see a negative or invalid page.

</details>

**`driver-gpd-4`** Install gives no warning when it does not recognise the model, and there is no option to choose the driver variant<br>
Low. **Fixed**. [crates/rongta-driver/src/models.rs:102](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/models.rs#L102)
<details><summary>What could happen</summary>

A printer reports a model outside the table, for example "80(180dpi) Plus", "RPP210 Series" or "POS58". Install silently uses 80 mm, 203 dpi. For the 180 dpi model that means 576 dots on a 512-dot head and the wrong scale. The user sees a normal success report, and `install` has no --driver, --paper or --dpi option, so the correct 180 dpi or 58 mm driver cannot be selected with the tool.

</details>

**`driver-gpd-5`** An existing Rongta queue on the port is kept even when it uses the wrong driver variant, and nothing says so<br>
Low. **Fixed**. [crates/rongta-driver/src/queues.rs:40](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/queues.rs#L40)
<details><summary>What could happen</summary>

A 58 mm printer without a serial on USB001 is replaced in the same socket by an 80 mm unit with the same USB ID. Windows keeps the instance and the port. Install adds the 80 mm driver, then keeps the old queue, which still uses "Rongta Receipt 58mm", and reports success. Receipts stay 384 dots wide. The same happens to anyone who already has an 80 mm queue for a 58 mm printer once model matching is corrected.

</details>

**`driver-gpd-6`** Code page, Font, Chinese mode and White on black are offered as Windows print settings but cannot change a normal Windows job, because the GPD prints everything as raster<br>
Low. **Open**, see [above](#open). [crates/rongta-driver/src/gpd.rs:446](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/gpd.rs#L446)
<details><summary>What could happen</summary>

A user sets "White on black: On" or "Font B" in Printing preferences or on the Windows queue settings tab and prints from any normal application. The receipt looks the same. The save and the read-back both succeed, so the program reports that the setting took effect.

</details>

**`driver-gpd-7`** The Left margin queue setting cuts off the right side of full-width pages, because the raster keeps its full width when the margin moves it<br>
Low. **Fixed**. [crates/rongta-settings/src/lib.rs:808](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L808)
<details><summary>What could happen</summary>

On an 80 mm queue a user sets Left margin to 80 dots to move the receipt to the right. The job sends GS W 576 and GS L 80, but UniDrv still renders a 576-dot page. The rightmost 80 dots (10 mm) fall outside the print area, so prices in the right-hand column disappear. At the maximum of 248 dots, 43% of the page is lost.

</details>

**`driver-gpd-8`** The serial number explanation still recommends setting IgnoreHWSerNum after it has been set, is printed twice by the CLI, and gives GUI users advice the GUI cannot carry out<br>
Low. **Fixed**. [crates/rongta-driver/src/serials.rs:154](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/serials.rs#L154)
<details><summary>What could happen</summary>

A user sets the flag, replugs the printers and runs install again as told. All instances are now socket-based, so check\_serials reports NoSerial for each printer. The CLI prints "reports no serial number Windows uses ... To make this the rule ... Windows can be told to ignore the serial number", then "already set", and the whole paragraph appears again as a warning in the final report. This repeats on every later install. In the GUI the same paragraph appears, but the GUI has no control for the flag and does not name the command that sets it.

</details>

**`driver-gpd-9`** The Buzzer options send durations of 50 and 120 in ESC B, while the vendor driver sends 1, so "Short beep" may be long or be ignored<br>
Low. **Open**, see [above](#open). [crates/rongta-settings/src/lib.rs:1965](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1965)
<details><summary>What could happen</summary>

A user picks "Short beep" for the queue. At the end of each job the driver sends 1B 42 01 32 (one beep, t = 50). "Long beep" sends 1B 42 03 78 (three beeps, t = 120). If the firmware counts t in 50 ms steps, as printers with this command commonly do, that is 2.5 s for the short beep and 3 x 6 s for the long one. If it limits t to 1-9, the command may be ignored.

</details>

**`driver-gpd-10`** When the stored USB ID list is ignored because its registry key is not trusted, the tools behave as if the list were empty and advise adding the ID again<br>
Nit. **Fixed**. [crates/rongta-driver/src/usb_opt_in.rs:17](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/usb_opt_in.rs#L17)
<details><summary>What could happen</summary>

An administrator allowed 0FE6:8800 earlier. Later another program or a policy changes the owner or permissions of HKLM\\SOFTWARE\\wrongta. The printer disappears from the GUI and the CLI. `usb-ids list` shows only the built-in ID, and install says "allow it with wrongta-tool usb-ids add". Following that advice fails with an untrusted-store error, and until then nothing says that the list exists but was rejected.

</details>

**`driver-gpd-11`** The identification receipt drops non-ASCII letters from the queue name and prints "Serial: none" for RP332 printers that do have a USB serial number<br>
Nit. **Fixed**. [crates/rongta-driver/src/serials.rs:207](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/serials.rs#L207)
<details><summary>What could happen</summary>

A shop renames its queues to Chinese or accented names and runs `wrongta-tool identify`. A fully Chinese name prints as an empty "Queue:" line and "Küche" prints as "Kche", so receipts from two queues can be told apart only by the port line. On the RP332s used for testing the 1284 ID has no SN field, so the receipt says "Serial: none" although the USB instance line above it holds the serial.

</details>

**`driver-gpd-12`** The RP76III table entry can never be selected because the RP76 alias matches first<br>
Nit. **Fixed**. [crates/rongta-driver/src/models.rs:57](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/models.rs#L57)
<details><summary>What could happen</summary>

find\_model("RP76III") and find\_model("RP76 III") both return the RP76 entry. Today both entries have the same width and dpi, so the driver choice does not change. If a maintainer gives RP76III its own values, the change will have no effect.

</details>

### Fuzzing of parsers

10 findings.

**`parser-fuzz-sanitizer-0`** Two handled printers of different USB models with the same USB serial get the same identity, port name and profile file, and App::refresh then silently moves the selection to the other printer<br>
Medium. **Fixed**. [crates/rongta-usb/src/lib.rs:303](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/lib.rs#L303)
<details><summary>What could happen</summary>

An RP332 (0FE6:811E) and a second printer whose known ID an administrator allowed (e.g. 0DD4:0285) are connected. Both carry the USB serial 00000001, so Windows uses `00000001` as the instance segment for both (instance IDs are unique only per VID/PID). Neither reports a 1284 serial, or both report the same one and fall back to Instance. Both become `RongtaUSB PORT:ID-00000001`. The user selects the second printer in the GUI and any refresh runs: the selection jumps to the first one, so later prints, drawer kicks and persistent setting writes go to the wrong printer. By reading: both also share one settings file; `--port` and `--id` match both and answer 'select one by its USB instance' with two identical ids; `ports` lists only one of them; `install` skips both. Precondition: enumeration returns only handled IDs (windows.rs:399), so an administrator must have opted in at least one extra ID.

</details>

**`parser-fuzz-sanitizer-1`** parse\_hex joins single digits across separators, so "1B 4 1" is sent as 1B 41 instead of being refused<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:1096](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1096)
<details><summary>What could happen</summary>

A user types `wrongta-tool send --hex "1D 56 4 2 0 1"` or uses the GUI's 'Send hex' with single-digit bytes, as many ESC/POS manuals print them. The total digit count is even, so there is no error and different raw bytes go to the printer. An odd total is refused, so the outcome depends on how many short bytes were typed.

</details>

**`parser-fuzz-sanitizer-2`** The Print Schema XML parser has no limit on attributes, namespace declarations or namespace URI length, giving quadratic time and very large memory use well inside its 4 MB / 200,000 element limits<br>
Nit. **Fixed**. [crates/rongta-app/src/queue.rs:108](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/queue.rs#L108)
<details><summary>What could happen</summary>

A driver or filter returns a PrintCapabilities document with one long xmlns URI and many small elements, or one element with tens of thousands of attributes. The caller hangs, or the process aborts on allocation failure instead of returning the intended parse error. The document comes from the local print driver, not from a remote party, so this is hardening of limits that are already meant to bound the input.

</details>

**`parser-fuzz-sanitizer-3`** FILE\_WRITE\_RIGHTS leaves out FILE\_WRITE\_ATTRIBUTES, which is enough on its own to turn an empty folder into a junction<br>
Nit. **Open**, see [above](#open). [crates/rongta-usb/src/trust.rs:37](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/trust.rs#L37)
<details><summary>What could happen</summary>

An administrator-owned, empty folder has an ACE granting a non-administrator only FILE\_WRITE\_ATTRIBUTES (icacls 'WA'). The trust check accepts it as writable only by administrators, yet that account may set a mount-point reparse point on it after the check. This needs an unusual ACL: the common Modify and Write grants include FILE\_WRITE\_DATA and are already refused. secure\_fs.rs also refuses paths that are reparse points when it opens them, which narrows this to a change after the check.

</details>

**`parser-fuzz-sanitizer-4`** One element with a `name` attribute that is not a resolvable QName makes the whole print ticket or capabilities document fail, even when the element is irrelevant<br>
Nit. **Fixed**. [crates/rongta-app/src/queue.rs:218](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/queue.rs#L218)
<details><summary>What could happen</summary>

A PrintTicket holds a valid JobBuzzer selection plus a private element such as `<other name="some free text: here"/>` or `<other name=""/>`. XML allows both. parse\_ticket returns an error, so all queue settings become unreadable for that queue. No driver producing this is known; the queues tested on hardware work.

</details>

**`parser-fuzz-sanitizer-5`** queue-settings requires the queue name in exact case while identify accepts any case, and the refusal wrongly says the queue is not a Rongta queue<br>
Nit. **Fixed**. [crates/rongta-tool/src/main.rs:1462](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1462)
<details><summary>What could happen</summary>

The queue is `BackCounter`. `wrongta-tool identify backcounter` works. `wrongta-tool queue-settings backcounter` fails with 'backcounter is not a Rongta print queue'. Windows compares printer names without regard to case, so the user is told something false about their own queue.

</details>

**`parser-fuzz-sanitizer-6`** pe\_file\_version gives up when the first VS\_VERSION\_INFO string in a file is not the version resource<br>
Nit. **Fixed**. [crates/rongta-driver/src/driver_files.rs:326](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/driver_files.rs#L326)
<details><summary>What could happen</summary>

A UniDrv DLL that contains the UTF-16 text VS\_VERSION\_INFO in its data before the resource section is reported as 'unknown version', which ranks lowest in pick\_highest\_version, so an older copy would be preferred. No real file showed this.

</details>

**`parser-fuzz-sanitizer-7`** find\_model never returns RP76III, because the RP76 alias matches it first<br>
Nit. **Fixed**. [crates/rongta-driver/src/models.rs:97](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/models.rs#L97)
<details><summary>What could happen</summary>

A printer reporting model `RP76III` is identified as RP76. Harmless today, because both entries are 76 mm at 203 dpi and select the same driver variant; it becomes a wrong driver as soon as either entry changes.

</details>

**`parser-fuzz-sanitizer-8`** queue\_name's doc says two printers never get the same base name, but names whose identity shares the first characters up to the 64-character cut are equal<br>
Nit. **Fixed**. [crates/rongta-driver/src/models.rs:211](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/models.rs#L211)
<details><summary>What could happen</summary>

Two printers whose instance tokens agree in their first \~61 characters, or differ only in `&`/`~` versus `_`, get the same base queue name. unique\_queue\_name then adds ` (2)`, so nothing breaks, but which printer gets the suffix depends on order.

</details>

**`parser-fuzz-sanitizer-9`** printable\_name passes bidirectional and line-separator characters through, although its output is described as safe for a log line<br>
Nit. **Fixed**. [crates/rongta-monreg/src/legacy.rs:98](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-monreg/src/legacy.rs#L98)
<details><summary>What could happen</summary>

A leftover registry key name containing U+202E or U+2028 is written raw into an uninstall message, so the shown name can appear reversed or split across lines. The names come from an HKLM key, so this is cosmetic.

</details>

### Installation

23 findings.

**`driver-install-0`** `uninstall` reports a queue as removed when Windows only marked it pending deletion, and the next `install` then keeps that dying queue instead of creating a new one<br>
Medium. **Fixed**. [crates/rongta-driver/src/install.rs:2759](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2759)
<details><summary>What could happen</summary>

The RP332 is out of paper or switched off with one receipt stuck in the queue, which is a typical reason to reinstall. `wrongta-tool uninstall` (or the GUI's 'Remove all Rongta queues') prints 'removed queue Rongta 80Series2 (...)' and exits 0, but the queue is still listed with PRINTER\_STATUS\_PENDING\_DELETION. `wrongta-tool install` then finds it on USB001, plan\_usb\_queue returns Keep, and install prints 'queue: ...' and exits 0. That queue accepts no new jobs and disappears once the stuck job is gone, so the PC has no usable queue after two commands that reported success. Second path: if the queue is paused and holds jobs, DeletePrinter fails with ERROR\_ACCESS\_DENIED, so an administrator in an elevated prompt gets only 'DeletePrinter(X) failed: Access is denied'.

</details>

**`driver-install-1`** When a shared UniDrv file was replaced by another vendor (or one file read fails), the installer tells the user to delete all Rongta queues and the driver, which cannot fix the problem and leaves the PC with no queues<br>
Medium. **Fixed**. [crates/rongta-driver/src/install.rs:2198](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2198)
<details><summary>What could happen</summary>

Wrongta works. Another vendor's installer then overwrites spool\\drivers\\x64\\3\\UNIRES.DLL with its own signed copy (install.rs's header documents that AddPrinterDriverEx with APD\_COPY\_NEW\_FILES does this kind of thing). The user runs `install` to add a second printer and gets 'UNIRES.DLL lacks a valid Microsoft signature. Windows requires removal of all queues that use this driver before the driver can be removed. Note their names ... Then remove the driver ... The next installation creates new queues'. The user deletes the working queues and the driver and retries. The foreign UNIRES.DLL is still in the folder because the other vendor's driver uses it, so the install is refused again, now with no queues left. A single failed read (for example a sharing violation while another program has the file open) gives the same destructive advice.

</details>

**`driver-install-2`** A leftover WRONGTA\_\*.GPD from an interrupted or failed run, or from a driver removed without its files, blocks every later version of the installer, and the message does not say how to get past it<br>
Low. **Fixed**. [crates/rongta-driver/src/driver_files.rs:299](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/driver_files.rs#L299)
<details><summary>What could happen</summary>

(a) 0.4.0 is ended by End task, power loss or console close after create\_new\_file wrote spool\\drivers\\x64\\WRONGTA\_80\_203.GPD, or remove\_written failed with a sharing violation, which is only a warning on a successful install. The next release changes the GPD, and its install stops for good with '...WRONGTA\_80\_203.GPD already exists and differs from the file this installer writes. It was left alone and no driver was added'. (b) The old driver's registration is deleted with an API or tool that does not delete files. 3\\WRONGTA\_80\_203.GPD stays, and the new version refuses with 'The add could replace a shared file other drivers use', although only this project uses that name. Print Management no longer lists a driver to remove, so there is nothing left to follow. (c) A half-written UNIDRV.DLL from a power loss on a PC with no version-3 copy is reported as 'another vendor's copy holds this name'.

</details>

**`driver-install-3`** The check after AddPrinterDriver never verifies our own GPD or INI or the registration's paths, so install can report a driver as installed that the next run rejects<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:1503](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L1503)
<details><summary>What could happen</summary>

AddPrinterDriverW succeeds, but the version-3 folder ends up without WRONGTA\_80\_203.GPD, or with other bytes, or the registration has an unexpected data file or a missing dependent. add\_and\_check finds no problem, deletes the backup and reports 'driver: Rongta Receipt 80mm'. Queue creation then fails with an unrelated error, or creates a queue without its features. The next `install` says 'WRONGTA\_80\_203.GPD is missing' and tells the user to delete the driver and all its queues. The first run could have rolled the driver back itself.

</details>

**`driver-install-4`** Restoring shared driver files gives up at once when a running service depends on the Print Spooler<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:1605](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L1605)
<details><summary>What could happen</summary>

An add damages a shared version-3 file that is in use, so the installer has to stop the spooler to restore it. The Fax service, or any vendor service that declares a dependency on Spooler, is running. ControlService(STOP) fails with ERROR\_DEPENDENT\_SERVICES\_RUNNING (1051), nothing is restored, and every UniDrv printer on the PC keeps the wrong file. The user gets 'RESTORE FAILED ... copy it back by hand', and `net stop spooler` would first ask about the dependent service too, which the message does not mention.

</details>

**`driver-install-5`** Restoring files in use assumes only the spooler service holds them: there is no retry after SERVICE\_STOPPED and no rename-aside, so the restore fails while any process still maps the DLL<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:1680](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L1680)
<details><summary>What could happen</summary>

The add replaced 3\\UNIDRVUI.DLL. Printer driver DLLs are also loaded by applications that print or show printing preferences and by splwow64/PrintIsolationHost, so stopping the spooler does not release them. Even for spoolsv.exe, the restore runs the instant the SCM reports STOPPED, when the process may still be exiting with the DLL mapped. restore\_one gets ERROR\_SHARING\_VIOLATION once and the installer reports 'RESTORE FAILED', leaving the shared UniDrv file wrong for every UniDrv printer, after interrupting printing on the whole PC for nothing.

</details>

**`driver-install-6`** with\_stopped discards the result of the restore when the spooler fails to restart, so the report blames files that were restored and hides files that were not<br>
Low. **Fixed**. [crates/rongta-driver/src/spooler.rs:88](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/spooler.rs#L88)
<details><summary>What could happen</summary>

All in-use files are restored correctly, but the Print Spooler does not come back. The user reads 'RESTORE FAILED: UNIDRV.DLL (in use; restoring with the spooler stopped failed: Restarting the Print Spooler failed ...). The original copy is kept in ...; copy it back by hand'. That is false for the files and buries the real problem, which is that printing is stopped on the PC. In the opposite case, where a file failed and the restart failed, the file's own error is lost.

</details>

**`driver-install-8`** restore\_one truncates the shared driver DLL in place before writing it, so an interruption or write error leaves a cut-off UNIDRV.DLL for every UniDrv printer<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:1576](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L1576)
<details><summary>What could happen</summary>

During recovery the installer opens 3\\UNIDRV.DLL, calls set\_len(0) and starts writing. The PC loses power, the process is ended, or the write fails because the disk is full. The shared file is now empty or partial, which is worse than the version it was replacing, and all UniDrv printers stop working. After a kill or power loss there is not even a message pointing to the backup folder.

</details>

**`driver-install-11`** One wrong-architecture or unreadable UniDrv candidate outside the version-3 folder blocks the install even when a verified Microsoft copy was already found<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:1196](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L1196)
<details><summary>What could happen</summary>

A vendor tool left a 32-bit or damaged UNIRES.DLL in C:\\Windows\\System32. The version-3 folder and the driver store both hold good Microsoft copies. `install` stops with 'candidate C:\\Windows\\System32\\UNIRES.DLL: it is built for x86, but Windows is x64' and adds no driver, although that file would never have been used.

</details>

**`driver-install-12`** Neither installer checks for elevation first, so an unelevated run asks questions, tries every step and ends in unrelated 'Access is denied' messages<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:2815](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2815)
<details><summary>What could happen</summary>

A user starts wrongta-gui.exe normally and clicks 'Install driver + create queues', or runs `wrongta-tool install` in an ordinary prompt. Windows never asks for elevation because the programs have no manifest. The CLI can first ask the IgnoreHWSerNum question or offer queue moves that must fail. The output is a list such as 'cannot create C:\\Program Files\\Wrongta: Access is denied. (os error 5)' plus 'The driver step failed after the installer copied the program files to C:\\Program Files\\Wrongta', which is not true in that case. Nothing says 'run as administrator'.

</details>

**`driver-install-14`** One unreadable file after a successful driver add rolls back the driver and rewrites every backed-up shared file<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:1772](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L1772)
<details><summary>What could happen</summary>

AddPrinterDriverW succeeded and changed nothing shared. While the installer reads the files back, one of them (say the GPD) is briefly open for writing or deletion by a security product, so open\_existing with FILE\_SHARE\_READ fails with a sharing violation. named\_hashes returns Err for the whole list, the good driver is deleted, and every saved file, including UNIDRV.DLL, is truncated and rewritten, with the spooler stopped if any of them is in use.

</details>

**`driver-install-15`** When a later driver variant fails, the drivers already added and their warnings are dropped from the report<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:2374](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2374)
<details><summary>What could happen</summary>

No printer is connected, so all four variants are installed. The 58 mm driver is added with the warning that a staged file could not be deleted, then the 76 mm add fails. The report shows only the 76 mm error and 'A driver that this run added before the failure stays installed', without naming the 58 mm driver or its cleanup warning. The unmentioned leftover file can then block a later upgrade.

</details>

**`driver-install-17`** install keeps an existing Rongta queue on the printer's port even if it uses the wrong paper-width driver, without saying so<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:2481](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2481)
<details><summary>What could happen</summary>

USB001 has a queue with 'Rongta Receipt 80mm'. An administrator has allowed a second model, and Windows gives USB001 to a 58 mm printer. `install` adds 'Rongta Receipt 58mm', then reports only 'The installer kept queue ... because it already prints to USB001'. Jobs are rendered 576 dots wide for a 384-dot head and are cut off or wrapped, while install reports success.

</details>

**`driver-install-18`** create\_queue trusts the USB port from an old printer list, so the GUI can report success for a queue on a port that no longer has that printer<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:2468](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2468)
<details><summary>What could happen</summary>

The user presses Refresh with the printer on USB001, moves it to another socket where Windows assigns USB004, then clicks 'Install driver + create queues' without refreshing. The installer creates the queue on USB001 and the GUI shows 'Windows printers installed (1 queue(s))'. Jobs go to a port with no printer, and another run after Refresh creates a second queue. list\_unmatched\_usb\_queues runs before queues are created, so it does not warn.

</details>

**`driver-install-20`** None of the elevated installer's Windows code (install.rs, secure\_fs.rs, interrupt.rs) has a test, although CI already has an elevated Windows runner<br>
Low. **Fixed**. [crates/rongta-driver/src/secure_fs.rs:590](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/secure_fs.rs#L590)
<details><summary>What could happen</summary>

A change to the owner and DACL check, link refusal, the in-use replace path, the backup folder's DACL or the restore code compiles and passes CI even if it accepts a user-writable folder or loses a file. The missing data access in open\_source\_dir has gone unnoticed for this reason.

</details>

**`driver-install-x0`** When a shared staged file cannot be deleted after one driver variant, the next variant of the same run fails with 'cannot create ... file exists'<br>
Nit. **Fixed**. [crates/rongta-driver/src/install.rs:2354](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2354)
<details><summary>What could happen</summary>

No printer is connected, so all four variants are installed, and the version-3 folder had no UniDrv files, so UNIDRV.DLL is staged with CopyIn. After the 58 mm driver was added, another program briefly holds spool\\drivers\\x64\\UNIDRV.DLL without delete sharing. remove\_written fails, which is only a warning for that variant. The 76 mm variant then plans CopyIn for the same name again, create\_new\_file fails because the file exists, and the whole driver step stops before queue setup. The earlier warning that explains it is dropped (finding 15).

</details>

**`driver-install-7`** The rollback can delete version-3 files that existed before the run and neither restores nor reports them<br>
Nit. **Fixed**. [crates/rongta-driver/src/install.rs:1805](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L1805)
<details><summary>What could happen</summary>

The version-3 folder already holds Microsoft's UNIDRV/UNIDRVUI/UNIRES/STDNAMES, but no registered driver uses them any more (their last driver was removed without its files). Our add succeeds and leaves them unchanged, then the check finds a problem, for example a language monitor or datatype. delete\_driver calls DeletePrinterDriverEx with DPD\_DELETE\_UNUSED\_FILES, and because our driver was the only one naming those files, Windows deletes them. The restore list was computed before this delete, so it is empty and nothing is put back or mentioned. The same applies to a WRONGTA\_ file that was there before.

</details>

**`driver-install-10`** The folder handle that is meant to pin the release folder does not stop it being renamed or replaced, because it is opened without data access<br>
Nit. **Fixed**. [crates/rongta-driver/src/secure_fs.rs:543](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/secure_fs.rs#L543)
<details><summary>What could happen</summary>

The release folder is owned by Administrators but sits inside a folder the user controls, which is what the installer's own `icacls /setowner` hint produces for a folder in Downloads. While the elevated installer runs, an unelevated program of that user can rename the checked folder and put another one in its place, although the comment says it 'cannot be renamed, deleted or replaced while it is open'. Impact is limited because each file is checked again through its own handle, so the substitute would have to hold administrator-owned files, for example an older Wrongta copy.

</details>

**`driver-install-13`** `install --check-only` can say PASS for a system on which install refuses, and never checks the program files that install copies first<br>
Nit. **Fixed**. [crates/rongta-driver/src/driver_files.rs:653](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/driver_files.rs#L653)
<details><summary>What could happen</summary>

(a) A check is skipped for lack of rights: check-only prints 'CHECK-ONLY RESULT: PASS' and exits 0, while install refuses the same plan. (b) The release was unpacked by the user into Downloads: check-only passes, and install then fails for all three program files with '... is owned by S-1-5-21-..., not by the administrators'. The option's help text says it will 'Run every check the install makes before it changes anything'.

</details>

**`driver-install-16`** Two installers can run at the same time and delete each other's staged files or create duplicate queues<br>
Nit. **Fixed**. [crates/rongta-driver/src/install.rs:2815](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2815)
<details><summary>What could happen</summary>

The GUI install is running and the user also runs `wrongta-tool install`, or a deployment script does. Process B finds UNIRES.DLL and the GPD that A just staged and plans UseInPlace, since the bytes are identical. A finishes and remove\_written deletes them because the hash matches what A wrote, so B's add fails with 'cannot check ...'. If the drivers are already present, both processes list the queues, both see none on USB001 and both call AddPrinterW, giving 'X' and 'X (2)' or a name error.

</details>

**`driver-install-19`** print\_raw prints a partial document after a failure and can report 'The operation completed successfully (error 0)'<br>
Nit. **Fixed**. [crates/rongta-driver/src/install.rs:2575](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2575)
<details><summary>What could happen</summary>

While sending an identification receipt, WritePrinter succeeds but accepts fewer bytes than given, for example because the spool disk is nearly full. The code calls EndDocPrinter, which submits the truncated ESC/POS data for printing, and builds its error from GetLastError after calls that all succeeded, so the user can see 'WritePrinter(X) failed: The operation completed successfully'. A failure in StartPagePrinter or EndPagePrinter is also reported as WritePrinter.

</details>

**`driver-install-21`** pe\_file\_version stops at the first 'VS\_VERSION\_INFO' text in the file, so a DLL that contains the string earlier is ranked as having no version<br>
Nit. **Fixed**. [crates/rongta-driver/src/driver_files.rs:320](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/driver_files.rs#L320)
<details><summary>What could happen</summary>

The version-3 folder has no UniDrv copy and the newest Microsoft DLL in the driver store contains the UTF-16 string VS\_VERSION\_INFO in its data before the resource section. Its version is read as unknown, ranks lowest, and an older copy is installed as the shared version-3 file. No current UniDrv file is known to contain such a string.

</details>

**`driver-install-22`** When a file in use was renamed aside but could not be scheduled for deletion, the error hides that and names a path that no longer exists<br>
Nit. **Fixed**. [crates/rongta-driver/src/secure_fs.rs:956](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/secure_fs.rs#L956)
<details><summary>What could happen</summary>

`monitor uninstall` finds rongta\_mon.dll loaded, renames it to System32\\rongta\_mon.dll.\<pid\>-\<ns\>.old, and then MoveFileEx(DELAY\_UNTIL\_REBOOT) fails. The message says 'C:\\Windows\\System32\\rongta\_mon.dll is in use and cannot be deleted or scheduled for deletion'. The user looks for that file, it is gone, and the .old file stays in System32 without being mentioned.

</details>

### Interrupted and failing operations

14 findings.

**`stateful-fault-injection-0`** When a queue save cannot be read back, its result is shown nowhere on the page, the unsaved choices can no longer be saved, and Refresh does not repair the tab<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:3670](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3670)
<details><summary>What could happen</summary>

The queue 'Till' is renamed in Windows (or deleted, or the Print Spooler stops) while the GUI shows it. The user changes Paper Cut and Buzzer and clicks 'Save for me'. The write and the read-back both fail. The tab then shows only 'Cannot read the settings: ...' and a Reload button. 'Saving the settings of Till failed: ...' appears in no status line, banner or toast, only on the Activity page. The two edits are still held (closing or switching treats them as unsaved), but the Save and Discard buttons are gone. Refresh does not help, because a panel with edits is never treated as stale. The only control left, Reload, drops the edits without asking. In the other variant the write succeeds and only the read-back fails: 'Saved, but reading Till back failed' is hidden too, so the user believes nothing was saved. For 'Save for every user' the long PowerShell hint from queue\_tool\_error is lost in the same way.

</details>

**`stateful-fault-injection-x0`** After one failed read of the Windows queues or their settings, Refresh never clears the error from the Dashboard or the queue settings tab, although the queues are readable again<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2066](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2066)
<details><summary>What could happen</summary>

The Print Spooler is stopped (or a single read fails) when the GUI first reads the queue. The spooler is started again and the user presses Refresh, as often as they like, with no unsaved edits. The printer list on the left now shows the queue names, but the Dashboard still shows the old 'RPC server is unavailable' error under 'Windows queue settings' and has no button to read again. The only ways out are Retry or Reload on the Windows queue settings tab, or selecting another printer.

</details>

**`stateful-fault-injection-2`** Parallel `settings set` runs lose one of the two changes although both report success<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:723](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L723)
<details><summary>What could happen</summary>

A setup script starts `settings set density 3` and `settings set logo_slot 5` for the same printer in parallel. Each process reads the whole profile, changes one value and writes everything back. One change disappears, yet both commands print the new value and exit 0. The property page (save\_port\_setting) and the GUI use the same unlocked read-modify-write. Replacing the file atomically does not fix this, because the loss happens between the read and the write.

</details>

**`stateful-fault-injection-3`** Connecting a second printer with the same serial silently replaces the first printer's saved settings with defaults, says the first is 'no longer connected', and makes unsaved edits unsavable<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:474](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L474)
<details><summary>What could happen</summary>

One RP332 with a non-unique serial is in use and its profile is saved under SN-A1. A second unit that reports the same serial is plugged in and the user presses Refresh. Both printers now get ID-\<instance\> names. The first printer is still connected in the same socket, but the GUI logs 'RongtaUSB PORT:SN-A1 is no longer connected', selects printer 1 under its new name and shows built-in defaults. There is no toast or banner, and nothing says that a profile for it still exists. If the user now saves, those edits belong to the ID name and vanish again when the twin is unplugged. If there were unsaved edits, nothing stays selected and Save fails, so the edits cannot be stored although the printer never left. The same change of name happens when one 1284 ID query fails, as the design document describes. The known finding about logo copies covers only logos/, not the profile.

</details>

**`stateful-fault-injection-5`** After an interrupted logo upload, the instruction to switch the printer off and on disappears with the next error, typically the refused second attempt<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:1725](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L1725)
<details><summary>What could happen</summary>

An upload breaks off in the middle. The banner says to switch the printer off and on before anything is printed, because it may still be waiting for image data. The user clicks Upload again. The printer does not answer the status request, so the attempt is refused before sending. The banner now reads 'The logo upload failed, and the printer's stored logos are unchanged by this attempt ...' and the safety instruction is gone. The page keeps only 'A previous logo operation did not finish or was not confirmed, so the printer's contents are unknown', which does not mention the power cycle. The next test page can be swallowed as logo data. Any other error, such as a failed Refresh, removes the instruction in the same way.

</details>

**`stateful-fault-injection-7`** At start-up the GUI says 'No USB printer found' and 'Connect a Rongta USB printer and press Refresh' while the first search is still running<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2513](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2513)
<details><summary>What could happen</summary>

The window opens while the first enumeration is still running. An unresponsive printer adds about 3 s, and the USB list is held back until the spooler has also listed its queues. During that time the list says 'No USB printer found', the Dashboard asks the user to connect a printer and press Refresh (which is greyed out), and the Settings page shows editable defaults. An edit made there in that time marks the profile as changed, so when the printers arrive none is selected and the edit cannot be saved (the known trap for unsaved edits, here reachable without unplugging anything).

</details>

**`stateful-fault-injection-1`** Two profile writes at the same time can leave a file that mixes both profiles, loads without any warning, and is reported as success by both commands<br>
Nit. **Fixed**. [crates/rongta-app/src/user_files.rs:70](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/user_files.rs#L70)
<details><summary>What could happen</summary>

This is a new consequence of the known in-place truncation. Two programs save the same printer's profile at once, for example two `wrongta-tool settings import` runs from a deployment script, or an import while the GUI saves. Both truncate the file and both write from offset 0. If the longer text is written first and the shorter one second, the tail of the longer file stays behind the shorter one. The leftover lines repeat a key, and the lenient reader takes the last one without a word. The stored profile then has the network name of file A and the logo slot of file B. The tail can also be a fragment of the other file's Wi-Fi key.

</details>

**`stateful-fault-injection-4`** A leftover .\_old or .\_new logo folder that cannot be deleted blocks loading, saving and clearing the saved logos, although the current set is complete<br>
Nit. **Fixed**. [crates/rongta-gui/src/stored_logos.rs:284](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/stored_logos.rs#L284)
<details><summary>What could happen</summary>

After an upload, Store::replace deliberately ignores a failed deletion of `<printer>._old` ('the next open can retry cleanup if a file is busy'). But the next open turns the same busy file into a hard error. While an antivirus scan, backup or viewer holds a file in that leftover folder, or its permissions prevent deletion, the Stored logos page says 'Wrongta could not load the saved logos' and shows an empty list. A new upload then reaches the printer but its copies cannot be saved, and 'Clear all logos' cannot remove the copies. A folder that is readable but not writable has the same effect, because the lock file must be opened for writing just to load.

</details>

**`stateful-fault-injection-6`** Saved logo copies are read once per printer and session, so a second window shows an empty or old list, Refresh does not update it, and an upload from there drops the newer logos<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:1693](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L1693)
<details><summary>What could happen</summary>

The GUI can run more than once; 'Open full tool' on the property page and `wrongta-tool gui` each start another window. Both windows have opened the Logo page. Window 1 uploads five logos. Window 2 still says 'The list has 0 logos. Add at least 1 logo before uploading.', also after Refresh. The user adds one image in window 2 and uploads it. The printer now holds only that logo and the five saved copies are deleted. The confirmation warns about logos 'stored by other programs', but not that this PC holds a newer list that is not being shown.

</details>

**`stateful-fault-injection-8`** With the edited printer disconnected, the 'Unsaved changes' dialog tells the user to save the queue settings with a button that is not there<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:2620](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2620)
<details><summary>What could happen</summary>

The user changes Windows queue settings of printer A, A is switched off, and Refresh runs. The edits are kept and nothing is selected. The user clicks printer B. The dialog says 'To keep them, press Cancel and save them with the Save button at the bottom of the Windows queue settings tab.' After Cancel that tab shows only 'No printer is selected', without a Save or Discard button. Following the instruction is impossible, and nothing says that A has to be switched on and refreshed first.

</details>

**`stateful-fault-injection-9`** No test covers operation sequences, late job results or faults, and the GUI's queue reads and writes cannot be replaced in host tests<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:834](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L834)
<details><summary>What could happen</summary>

The hidden save result, the undeletable logo leftover and the lost power-cycle text all sit between features that each have single-scenario tests. The next change to refresh, selection or job handling can add such an error unnoticed. The queue tab's save and read-back paths cannot be driven on the host at all: write\_queue\_for\_me, write\_queue\_for\_everyone, read\_queue\_view and list\_rongta\_queue\_infos are free functions that always fail outside Windows.

</details>

**`stateful-fault-injection-10`** 'Discard changes' stays active while the queue save is running and suggests that the save was cancelled<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:3823](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3823)
<details><summary>What could happen</summary>

The user clicks 'Save for every user', the administrator prompt appears, and the user changes their mind and clicks 'Discard changes' in the window. The edits disappear and the old values are shown, but the running save continues and changes the queue for every user. All other controls that edit or reload the queue are disabled during the save.

</details>

**`stateful-fault-injection-11`** If the program ends between the two renames of a logo save, the next start restores the older set and deletes the newer complete one that the printer already holds<br>
Nit. **Open**, see [above](#open). [crates/rongta-gui/src/stored_logos.rs:286](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/stored_logos.rs#L286)
<details><summary>What could happen</summary>

The copies are saved after the printer has accepted the upload. The process is killed, or the PC loses power, after `current -> ._old` and before `._new -> current`. In exactly this state .\_new is complete, because replace() renames only after every file was written and synced. Recovery still restores .\_old and removes .\_new, so the list shows the previous logos, labelled as saved after an earlier upload, while the printer holds the new ones.

</details>

**`stateful-fault-injection-12`** Temporary profile files left by a killed property page save are never removed and keep a plain-text copy of the whole profile<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:1331](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1331)
<details><summary>What could happen</summary>

The process that hosts the printer's property page is ended or crashes while a setting is being saved. `<profile>.ini.tmp-<pid>` stays in %APPDATA%\\Wrongta. Every such event leaves another file, because the name contains the process id and no code looks for old ones. The file can hold the full profile including the Wi-Fi key, and `settings reset` or clearing the key does not touch it. The already recorded finding covers only a failed write, not a killed process.

</details>

### Print jobs on a simulated printer

21 findings.

**`virtual-printer-jobs-1`** Any nonzero queue "Left margin" cuts off the right edge of every full-width Windows page<br>
Medium. **Open**, see [above](#open). [crates/rongta-driver/src/gpd.rs:358](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/gpd.rs#L358)
<details><summary>What could happen</summary>

On the 80 mm queue the user sets Left margin to 64 dots to shift receipts right. Windows still renders a 576-dot page, but the printer now has 576-64 = 512 dots available. The last 64 dots (8 mm) of every row, typically the price column, are dropped without a message. At 248 dots, 43 percent of the page is lost.

</details>

**`virtual-printer-jobs-5`** By default every Windows job leaves the printer in Chinese character mode, which garbles accented text in later raw jobs<br>
Medium. **Open**, see [above](#open). [crates/rongta-settings/src/lib.rs:697](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L697)
<details><summary>What could happen</summary>

A Western shop prints a Windows document with default queue settings. Then its till program sends raw text with accented letters in PC437 or PC858 and no ESC &#64; of its own. The printer still has `FS &` active, so a byte of 0x80 or above and the byte after it can be read as one Chinese character: letters vanish and a wrong glyph prints.

</details>

**`virtual-printer-jobs-0`** Code page 17 is labelled "PC866 (Cyrillic \#2)" but Rongta's table maps it to WPC1253 (Greek); PC866 is page 7, which is not offered<br>
Low. **Open**, see [above](#open). [crates/rongta-settings/src/lib.rs:378](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L378)
<details><summary>What could happen</summary>

A user with a Russian raw-text application picks "PC866 (Cyrillic \#2)" in the queue's Code page option, or runs `settings set code_page 17 --apply`. The printer receives `1B 74 11` and selects Greek, so Cyrillic text prints as Greek letters. No choice in the list selects CP866.

</details>

**`virtual-printer-jobs-2`** The Buzzer option sends beep times of 50 and 120, but Rongta documents only 1 to 9<br>
Low. **Open**, see [above](#open). [crates/rongta-settings/src/lib.rs:1969](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1969)
<details><summary>What could happen</summary>

The user sets the queue's Buzzer to "Short beep" or "Long beep". Each job ends with `1B 42 01 32` or `1B 42 03 78`. Out of range, the printer may ignore the command. If it accepts it at the documented 50 ms per unit, "Short beep" lasts 2.5 s and "Long beep" sounds three times for 6 s after every receipt.

</details>

**`virtual-printer-jobs-3`** "Print logo" with 58 mm or 76 mm paper selected on an 80 mm printer places the image partly off the paper<br>
Low. **Fixed**. [crates/rongta-gui/src/logo.rs:106](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/logo.rs#L106)
<details><summary>What could happen</summary>

An 80 mm printer has a 58 mm roll and paper\_width is 58, already sent with "Send now". The user clicks Print logo. The image is scaled to 384 dots, but the stream starts with ESC &#64;, which resets the print width to 576, and then centres. The logo lands on dots 96 to 480 while the paper covers 384 dots, so the right quarter prints on the bare roller.

</details>

**`virtual-printer-jobs-4`** Five queue options (Code page, Font, Chinese mode, Alignment, White on black) never change a printed Windows page<br>
Low. **Open**, see [above](#open). [crates/rongta-driver/src/gpd.rs:452](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/gpd.rs#L452)
<details><summary>What could happen</summary>

The user turns on "White on black" or picks Font B or Alignment Center in Printing Preferences or the GUI's queue panel. The setting saves and shows as active, but every Windows document prints exactly as before, so the user concludes the driver or printer is broken.

</details>

**`virtual-printer-jobs-6`** Barcodes and QR codes too wide for the paper are accepted and reported as sent, but the printer only feeds blank paper<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:455](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L455)
<details><summary>What could happen</summary>

In Tools the user keeps the default Code39 data "1234567890" and raises the width from 2 to 4. The code needs about 696 dots and 80 mm paper has 576. The paper feeds with no barcode and the app reports success. On 58 mm paper this already happens at width 3 (540 of 384 dots). A 200-byte QR code at module size 16 is accepted as well.

</details>

**`virtual-printer-jobs-7`** Barcode validation accepts data Rongta's command set rejects, so the printer prints the leftover bytes as text<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:67](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L67)
<details><summary>What could happen</summary>

The user prints UPC-E "123456", Codabar "a123b" or Code128 "{Aabc". The app reports success, but the printer feeds without a barcode or prints the digits as plain text.

</details>

**`virtual-printer-jobs-8`** Code128 data with a "{C" prefix is sent as ASCII digits, so "{C1234" encodes 49505152 instead of 1234<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:113](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L113)
<details><summary>What could happen</summary>

A user who wants compact numeric codes types "{C1234" in the Tools barcode field. The barcode prints and scans, but reads 49505152.

</details>

**`virtual-printer-jobs-9`** Print width mode 58 cuts off the right third of 80 mm queue pages, and the warning does not mention Paper Size<br>
Low, likely but not proven. **Fixed**. [crates/rongta-settings/src/lib.rs:1359](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1359)
<details><summary>What could happen</summary>

The user applies print width mode 58 from the Rongta group and keeps printing through the 80 mm queue. Windows still sends 576-dot rows, but the printer now has 384 dots, so the right 192 dots of every receipt disappear. The setting survives ESC &#64;, so later jobs are affected too.

</details>

**`virtual-printer-jobs-10`** Tools "Print" leaves bold, inverse, underline, size and alignment switched on for whatever prints next<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4094](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4094)
<details><summary>What could happen</summary>

The user prints a sample with Inverse, Bold and 4x4 size in Tools. Next, "Send text", `wrongta-tool send --text`, or a till program that does not send ESC &#64; prints huge white-on-black text.

</details>

**`virtual-printer-jobs-11`** "Send text" sends no line feed, so nothing prints although the app reports success<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4037](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4037)
<details><summary>What could happen</summary>

The user clicks "Send text" with the default "Hello from wrongta-tool". The app reports success and no paper moves. The text waits in the printer: the next Windows job discards it with ESC &#64;, and a second click joins both texts on one line. Until then a Send now paper width, or a cut with feed 0, arrives in the middle of a line, where the printer may ignore it.

</details>

**`virtual-printer-jobs-12`** GUI text and test pages send UTF-8 bytes, so accented letters and the euro sign print as wrong characters<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4081](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4081)
<details><summary>What could happen</summary>

The user types "Café 5 €" in Tools, Text and formatting, or in the test page title, and prints. The printer receives C3 A9 for é and E2 82 AC for €, and prints two or three unrelated characters for each. The user takes this for a printer or driver fault.

</details>

**`virtual-printer-jobs-14`** The test pages cut 60 dots after the last line, less than the app's own 88-dot feed default, so the cut may go through the text<br>
Low, likely but not proven. **Open**, see [above](#open). [crates/rongta-app/src/lib.rs:372](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L372)
<details><summary>What could happen</summary>

The user prints a test page from the GUI or with `wrongta-tool test`. The paper feeds two lines (60 dots, 7.5 mm) and is then cut with GS V 1, which does not feed. If the cutter sits about 11 mm above the print line, the cut goes through or just above "ESC/POS test page". Tools "Feed + cut" and `cut --feed 0` behave the same way.

</details>

**`virtual-printer-jobs-16`** The cutter count answer is logged as raw hex with a "TX" prefix, although its layout can be decoded<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:856](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L856)
<details><summary>What could happen</summary>

The user clicks "Query cutter count" and gets a line of hex marked TX, as if the app had sent it. They cannot read the number of cuts or the mileage, which is the point of the button.

</details>

**`virtual-printer-jobs-19`** No test checks complete print jobs, so clipping, leaked modes and wrong cut counts can return unnoticed<br>
Low. **Fixed**. [crates/rongta-driver/src/gpd.rs:637](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/gpd.rs#L637)
<details><summary>What could happen</summary>

A maintainer changes an \*Order value, adds a mode feature or alters a builder. The existing tests compare single commands and still pass, while a full job now clips the page, cuts twice or leaves a mode on.

</details>

**`virtual-printer-jobs-x0`** The help texts of the 11 queue settings are never shown to the user in the GUI, the property page or the CLI<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:3725](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3725)
<details><summary>What could happen</summary>

A user opens the Windows queue settings tab and wonders what 'Chinese mode', 'Panel buttons' or 'Alignment' does. Hovering over the name shows only the internal id, such as 'chinese\_mode'. The explanations in SETTING\_DEFS ('Character table used for single-byte text.', 'Horizontal alignment for text mode.') appear nowhere.

</details>

**`virtual-printer-jobs-13`** On the 180 dpi printer, Tools logos lose their right 64 dots<br>
Nit. **Fixed**. [crates/rongta-gui/src/logo.rs:23](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/logo.rs#L23)
<details><summary>What could happen</summary>

The user has an 80 mm 180 dpi model, whose print line is 512 dots, and prints a full-width logo from Tools. The image is scaled to 576 dots and the right 64 dots are cut off.

</details>

**`virtual-printer-jobs-15`** "Full cut after each page" may only give a partial cut<br>
Nit, likely but not proven. **Open**, see [above](#open). [crates/rongta-driver/src/gpd.rs:194](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/gpd.rs#L194)
<details><summary>What could happen</summary>

The user picks "Full cut after each page" or `cut --mode full` and expects receipts to drop off, but the paper stays attached at one point.

</details>

**`virtual-printer-jobs-17`** The README says 1F 77 is never sent, but raw data that has it after another command passes the check<br>
Nit. **Fixed**. [crates/rongta-escpos/src/rp332.rs:37](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/rp332.rs#L37)
<details><summary>What could happen</summary>

The user pastes `1B 40 1F 77 01 ...` from another tool into "Send hex" or `send --hex`. The same command alone is refused, but with ESC &#64; in front it goes to the printer, contrary to the README promise.

</details>

**`virtual-printer-jobs-18`** The configuration frames are credited to PrinterTool V2.63.0, while the documented reference copy is V2.59.0<br>
Nit. **Fixed**. [crates/rongta-escpos/src/rp332.rs:5](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/rp332.rs#L5)
<details><summary>What could happen</summary>

A maintainer who wants to verify a frame opens the version listed in docs/reverse-engineering.md, V2.59.0, finds the code citing V2.63.0 and cannot tell whether the bytes were ever checked. The "MEDIUM" and "not traced" notes add to the doubt.

</details>

### Printer commands

25 findings.

**`escpos-0`** Both buzzer options send an ESC B duration (50 and 120) far outside the documented range 1..=9, so "Short beep" and "Long beep" are ignored or beep for seconds after every job<br>
Medium. **Open**, see [above](#open). [crates/rongta-settings/src/lib.rs:1965](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1965)
<details><summary>What could happen</summary>

A user picks Buzzer = "Short beep" or "Long beep" on the Windows queue settings tab (or in Windows preferences). Every job then ends with 1B 42 01 32 or 1B 42 03 78. t=0x32 (50) and t=0x78 (120) are illegal, so firmware that checks the range never beeps. Firmware that multiplies t by 50 ms beeps for 2.5 s, or 3 x 6 s = 18 s, after each receipt. Someone appears to have read t as milliseconds.

</details>

**`escpos-1`** Code128 data after `{C` is passed as ASCII digits instead of binary pair values, so the barcode silently encodes a different number<br>
Medium. **Fixed**. [crates/rongta-escpos/src/commands.rs:124](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L124)
<details><summary>What could happen</summary>

In Tools \> Barcode the user chooses Code128 and types `{C123456` to get a compact numeric barcode, a prefix the docs offer. The bytes sent are 7B 43 31 32 33 34 35 36. In code set C each byte is one value from 0 to 99, so the printer encodes 49 50 51 52 53 54 and the symbol scans as "495051525354". The GUI reports success. A text field cannot supply the correct bytes (12, 34, 56) in general, so set C is unusable from the GUI. `{CABCxyz` is accepted too, although x, y and z (120-122) are not set C values.

</details>

**`escpos-4`** Barcodes and QR codes wider than the paper are sent without a check, and the printer then only feeds paper while the app reports success<br>
Medium. **Fixed**. [crates/rongta-escpos/src/commands.rs:455](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L455)
<details><summary>What could happen</summary>

With the GUI's default module width 2 on 80 mm paper (576 dots), 18 or more Code39 characters or 24 or more Code128 set B characters (a tracking number or UUID) do not fit. On 58 mm paper (384 dots) the limits are 12 and 15 characters. The GUI's QR module slider goes to 16: at level M, 63 bytes need version 5 (37 modules x 16 = 592 dots), and the default 33-byte URL (29 x 16 = 464 dots) does not fit 58 mm paper. In all these cases the user gets blank paper and a success message.

</details>

**`escpos-8`** `EscPos::text`/`line` always send UTF-8, so any non-ASCII text from the GUI prints as wrong characters<br>
Medium. **Fixed**. [crates/rongta-escpos/src/commands.rs:317](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L317)
<details><summary>What could happen</summary>

A user types `Café €5` in Tools \> Print text or in the test page. The bytes 43 61 66 C3 A9 20 E2 82 AC 35 reach a printer that uses a single-byte code page, or double-byte Chinese mode, so é and the euro sign print as two or three unrelated glyphs. Nothing warns the user. The method says "encoding is the caller's responsibility", but it takes `&str`, so a caller cannot encode unless it uses `raw`, and no caller does.

</details>

**`escpos-x0`** Code page option 17 is labelled "PC866 (Cyrillic \#2)", but Rongta's table assigns 17 to Windows-1253 (Greek); PC866 is 7 and is not offered<br>
Low. **Open**, see [above](#open). [crates/rongta-settings/src/lib.rs:377](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L377)
<details><summary>What could happen</summary>

A user who prints Cyrillic picks Code page = "PC866 (Cyrillic \#2)" in the Windows queue settings. The driver sends ESC t 17 (1B 74 11) at DOC\_SETUP. By Rongta's documentation the printer then uses the Greek page, so later raw text prints Greek letters. The wanted page cannot be selected at all. UniDrv jobs are raster, so only raw text sent after such a job without ESC &#64; is affected.

</details>

**`escpos-x1`** "Print QR" uses GS ( k, which neither of the two Rongta command sets checked lists, and the README does not list QR, barcodes or the buzzer as untested on hardware<br>
Low. **Fixed**. [README.md:1012](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L1012)
<details><summary>What could happen</summary>

A user clicks Print QR. If the RP332 firmware lacks GS ( k, the QR parameter and data bytes can print as text or be swallowed while the app reports success. The README's list of unverified items does not warn about this, so readers will assume QR printing was part of the successful hardware tests.

</details>

**`escpos-2`** Code128 data with an explicit code set prefix is not validated at all, so invalid data makes the printer print the bytes as text<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:124](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L124)
<details><summary>What could happen</summary>

The user prints Code128 data `{ABC}` (for example a template placeholder that happens to start with `{A`), `{Aabc`, `{Bab{x` or `{Bab{`. The builder returns Ok and the GUI reports success. The printer aborts GS k and prints the rest of the bytes as ordinary text instead of a barcode.

</details>

**`escpos-3`** qr() ignores the error correction level and character type: up to 7089 bytes are accepted although byte data holds at most 2953/2331/1663/1273 bytes at L/M/Q/H<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:486](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L486)
<details><summary>What could happen</summary>

A user pastes 1,300 characters of text (a vCard or a signed payload) with level H, or 2,400 at the default level M, and clicks "Print QR". The builder succeeds and the app reports success, but no QR version can hold the data. The printer stores it and cannot build a symbol, so nothing useful prints and no error appears.

</details>

**`escpos-5`** Codabar data without start/stop characters, with them in the middle, or in lower case is accepted<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:104](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L104)
<details><summary>What could happen</summary>

The user selects Codabar and types `123456`, or just keeps the GUI's default data `1234567890`. The builder accepts it and the app reports success. Codabar requires a start and a stop character (A-D), and GS k does not add them, so the result cannot be scanned or is not printed. `1A2B3` and a single `A` also pass. `a123b` passes, but Rongta's documented range contains only upper case A-D.

</details>

**`escpos-6`** UPC-E accepts 6, 7 or 8 digits although Rongta documents only 11 or 12, and accepts 11/12-digit numbers that have no UPC-E form<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:67](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L67)
<details><summary>What could happen</summary>

The user types the six digits printed under a UPC-E symbol (`123456`). GS k 66 is sent with n=6. By Rongta's documentation n is out of range, so the printer drops the command and prints the digits as plain text. The user can also type `01234567890`, which passes validation but cannot be zero-suppressed, so no valid UPC-E symbol exists.

</details>

**`escpos-7`** A wrong check digit in EAN-13, EAN-8, UPC-A or UPC-E data is accepted silently<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:77](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L77)
<details><summary>What could happen</summary>

The user types a 13-digit EAN with one wrong digit (`4006381333930` instead of `...931`). The builder returns Ok and the bytes go to the printer. Depending on the firmware, the label either cannot be scanned or carries a different number than typed. The one input error the symbology can detect is not caught, although the docs say data is validated per symbology.

</details>

**`escpos-9`** The `1F 77` guard checks only the first two bytes, so the forbidden command goes out when anything precedes it<br>
Low. **Fixed**. [crates/rongta-escpos/src/rp332.rs:36](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/rp332.rs#L36)
<details><summary>What could happen</summary>

A user pastes a recipe such as `1B 40 1F 77 00` into the GUI's "Send hex" box (whose default content starts with 1B 40) or runs `wrongta-tool send --hex "1B401F7700"`. App::write calls check\_frame, which returns Ok, and the printer receives the command that the project says must never reach an RP332.

</details>

**`escpos-10`** Raster and QR data can contain DLE DC4 / DLE EOT sequences, which Rongta documents as executed wherever they occur, so an image can open the cash drawer<br>
Low, likely but not proven. **Open**, see [above](#open). [crates/rongta-escpos/src/commands.rs:597](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L597)
<details><summary>What could happen</summary>

Someone supplies a logo or coupon image whose pixels encode 10 14 01 00 01 (40 dots in one row). "Print logo" sends it as GS v 0 data. If the RP332 scans for real-time commands during GS v 0, the cash drawer opens. The same can happen by chance with dithered images. An embedded 10 04 n would add stray status bytes.

</details>

**`escpos-11`** Module width 1 is accepted by barcode() and offered in the GUI, but GS w allows only 2..=6<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:466](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L466)
<details><summary>What could happen</summary>

To squeeze in a long barcode the user sets "w 1", the lowest value the GUI offers. ESC &#64; has just reset the width to the default 3, and firmware that follows Rongta's documentation ignores `GS w 1`. The barcode then prints at width 3, wider than with "w 2", or not at all because it no longer fits.

</details>

**`escpos-15`** The static Ethernet frame accepts broadcast and network addresses, /32 masks, and any gateway, including one outside the subnet<br>
Low. **Fixed**. [crates/rongta-escpos/src/rp332.rs:373](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/rp332.rs#L373)
<details><summary>What could happen</summary>

In the Ethernet group the user sets IP 192.168.1.255, mask 255.255.255.0 and gateway 10.0.0.1 (a typo) and clicks Apply. All frames are built and sent. The printer cannot be reached over the network, cannot report the values back, and has to be fixed over USB.

</details>

**`escpos-16`** Barcodes always print without human-readable digits because the builder never sends GS H<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:455](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L455)
<details><summary>What could happen</summary>

A user prints an EAN-13 label from the Tools page. The barcode has no number below it, because ESC &#64; resets the HRI position to "not printed" and nothing sets it. When the code does not scan, nobody can key it in, and the user cannot compare the label with the intended number. Rongta's tool offers the choice.

</details>

**`escpos-17`** Negative black mark offsets are implemented and tested in the encoder but cannot be entered, because both settings have a minimum of 0<br>
Low. **Fixed**. [crates/rongta-settings/src/lib.rs:1021](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1021)
<details><summary>What could happen</summary>

A user with black mark paper must cut or start printing a few millimetres before the default position, which Rongta's tool allows by typing a negative number. In Wrongta "Print start position" and "Cut position" accept only 0..=100 mm, so that adjustment is impossible.

</details>

**`escpos-18`** Code39 accepts `*` anywhere in the data, although it is the start/stop character<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:89](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L89)
<details><summary>What could happen</summary>

The user prints Code39 data `12*34`. The printer adds its own start and stop characters, a scanner stops at the inner `*`, and it reads "12" or nothing. Data consisting of a single `*` is accepted too.

</details>

**`escpos-19`** The status summary repeats a cutter fault as an extra "error" and gives no reason when the feed button takes the printer offline<br>
Low. **Fixed**. [crates/rongta-escpos/src/status.rs:184](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/status.rs#L184)
<details><summary>What could happen</summary>

Cutter jam: DLE EOT 2 has bit 6 set and DLE EOT 3 has bit 3 set. The summary reads "offline, cutter error, error", which suggests a second, unknown fault. With the feed button held, the decoded report knows the cause, but the summary in the CLI, the activity log and the GUI heading says only "offline".

</details>

**`escpos-x2`** Tools \> "Print" (formatted text) leaves bold, inverse, underline, size and alignment switched on in the printer<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:4080](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4080)
<details><summary>What could happen</summary>

The user prints text with Inverse and size 8 x 8, then clicks "Send text", or another program sends raw text without ESC &#64;. That text also prints inverse, centred and at 8 x 8. Windows queue jobs are not affected because the driver sends ESC &#64; at DOC\_SETUP.1.

</details>

**`escpos-12`** raster() accepts up to 4095 rows, but Rongta limits yH to 8 (2303 rows), and out-of-range data prints as garbage text<br>
Nit. **Fixed**. [crates/rongta-escpos/src/commands.rs:242](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L242)
<details><summary>What could happen</summary>

A maintainer calls the public `raster(72, 4095, ..)`, which the docs describe as within the specification. The header has yH = 0x0F. Rongta documents 0 \<= yH \<= 8, so the header can be rejected and 294,840 bytes of pixels interpreted as text and commands. No caller does this today: raster\_image uses bands of 2047 rows.

</details>

**`escpos-13`** kick\_drawer names its arguments on\_ms/off\_ms although the unit is 2 ms, and maps every pin other than 5, including 1, to connector pin 2<br>
Nit. **Fixed**. [crates/rongta-escpos/src/commands.rs:439](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L439)
<details><summary>What could happen</summary>

A maintainer adds an "Open drawer" button and calls `kick_drawer(2, 100, 200)` for 100 ms on and 200 ms off. The solenoid is energised for 200 ms, twice the intended time. Calling `kick_drawer(1, ..)` with the protocol's m value for pin 5 pulses pin 2 instead, so the second drawer never opens and no error is returned.

</details>

**`escpos-14`** EscPos::buzzer passes any count and duration through although ESC B allows only 1..=9 for both<br>
Nit. **Fixed**. [crates/rongta-escpos/src/commands.rs:446](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L446)
<details><summary>What could happen</summary>

A caller writes `buzzer(1, 50)` expecting milliseconds, the same mistake already made in rongta-settings. The builder produces an out-of-range command without an error, unlike the other validated builders.

</details>

**`escpos-20`** The doc comment of status\_request\_gs assigns the wrong meaning to the GS r parameters<br>
Nit. **Fixed**. [crates/rongta-escpos/src/commands.rs:655](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L655)
<details><summary>What could happen</summary>

A maintainer uses `status_request_gs(2)` to get the offline cause, or n=4 for paper, as the comment says. n=1 is the paper sensor and n=2 the drawer connector, so the answer is decoded wrongly or never arrives. n is not validated either.

</details>

**`escpos-21`** Range errors contradict themselves for values inside the printed range, and the Code128 length error counts bytes the user did not type<br>
Nit. **Fixed**. [crates/rongta-escpos/src/rp332.rs:356](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/rp332.rs#L356)
<details><summary>What could happen</summary>

The user applies the Ethernet group with IP 127.0.0.1 and reads "IP address first octet (1-223, not 127) 127 is outside 1..=223". Someone who types 254 Code128 characters is told "barcode data is 256 bytes, the maximum is 255", because the hidden `{B` prefix and doubled `{` are counted.

</details>

### Printer properties page and registry

19 findings.

**`oemui-monreg-0`** The Rongta property page ignores a printer's v0.2.0 (USB instance) profile, and the first "Set" creates a new profile that permanently hides all of the user's old settings from the GUI and CLI<br>
Low. **Fixed**. [crates/rongta-ui/src/oemui.rs:692](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/oemui.rs#L692)
<details><summary>What could happen</summary>

A user upgrades from v0.2.0 or earlier, which named every profile after the USB instance (RongtaUSB\_PORT\_ID-5\_2a5d1e1\_0\_2.ini). The printer reports a serial, so 0.4.0 calls it RongtaUSB PORT:SN-NEW1. The GUI still finds the old file through the connected printer. The user opens Printer properties \> Rongta (driver installed with --ui-plugin). The page shows built-in defaults. The user changes one setting with "Set". RongtaUSB\_PORT\_SN-NEW1.ini is then written from defaults plus that one change, and because the current file name wins, the GUI and CLI now load it. The old SSID, logo slot, baud rate and so on are gone from the user's view with no message.

</details>

**`oemui-monreg-1`** A value typed on the Rongta page is silently thrown away when the user clicks OK or Apply, presses Enter, or selects another row<br>
Low. **Fixed**. [crates/rongta-ui/src/oemui.rs:1197](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/oemui.rs#L1197)
<details><summary>What could happen</summary>

The user opens the Rongta tab, selects "IP address", types a new address and clicks the sheet's OK button (or presses Enter in the edit box, which triggers the sheet's default OK button). The sheet closes as if the change was accepted, but nothing is stored. The Apply button also stays disabled after typing, because the page never sends PSM\_CHANGED. Selecting another list row also overwrites the typed text without a warning.

</details>

**`oemui-monreg-3`** The page's static texts lack SS\_NOPREFIX, so Windows removes every & from the displayed port and printer names<br>
Low. **Fixed**. [crates/rongta-ui/src/template.rs:103](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/template.rs#L103)
<details><summary>What could happen</summary>

A printer without a serial number has a socket-based name such as `RongtaUSB PORT:ID-5&2a5d1e1&0&2`. The page shows `ID-52a5d1e102` with some characters underlined. If the user copies that name into `wrongta-tool --port`, it matches nothing. A queue named "Smith & Sons" is shown as "Smith \_Sons".

</details>

**`oemui-monreg-4`** The untrusted-store error message contains a literal backslash, a line break and 14 spaces, because a line continuation was used inside a raw string<br>
Low. **Fixed**. [crates/rongta-monreg/src/registry.rs:174](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-monreg/src/registry.rs#L174)
<details><summary>What could happen</summary>

HKLM\\SOFTWARE\\wrongta has an unexpected owner or a write grant for another account. `wrongta-tool usb-ids add`, `install --include-id` or the Ports cleanup during `install` then prints a broken multi-line message with a stray backslash. This is the one message that tells an administrator what to do about a tampered store.

</details>

**`oemui-monreg-5`** The source-scanning test that should fail "when someone adds a writer" does not see methods, pub(crate) functions or unsafe functions<br>
Low. **Fixed**. [crates/rongta-monreg/src/lib.rs:591](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-monreg/src/lib.rs#L591)
<details><summary>What could happen</summary>

A maintainer adds a method in an `impl` block, a `pub(crate) fn` or an `unsafe fn` to registry.rs that creates HKLM\\SOFTWARE\\wrongta\\Ports\\\<port\> with RegCreateKeyExW, writes values, or calls RegDeleteTreeW on HKEY\_LOCAL\_MACHINE. All three no\_ports\_writer tests still pass, so the guard documented in design.md ("tests also check the source for code that writes to the old Ports key") does not hold.

</details>

**`oemui-monreg-6`** The most dangerous Ports cleanup cases, a registry link below Ports and an untrusted store root, are never tested against the real registry<br>
Low. **Fixed**. [crates/rongta-monreg/tests/registry_ci.rs:255](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-monreg/tests/registry_ci.rs#L255)
<details><summary>What could happen</summary>

A regression in ports\_tree\_entries or key\_is\_link, for example opening children without REG\_OPTION\_OPEN\_LINK, would let install call RegDeleteTreeW on a tree that contains a link. A regression in the ACE parsing of key\_trusted would accept a store that Users can write. CI would stay green in both cases.

</details>

**`oemui-monreg-7`** oemui.rs, all of the COM and CPSUI code, has no tests although CI already has a Windows runner<br>
Low. **Fixed**. [crates/rongta-ui/src/oemui.rs:317](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/oemui.rs#L317)
<details><summary>What could happen</summary>

A change to a vtable slot, a struct field, the reference counting or the INIT/DESTROY order compiles, passes every host test and ships. The first sign of trouble is a crash in the process that shows printer properties. design.md lists the OEM UI page as unverified on hardware, so nothing checks this code at present.

</details>

**`oemui-monreg-8`** A tagged release is published even when the registry deletion test on Windows fails<br>
Low. **Fixed**. [.github/workflows/build.yml:94](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L94)
<details><summary>What could happen</summary>

A v\* tag is pushed and the `Registry test (Windows, elevated)` job fails because the cleanup deletes too much or leaves the plain-text Wi-Fi key, or because the reduced-rights settings test fails. The build, sign and release jobs do not depend on it, so the packages are published anyway.

</details>

**`oemui-monreg-9`** When the queue's printer is off or unplugged, the page lists built-in defaults as if they were the printer's settings<br>
Low. **Fixed**. [crates/rongta-ui/src/oemui.rs:1028](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/oemui.rs#L1028)
<details><summary>What could happen</summary>

The printer is switched off, which is a common reason to open its properties. The page shows "Rongta RP332 uses port USB001, and no connected Rongta printer was found on it. Read only." above a full list such as "Print density = 8", "Baud rate = 115200" and "IP address = 192.168.1.100". Those are the program's defaults, not the user's saved profile, so the user concludes that the settings were reset. Pooled, remote and unknown ports behave the same way.

</details>

**`oemui-monreg-10`** The page drops profile load warnings and shows defaults in place of the values it could not read<br>
Low. **Fixed**. [crates/rongta-ui/src/oemui.rs:693](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/oemui.rs#L693)
<details><summary>What could happen</summary>

The profile is locked, unreadable or contains a value that no longer validates. The Rongta page shows defaults for the missing values and stays editable with no message. The user learns of the problem only if they press "Set", which then fails with "the saved settings could not be read whole". A user who only looks at the page gets wrong values with no hint.

</details>

**`oemui-monreg-11`** The page lets users edit settings that have no effect and does not say so, unlike the GUI, which tags or disables them<br>
Low. **Fixed**. [crates/rongta-ui/src/model.rs:56](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/model.rs#L56)
<details><summary>What could happen</summary>

In the Windows properties of a receipt printer the user selects "Automatic cut = On" (help: "Cut at the end of every document."), enters off and clicks Set. The list shows "Automatic cut = Off", but every Windows job still cuts, because auto\_cut is stored only and the queue ignores it. The same applies to density, speed, heat, TCP port and Wi-Fi, which are never sent. Paper save, alarm and Ethernet settings do nothing until their group's Apply button is used in the GUI, and the page does not mention that either.

</details>

**`oemui-monreg-12`** Choice settings are edited as raw numbers, and neither the page nor the error message lists the accepted values<br>
Low. **Fixed**. [crates/rongta-ui/src/oemui.rs:1065](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/oemui.rs#L1065)
<details><summary>What could happen</summary>

The list shows "Parity = None" or "Duplex mode = Auto" while the edit box shows "0". The help text ("Serial parity.") gives no options. The user has to guess, and a wrong guess answers "serial\_parity has no option 7", using the internal id and still not naming the choices.

</details>

**`oemui-monreg-15`** The rongta-monreg unit tests fail in a Windows checkout with CRLF line endings, because they search the source for "\\n}\\n" and the repository has no .gitattributes<br>
Low. **Fixed**. [crates/rongta-monreg/src/lib.rs:595](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-monreg/src/lib.rs#L595)
<details><summary>What could happen</summary>

A contributor clones the repository with Git for Windows and core.autocrlf=true, then runs `cargo test --workspace`. The registry source test fails although nothing was changed. CI does not notice, because its Windows job runs only the integration test registry\_ci.

</details>

**`oemui-monreg-x0`** rongta-app still contains the unused registry-synchronisation and .lastsync snapshot code that design.md says is gone<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:598](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L598)
<details><summary>What could happen</summary>

A maintainer reads rongta-app and concludes that registry values are laid over the user's profile and that .lastsync files are written. App::registry\_overrides, App::record\_registry\_snapshot, registry\_snapshot\_path, load\_registry\_snapshot, save\_registry\_snapshot, port\_registry\_overrides, registry\_overrides and RegistryValues remain public, with comments such as 'The registry is edited by administrators on the printer's property page', but no program calls them.

</details>

**`oemui-monreg-2`** "Open full tool" starts the GUI without saying which printer the page belongs to, so with two printers it can open on the wrong one<br>
Nit. **Fixed**. [crates/rongta-ui/src/oemui.rs:1165](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/oemui.rs#L1165)
<details><summary>What could happen</summary>

Two RP332 printers are connected, which is the tested setup. The user opens the properties of the second printer's queue and clicks "Open full tool". The page's own text tells them to "use the Windows queue settings tab in the Wrongta Printer Tool". The GUI starts with the first listed printer selected, and the queue settings tab shows that printer's queue. The user then changes the settings, queue defaults or stored logos of the wrong printer.

</details>

**`oemui-monreg-13`** The help area is too small for the logo slot text, so the warning about replacing all stored logos is cut off<br>
Nit, likely but not proven. **Fixed**. [crates/rongta-ui/src/template.rs:154](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/template.rs#L154)
<details><summary>What could happen</summary>

The user selects "Logo slot" on the page. The 306-character help text is clipped after about three lines. The hidden part says that an upload or clear replaces all stored logos, including those of other programs, and that clearing deletes the saved copies on this PC.

</details>

**`oemui-monreg-14`** The page hands comctl32 one shared dialog template behind an immutable reference, although Windows documents that the template must be writable<br>
Nit, likely but not proven. **Fixed**. [crates/rongta-ui/src/oemui.rs:986](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/oemui.rs#L986)
<details><summary>What could happen</summary>

Two printer property sheets are open in one host process on different threads and their Rongta tabs are first selected at the same moment. Both page creations then use the same template bytes. If comctl32 changes the style words while creating a page, as its documentation allows, one page can be built from half-changed data. If a maintainer follows the comment and turns the template into a const static in read-only memory, some Windows versions will crash the host.

</details>

**`oemui-monreg-16`** For a pooled queue the page enumerates all USB printers once per port and then ignores the result<br>
Nit. **Fixed**. [crates/rongta-ui/src/policy.rs:98](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/policy.rs#L98)
<details><summary>What could happen</summary>

The properties of a queue pooled over USB001, USB002 and USB003 are opened while a USB printer does not answer its ID query. Each enumeration can take about 3 s, so the property sheet can stall for about 9 s before it opens, only to show a read-only text that does not use the lookups.

</details>

**`oemui-monreg-17`** Several comments and about ten public items still describe the removed registry store<br>
Nit. **Fixed**. [crates/rongta-monreg/src/lib.rs:62](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-monreg/src/lib.rs#L62)
<details><summary>What could happen</summary>

A maintainer reads the crate to learn where settings live. STORE\_KEY's comment says the key "holds the printer records and settings", and PortConfig is documented as the "Stored configuration of one port", while the module header says the USB ID list is the only value written. The maintainer keeps extending validators that nothing calls.

</details>

### Settings format

22 findings.

**`settings-0`** When USB enumeration fails, the CLI says it is "using the default profile" but uses the built-in defaults, and the next save overwrites default.ini with them<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:707](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L707)
<details><summary>What could happen</summary>

SetupDiGetClassDevsW or SetupDiEnumDeviceInterfaces returns an error (on Windows), or the CLI runs on Linux/macOS, where enumeration always fails. The user runs `wrongta-tool settings set network_ip 10.0.0.7` and then `wrongta-tool settings set paper_width 58`. The second command starts from built-in defaults and writes them over default.ini, so the saved IP is lost. `settings list` and `settings export` also show or export defaults instead of the saved profile.

</details>

**`settings-1`** `settings set` rewrites a profile that could not be read or was only partly loaded, replacing every saved value with defaults<br>
Medium. **Fixed**. [crates/rongta-app/src/lib.rs:1206](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1206)
<details><summary>What could happen</summary>

The user edits the profile in an editor that saves ANSI or UTF-16 (one 0xE9 byte in `wifi_ssid=Café` is enough, and so is PowerShell 5.1 `> file`), or another program briefly blocks reading. The user then runs `wrongta-tool settings set auto_reprint on`. The CLI prints one warning on stderr, exits 0 and writes built-in defaults plus auto\_reprint over the file. Static IP, MAC, paper width, SSID and Wi-Fi key are gone. A key written by a newer version is dropped the same way. In the GUI the same file gives a 6 second toast, "1 saved setting(s) could not be loaded", although all of them were lost, and Save then overwrites the file.

</details>

**`settings-3`** A UTF-8 byte order mark makes import fail with a misleading error and makes a saved profile load with the wrong text syntax<br>
Medium. **Fixed**. [crates/rongta-settings/src/ini.rs:164](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L164)
<details><summary>What could happen</summary>

A user edits an exported INI or a profile with Windows PowerShell 5.1 (`Set-Content -Encoding UTF8` always writes a BOM) or Notepad's "UTF-8 with BOM". Import fails with "line 1: expected key=value" although line 1 is the untouched comment `; rongta-settings format 2`. The same file as a saved profile loads, but the marker is not recognised, so format 1 rules apply: `wifi_ssid=" shop "` becomes the 8-character SSID `" shop "` including the quotes, and the next save makes that permanent. The property page also refuses every save because of the warning.

</details>

**`settings-5`** `settings list` and `settings load` print the queue settings with their built-in defaults as if these were the current values<br>
Medium. **Fixed**. [crates/rongta-tool/src/main.rs:746](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L746)
<details><summary>What could happen</summary>

A user sets the queue's code page to WPC1252 and the cash drawer to On with `queue-settings`, then runs `wrongta-tool settings list` to check. It shows `code_page PC437 (US)`, `drawer_kick Off` and `feed_mm 11 mm`. These numbers come from neither the profile nor the queue and cannot change with any profile.

</details>

**`settings-2`** Profiles are truncated and rewritten in place, and an empty or cut-off profile then loads as defaults without any warning<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:1385](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1385)
<details><summary>What could happen</summary>

The disk or quota is full, or Windows loses power, while the GUI or CLI saves a profile. fs::write has already truncated the old file, so a 0-byte or partial profile remains. At the next start every missing setting silently shows its default, with no warning, and the next Save makes this permanent. A file cut inside `network_ip=192.168.1.100` loads as 192.168.1.10. A CLI call that reads while the GUI is writing can see the same state.

</details>

**`settings-4`** Skipped queue settings are reported as load failures, so every profile written by 0.3.0 or earlier causes an error toast and blocks the property page<br>
Low. **Fixed**. [crates/rongta-settings/src/ini.rs:214](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L214)
<details><summary>What could happen</summary>

A user upgrades from 0.3.0. Every 0.3.0 profile contains 12 keys that 0.4.0 skips on purpose (code\_page, font, chinese\_mode, left\_margin, cut\_mode, buzzer, drawer\_kick, panel\_buttons, alignment, inverse, feed\_lines, line\_spacing). Until the profile is saved again, the GUI shows "12 saved setting(s) could not be loaded and use their defaults" each time the printer is selected, every CLI settings command prints 12 warnings ending in "that value was not loaded", and the Rongta property page refuses to save any setting with "the saved settings could not be read whole". Nothing is wrong with the file.

</details>

**`settings-6`** Importing a file without any settings succeeds and resets the profile to defaults<br>
Low. **Fixed**. [crates/rongta-settings/src/ini.rs:178](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L178)
<details><summary>What could happen</summary>

`wrongta-tool settings import --file x.ini` with an empty file (failed download, 0-byte copy), a file of only comments, or an INI whose line endings are bare CR. A file from Wrongta converted to CR line endings is one single line starting with `;`, so the whole file counts as a comment. The CLI prints "imported x.ini", exits 0 and saves the defaults over the user's profile. The GUI reports success and resets the editor.

</details>

**`settings-7`** Importing an INI that leaves out settings resets them silently, so a shared export without secrets erases the saved Wi-Fi key<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:868](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L868)
<details><summary>What could happen</summary>

A user exports in the GUI (the Wi-Fi key is left out by default), edits the file and imports it again with the CLI. The saved profile's Wi-Fi key becomes empty and nothing says so. The same happens with a hand-written three-line INI: every setting not mentioned returns to its built-in default, and the CLI saves at once.

</details>

**`settings-9`** Duplicate keys are accepted silently by the strict importer, and the last one wins<br>
Low. **Fixed**. [crates/rongta-settings/src/ini.rs:280](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L280)
<details><summary>What could happen</summary>

A user merges two exports and leaves `network_ip=10.0.0.1` and, further down, `network_ip=10.0.0.2` in the file. Import reports success and uses the second address. The user checks the first line, applies the Ethernet group and the printer gets another address than expected.

</details>

**`settings-10`** Import errors and profile warnings print raw control characters from the file to the terminal<br>
Low. **Fixed**. [crates/rongta-settings/src/ini.rs:292](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L292)
<details><summary>What could happen</summary>

A user runs `wrongta-tool settings import --file from-forum.ini`. The file contains a key with escape sequences, for example ESC \] 0 ; title BEL ESC \[ 2J. The error message sends them unchanged to the console, so the file can clear the screen, change the title or rewrite the lines above (for example to show a fake "imported" message), possibly in an administrator terminal. A very long line is also echoed in full, into the GUI error banner too.

</details>

**`settings-13`** The Ethernet group accepts addresses that cannot work: network or broadcast address as IP, gateway equal to the IP, outside the subnet, 127.x or 255.255.255.255<br>
Low. **Fixed**. [crates/rongta-settings/src/lib.rs:1410](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1410)
<details><summary>What could happen</summary>

The user types 192.168.1.255 as the printer's IP, or mistypes the gateway as 10.9.9.9 or 255.255.255.255, and presses Apply. The frames are built and sent without complaint, and the printer becomes unreachable over the network. The only checks are the first octet of the IP and the form of the mask.

</details>

**`settings-14`** Black mark positions cannot be negative although Rongta's tool and the frame encoder support it<br>
Low. **Fixed**. [crates/rongta-settings/src/lib.rs:1017](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1017)
<details><summary>What could happen</summary>

A user of black mark paper needs the print start or cut position before the mark (for example -5 mm), as set in Rongta's PrinterTool. `settings set black_mark_cut_position -5` is refused and the GUI field stops at 0, so the group's Apply overwrites a working negative offset in the printer with 0 or more.

</details>

**`settings-16`** Rejected values are reported without the allowed values, and the CLI has no way to list them<br>
Low. **Fixed**. [crates/rongta-settings/src/lib.rs:1781](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1781)
<details><summary>What could happen</summary>

`wrongta-tool settings set print_width_mode 76` prints "print\_width\_mode has no option 76", and `settings set paper_save_barcode 50` prints "has no option 50" although 50% is a valid choice (written `50%` or `2`). Neither message nor any CLI command shows the choices; README refers users to the GUI. Copying a value from `settings list` also fails for numbers: `black_mark_length` is listed as `200 mm`, and `set black_mark_length "200 mm"` says "expects a number".

</details>

**`settings-19`** No tests cover INI round trips with random text, BOM, bare CR, truncated or duplicate input, or the CLI's fallback to the default profile<br>
Low. **Fixed**. [crates/rongta-settings/src/ini.rs:317](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L317)
<details><summary>What could happen</summary>

A change to encode\_text or walk(), or the existing enumeration fallback bug, passes CI. The current tests use seven hand-picked strings and never simulate a failed enumeration in settings\_app.

</details>

**`settings-x0`** A failed settings write in Replace mode leaves the partial temporary file in the settings folder<br>
Nit. **Fixed**. [crates/rongta-app/src/user_files.rs:75](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/user_files.rs#L75)
<details><summary>What could happen</summary>

The disk or quota is full while the property page saves a setting. The save fails with an error, but `<profile>.ini.tmp-<pid>` stays in the settings folder. Each new process id leaves another file, and a partial copy can contain settings from the profile. If write\_settings\_file moves to Replace mode (index 2), the GUI and CLI would do the same, and that copy can include the Wi-Fi key.

</details>

**`settings-8`** Any file without the exact format 2 marker is read with the format 1 rules, including files that announce a newer format<br>
Nit. **Fixed**. [crates/rongta-settings/src/ini.rs:234](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L234)
<details><summary>What could happen</summary>

A later version writes `; rongta-settings format 3` and the user goes back to 0.4.0, or a user changes the case or spacing of the marker comment while editing. The file is read with the oldest syntax: `wifi_ssid=" shop "` keeps its quotes as part of the SSID and `\t` or `\"` stay literal, without any warning. The next save writes the wrong value back as valid format 2.

</details>

**`settings-11`** A malformed Wi-Fi key line is echoed in the error message, which reveals the passphrase<br>
Nit. **Fixed**. [crates/rongta-settings/src/ini.rs:292](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L292)
<details><summary>What could happen</summary>

A profile or import file contains `wifi_key hunter22=x` or `wifi_key: pa=ss` (a colon or a missing `=`, with a passphrase that contains `=`). The text before the first `=` is treated as the key name and printed on stderr, in the GUI banner and in the Activity log, which users copy into bug reports.

</details>

**`settings-12`** PrinterSettings and SettingValue derive Debug and print the Wi-Fi key in plain text<br>
Nit. **Fixed**. [crates/rongta-settings/src/lib.rs:1482](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1482)
<details><summary>What could happen</summary>

A maintainer adds a `{settings:?}` log line, or an `unwrap()`/`assert_eq!` on a type that contains PrinterSettings (rongta\_app::Profile derives Debug too) panics. The key ends up in the console, a CI log or a panic report. No production code does this today, so this is a missing safeguard.

</details>

**`settings-15`** The GUI tells users to apply the Wi-Fi key to the printer although no command for it exists<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:3395](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3395)
<details><summary>What could happen</summary>

On a model with Wi-Fi settings shown, the note under the disabled Wi-Fi key field says "Not stored in the Windows printer settings; apply it to the printer from here." There is no button or command that sends the key, so the user looks for something that does not exist.

</details>

**`settings-17`** The INI reader does not accept common INI spellings and its follow-up messages are wrong<br>
Nit. **Fixed**. [crates/rongta-settings/src/ini.rs:235](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L235)
<details><summary>What could happen</summary>

A hand-edited profile has `[Base]`, `Density=3` or `[base] ; front desk`. Windows INI files ignore case, but here each of these is an error. With an unknown section in a saved profile, the warning ends in "that value was not loaded" although the keys below it are loaded. After an unrecognised header line with a comment, the previous section stays active, so all keys below are dropped as "belongs in \[base\], not \[paper\]". `wifi_ssid=shop ; till 1` silently becomes the SSID `shop ; till 1`.

</details>

**`settings-18`** Loading has no size limit and creates a message of about 100 bytes for every bad or skipped line<br>
Nit. **Fixed**. [crates/rongta-settings/src/ini.rs:200](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L200)
<details><summary>What could happen</summary>

The user picks a large wrong file in the GUI import field, or a profile was replaced by a large log or binary-like text file. The whole file is read into memory, and each line adds a message, which App::take\_profile also copies into the Activity log. The property page does this inside the process that shows the Windows printer dialog.

</details>

**`settings-20`** Doc comments still describe the removed port registry and call all configuration groups unverified<br>
Nit. **Fixed**. [crates/rongta-settings/src/lib.rs:147](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L147)
<details><summary>What could happen</summary>

A maintainer reads that stored settings live in the "INI profile and port registry" or that is\_unstored\_key guards the port registry, and looks for or extends code that 0.4.0 removed. The ConfigGroup comment says the RP332's response is "NOT verified until a printer test says so", although paper save and print width mode were confirmed on hardware.

</details>

### Settings, profiles and printer operations

26 findings.

**`app-core-1`** A saved profile that cannot be read is replaced by the defaults on the next Save, without a question or a backup<br>
Medium. **Fixed**. [crates/rongta-app/src/lib.rs:1217](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1217)
<details><summary>What could happen</summary>

A profile is saved as UTF-16 by an editor, contains one invalid UTF-8 byte, or is temporarily unreadable (sharing violation, ACL). The app loads the built-in defaults plus a warning toast. The user changes one value and clicks Save, or runs `wrongta-tool settings set ...` for that printer. The whole old profile (IP, SSID, Wi-Fi key, black mark, ...) is overwritten. The same applies to single values that were skipped with a warning.

</details>

**`app-core-0`** A failed printer enumeration leaves the built-in defaults in App, and `settings set/save/reset` then overwrites the user's default.ini with them<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:459](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L459)
<details><summary>What could happen</summary>

The user has a tuned default.ini (58 mm paper, SSID, ...). enumerate() fails once (any SetupAPI error; always on non-Windows hosts). `wrongta-tool settings set wifi_ssid other` prints 'using the default profile' although default.ini was never read, changes one value on top of the BUILT-IN defaults and saves that over default.ini. All other customised values are lost and the exit code is 0.

</details>

**`app-core-x0`** An INI file saved with a UTF-8 byte order mark cannot be imported, and as a saved profile it loses the format marker, so quoted text values are read literally<br>
Low. **Fixed**. [crates/rongta-settings/src/ini.rs:164](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L164)
<details><summary>What could happen</summary>

A user edits an exported INI or a saved profile with an editor that writes 'UTF-8 with BOM' (for example Windows PowerShell 5.1 `Set-Content -Encoding utf8`). `settings import` refuses the file with a message that names an apparently correct line. If it is the saved profile, the first line no longer equals FORMAT\_MARKER, so the old text syntax is used: an SSID stored in quotes because of a leading space is loaded with the quote characters and backslash escapes, and the next app save makes that permanent.

</details>

**`app-core-2`** Direct prints send the whole payload in one write with a 3 s total timeout, so a tall image is cancelled in the middle of a raster band<br>
Low, likely but not proven. **Fixed**. [crates/rongta-app/src/lib.rs:668](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L668)
<details><summary>What could happen</summary>

Tools \> Print logo with a tall image. The GUI allows 8000 rows. 8000 dots at 8 dots/mm is 1000 mm of paper, at least 4.0 s at the RP332's advertised maximum of 250 mm/s, and longer at lower speeds. WriteFile completes only when the printer has accepted all data, so unless the printer buffers the last second of data the 3 s wait expires, CancelIoEx aborts the transfer, and the printer is left inside a `GS v 0` band waiting for bytes. The next receipt is consumed as image data. The error says only 'write failed: timed out writing to printer (after N of M bytes)'.

</details>

**`app-core-3`** parse\_hex joins digits across separators, so single-digit bytes silently become different commands<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:1096](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1096)
<details><summary>What could happen</summary>

A user types bytes as printed in ESC/POS manuals, e.g. `10 4 1` (DLE EOT 1) or `1B 64 5 1D 56 0` (feed 5, cut), into 'Send hex' or `wrongta-tool send --hex`. The input is accepted and other bytes are sent to the printer.

</details>

**`app-core-4`** The print queue check runs before the slow identity enumeration, leaving a window of seconds in which a job can start before the first byte is written<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:232](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L232)
<details><summary>What could happen</summary>

Another allowed USB printer on the PC does not answer the IEEE-1284 query. Every direct command then runs check\_idle (idle), opens the device, and spends about 3 s in enumerate(). A POS receipt that starts in that time is being sent when the command or DLE EOT bytes are written, and they land inside its raster data. For a logo upload the gap grows by up to three readiness attempts, and `FS q` can take the receipt's bytes as image data.

</details>

**`app-core-5`** check\_idle ignores queues on legacy `RongtaUSB PORT:` ports, which 0.4.0 deliberately leaves in place and whose old monitor does not (reliably) take the device lock<br>
Low. **Fixed**. [crates/rongta-app/src/spooler.rs:201](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/spooler.rs#L201)
<details><summary>What could happen</summary>

A PC upgraded from v0.1.0/v0.2.0 still prints through a queue on `RongtaUSB PORT:ID-...` with the old monitor. The user runs `wrongta-tool status` or any GUI command with 0.4.0 while a receipt prints. check\_idle looks only for queues on the printer's USBnnn port, finds none (or an idle new queue) and allows access, so the bytes go into the running raster job.

</details>

**`app-core-6`** Unsaved profile edits of a printer that disconnects and returns can no longer be saved; selecting the printer again discards them<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:484](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L484)
<details><summary>What could happen</summary>

The user edits settings, the printer is switched off (or restarts) and Refresh is pressed, then it returns and Refresh is pressed again. The edits are 'kept' but no printer is selected, Save is disabled, and clicking the same printer asks to discard them. The Settings page meanwhile says 'These are the default settings, not a printer's'. Only Export followed by Import can rescue the edits.

</details>

**`app-core-7`** Saving from the Rongta property page masks the legacy profile that the app is still using, so the printer's other settings are lost<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:1276](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1276)
<details><summary>What could happen</summary>

After an upgrade from v0.2.0 a printer that now has a serial port name (SN-...) loads its settings from the old instance file RongtaUSB\_PORT\_ID-5\_2a5d1e1\_0\_2.ini. With `install --ui-plugin`, the property page shows defaults for the same printer. Changing one value there writes a new SN- file from the defaults; from then on the app reads that file and the old settings no longer appear.

</details>

**`app-core-8`** App saves truncate the profile in place, and an empty or cut-off profile loads as defaults with no warning<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:1386](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1386)
<details><summary>What could happen</summary>

The PC loses power or the disk is full while the GUI/CLI saves. The INI is left empty or cut after its marker line. On the next start the app shows the defaults without any message. A property page save that reads the file at that moment also passes its 'no warnings' guard and writes the defaults back permanently.

</details>

**`app-core-9`** check\_identity ignores a changed or newly assigned Windows USB port, so the idle check can examine the wrong port or none<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:264](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L264)
<details><summary>What could happen</summary>

The device is removed in Device Manager and reconnected while the GUI is open, and Windows assigns USB003 instead of USB001, or the last Refresh had no port for it. Without another Refresh, check\_idle looks at the queues of the old port (or skips the check because usb\_port is None) while a job prints through USB003, and the command is sent into that job.

</details>

**`app-core-10`** query\_status keeps asking the other registers after a timeout, which takes 4 x timeout and can file a late answer under the wrong register<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:872](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L872)
<details><summary>What could happen</summary>

A printer accepts requests but does not answer: Status blocks for about 12 s holding the device lock (4 x --timeout in the CLI), with the queue checked only once at the start. If the answer to DLE EOT 1 arrives late, it is read as the answer to DLE EOT 2 and shown that way in 'Raw answers (DLE EOT 1..4)' and in the CLI's 'valid answers (registers 1-4)'.

</details>

**`app-core-11`** Spooler lists are read with one size query and no retry, so a job added in between makes the check fail with a buffer error<br>
Low. **Fixed**. [crates/rongta-app/src/spooler.rs:286](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/spooler.rs#L286)
<details><summary>What could happen</summary>

A second receipt is queued between the two EnumJobsW calls (or a printer is added between the two EnumPrintersW calls). The user sees 'Cannot read the print jobs on USB001. The data area passed to a system call is too small. (os error 122)' instead of the busy message, and `install` skips the identification receipts or `list` shows no queues.

</details>

**`app-core-12`** The refusal message ignores the job's pStatus text and the queue's own status and 'Use Printer Offline' attribute<br>
Low. **Fixed**. [crates/rongta-app/src/spooler.rs:367](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/spooler.rs#L367)
<details><summary>What could happen</summary>

The queue is set to 'Use Printer Offline', so its jobs never start. Every command, including Status, is refused with 'USB001 is busy: Windows is printing on it through X (1 job(s)). Try again when the jobs are done', which never happens, and nothing points to the offline setting. Likewise a fault that a monitor reports only as job status text is not shown.

</details>

**`app-core-13`** If only the read-back fails, queue::write and printer\_props::write report a failure although the settings were already changed<br>
Low. **Fixed**. [crates/rongta-app/src/queue.rs:1250](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/queue.rs#L1250)
<details><summary>What could happen</summary>

`wrongta-tool queue-settings Q --all-users --set drawer_kick=V1`: SetByPrinterName succeeds, then the WMI query for the read-back times out. The tool prints 'error: the printer properties did not arrive in time' and exits with 1. The administrator assumes nothing changed, while the cash drawer now opens on every job.

</details>

**`app-core-14`** A per-user queue write silently builds on the queue default when reading the user's own devmode fails, resetting the user's other options<br>
Low, likely but not proven. **Fixed**. [crates/rongta-app/src/queue.rs:1159](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/queue.rs#L1159)
<details><summary>What could happen</summary>

GetPrinter level 9 fails during 'Save for me' (for example because its size changed between the two calls). effective\_devmode falls through to the level 8 devmode, the change is merged into that, and the result is stored at level 9. The user's personal paper size, cut mode, code page and so on are replaced by the defaults for every user.

</details>

**`app-core-15`** The test page and text sending emit UTF-8 bytes, so accented letters and currency signs print as wrong characters<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:353](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L353)
<details><summary>What could happen</summary>

The user edits the test page in the GUI to check a receipt text such as 'Café £5 €3'. Each non-ASCII character is sent as 2 or 3 bytes, which a single-byte code page prints as separate wrong characters. The user concludes that the printer or the code page setting is broken.

</details>

**`app-core-16`** apply\_group does not say how much of a group reached the printer when a later frame fails<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:820](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L820)
<details><summary>What could happen</summary>

Apply Ethernet with a static address sends two frames: DHCP off, then the address. The connection drops after the first. The user sees 'write failed: The device disconnected.' and may believe nothing changed, but DHCP is now off and the printer has no new address.

</details>

**`app-core-17`** Refresh keeps the old status report when the selected printer was reconnected, even at another socket<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:468](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L468)
<details><summary>What could happen</summary>

Status shows 'paper out'. The user loads paper, power-cycles or moves the printer and presses Refresh. The page still shows the old report as the printer's state, because the port name (serial) is unchanged. The same happens when a different unit with the same serial number takes its place.

</details>

**`app-core-18`** format\_hex labels received data 'TX' and adds '...' when nothing was cut<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:932](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L932)
<details><summary>What could happen</summary>

'Query cutter count' asks users to read the raw answer in the Activity log. The answer appears as `received  TX 5F 01`, which reads as sent data. A frame of exactly 53 bytes looks truncated although it is complete.

</details>

**`app-core-19`** Empty input and empty replies are reported as success<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:757](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L757)
<details><summary>What could happen</summary>

Clicking 'Send hex' with an empty field takes the lock, opens the device, writes nothing and shows 'Send hex: done'. A cutter counter query answered with a zero-length read also ends as 'done' with an empty log line.

</details>

**`app-core-20`** The registry override and .lastsync snapshot API is unused, and its documentation describes behaviour that no longer exists<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:1348](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1348)
<details><summary>What could happen</summary>

A maintainer reads that registry values 'edited on the property page' are laid over the user's settings and that a snapshot must be recorded after each save, and wires it back in or debugs a sync that does not take place.

</details>

**`app-core-21`** The Print Schema parser needs quadratic time for an element with many attributes<br>
Nit. **Fixed**. [crates/rongta-app/src/queue.rs:187](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/queue.rs#L187)
<details><summary>What could happen</summary>

A broken or hostile printer driver returns a document within the 4 MiB limit whose root element has hundreds of thousands of attributes. Reading the queue settings then keeps a CPU core busy for minutes and the GUI's queue job does not finish.

</details>

**`app-core-22`** save\_default\_settings leaves has\_unsaved\_changes() true<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:613](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L613)
<details><summary>What could happen</summary>

A front end saves the default profile while no printer is selected. App still reports unsaved changes, so the next refresh does not select the only connected printer and try\_select refuses with 'the settings have unsaved changes'.

</details>

**`app-core-23`** An empty XDG\_CONFIG\_HOME (or APPDATA) stores the profile relative to the current directory<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:1444](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1444)
<details><summary>What could happen</summary>

XDG\_CONFIG\_HOME is set but empty on a development host. The tool writes ./wrongta/default.ini into whatever folder it was started in and does not find it from another folder.

</details>

**`app-core-24`** Changing the queue default without elevation reports only a bare error number<br>
Nit. **Fixed**. [crates/rongta-app/src/queue.rs:1083](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/queue.rs#L1083)
<details><summary>What could happen</summary>

`wrongta-tool queue-settings "Rongta ..." --all-users --set cut_mode=NoCut` from a normal prompt ends with 'error: cannot open queue Rongta ... (error 5)'. Nothing says that it must run as administrator.

</details>

### USB connection

22 findings.

**`usb-0`** The write timeout covers one whole WriteFile request, however large, so a long image is cancelled mid-raster while the printer is still printing normally<br>
Medium. **Fixed**. [crates/rongta-usb/src/lib.rs:492](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/lib.rs#L492)
<details><summary>What could happen</summary>

In the GUI, open Tools and use "Print logo" with a tall image. Up to 8000 rows are accepted, which is 576 KB at 72 bytes per row. The GUI timeout is fixed at 3 s and the README says the GUI has no timeout option. Once the printer's receive buffer is full, the bulk OUT pipe drains only as fast as paper moves. 8000 rows is about 1 m of paper: roughly 4 s at an assumed 250 mm/s, and over 10 s on a 90 mm/s 58 mm model. Printing two medium images back to back has the same effect, because the second write also waits for the first one's backlog. After 3 s WaitForSingleObject times out and CancelIoEx aborts a request that was making steady progress. The printer is left inside a GS v 0 band that was promised more data. The next command or Windows job is then swallowed as image dots. The user only sees "write failed: timed out writing to printer", with no advice to power-cycle.

</details>

**`usb-x0`** `usb-ids add`, `usb-ids remove` and `install --include-id` replace a stored ID list they could not read, without saying so<br>
Low. **Partly fixed**, see [above](#partly-fixed). [crates/rongta-tool/src/main.rs:1272](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1272)
<details><summary>What could happen</summary>

A deployment tool wrote IncludeUsbIds with the wrong type (REG\_SZ) or larger than 4096 bytes in a correctly protected HKLM\\SOFTWARE\\wrongta. An administrator runs `wrongta-tool usb-ids add 0FE6:8800`. The previous value is overwritten with this single ID and the command reports success. Malformed or unknown strings in a readable list are dropped the same way.

</details>

**`usb-1`** The queue-busy check uses the usb\_port cached at the last Refresh and is skipped when that is None; the fresh enumeration made right after opening is never used to correct it<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:249](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L249)
<details><summary>What could happen</summary>

(1) The GUI refreshes just after a printer is plugged in, before Windows has written its Port Number, so UsbPrinter.usb\_port is None. A queue on USB001 later prints a job. The user presses "Send now". check\_idle returns Ok because the cached port is None, and the command bytes land inside the job's raster data. (2) The printer is re-plugged and Windows gives the same interface another port number. The GUI still holds USB001, so check\_idle inspects the queues of USB001 while a job is printing on USB003. In both cases check\_identity passes, because it compares only path, id and port\_name.

</details>

**`usb-x1`** If a printer does not answer its ID query during `install`, its queue is created with the generic 80 mm driver without a warning, and later runs keep that queue<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:2491](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2491)
<details><summary>What could happen</summary>

An allowed 58 mm or 180 dpi printer is still starting when `install` runs and misses both 1284 queries. Its model is unknown, so the installer creates `Rongta Rongta (ID-...)` with the driver `Rongta Receipt 80mm`. The next `install`, when the printer answers, finds a queue on that USB port and keeps it, so the wrong paper width stays. The RP332 is an 80 mm/203 dpi model, so for it only the queue name is affected.

</details>

**`usb-2`** Instance identities leave out VID/PID, so two printers of different models with the same USB serial get the same identity and port name, which enumerate() documents as impossible<br>
Low. **Fixed**. [crates/rongta-usb/src/lib.rs:303](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/lib.rs#L303)
<details><summary>What could happen</summary>

An RP332 (0FE6:811E) and an allowed 0FE6:8800 both carry the USB serial 00000000000001, a typical placeholder. Windows keeps them apart because the device ID differs. Here both become `instance:00000000000001` and `RongtaUSB PORT:ID-00000000000001`. If they also share the 1284 serial, the serial-conflict fallback itself moves both to that same instance identity. Both printers then share one settings profile. --port and --id are always ambiguous, and the error tells the user to select one by its USB instance, which is also identical. `install` skips both and says 'their port names differ only in letter case', which is untrue here.

</details>

**`usb-3`** A 1284 reply shorter than its declared length is accepted, so a cut-off serial number becomes the printer's identity and is cached until the device arrives again<br>
Low. **Fixed**. [crates/rongta-usb/src/identity.rs:134](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/identity.rs#L134)
<details><summary>What could happen</summary>

A printer that is still starting ends the GET\_DEVICE\_ID transfer after the first 64-byte control packet. The prefix says 71 bytes but 64 arrive. The parser clamps to the bytes received and keeps the unterminated last field, so serial GD100000000000001 becomes GD100000000. The printer gets the wrong port name and profile, and a queue created now carries the wrong name. Two genuine units cut at the same place both become SN-GD100000000 and are reported as sharing a serial. The process keeps this answer for the whole arrival because it counts as a good reply.

</details>

**`usb-4`** No test touches windows.rs, although CI already has a Windows runner and most of the code can be tested without a printer<br>
Low. **Fixed**. [crates/rongta-usb/src/windows.rs:177](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L177)
<details><summary>What could happen</summary>

A maintainer changes overlapped\_request or DeviceLock, for example reuses the event without a reset, returns before reaping, or releases the mutex on the wrong thread. All host tests still pass, because Linux builds the stub in which DeviceLock is a no-op and Connection always fails. The defect ships as memory corruption or a lock that does not exclude. README and design.md list cancellation, partial counts, the lock and its DACL as unverified, and nothing automated would verify them.

</details>

**`usb-5`** A failed 1284 query looks the same as 'this printer has no serial number', so the identity changes silently and shared-serial detection can be bypassed<br>
Low. **Fixed**. [crates/rongta-usb/src/windows.rs:688](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L688)
<details><summary>What could happen</summary>

(1) A printer that normally identifies as SN-GD1... does not answer both 1.5 s attempts, for example while starting. The CLI starts a new process each time and has no cache, so `list` now shows ID-..., `--id serial:GD1...` reports 'no printer with identity', and `settings` loads and saves another profile. The GUI says 'the device at this USB port is now ID-... instead of SN-...', which sounds like a different printer. (2) Printers A and B share the serial 00000000 and `--id serial:00000000` is normally refused. If A does not answer, B looks unique and the command goes to B without a warning.

</details>

**`usb-6`** A non-empty reply with no recognisable field counts as a good 1284 ID and is cached for the whole device arrival<br>
Low. **Fixed**. [crates/rongta-usb/src/identity.rs:145](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/identity.rs#L145)
<details><summary>What could happen</summary>

The first query after power-on returns junk, or an ID exactly 256 bytes long with a little-endian prefix (00 01), which reads as big-endian 1. from\_device\_response returns Some with every field None. query\_1284\_id does not retry, cached\_1284\_id stores it, and the GUI shows an unknown printer under its ID- profile until the printer is re-plugged or the GUI restarts. Refresh does not help because the cache is used.

</details>

**`usb-7`** One silent printer adds about 3 s to every direct command on every healthy printer, while the healthy printer's device lock is held<br>
Low. **Fixed**. [crates/rongta-usb/src/windows.rs:696](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L696)
<details><summary>What could happen</summary>

Printer B is connected but its firmware does not answer control requests. Every status query, print or apply on printer A takes A's lock, opens A and calls enumerate() to check the identity. That queries B again, 2 x 1.5 s. With several silent devices the delays add up because interfaces are queried one after another. Other Wrongta programs waiting for A with the default 3 s timeout then report 'busy because another Wrongta program is using it'.

</details>

**`usb-9`** The 1284 query uses a 4096-byte buffer, above the 4094 bytes Microsoft recommends, and the retry repeats the same size<br>
Low, likely but not proven. **Fixed**. [crates/rongta-usb/src/windows.rs:90](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L90)
<details><summary>What could happen</summary>

An allowed non-RP332 printer or its host controller rejects a control transfer with this wLength. DeviceIoControl fails with error 23 (ERROR\_CRC), the retry fails in the same way, and the printer appears as 'Unknown printer' with an ID- identity and no serial, with no error shown.

</details>

**`usb-10`** An abandoned device lock is treated as a normal acquisition, so a command can be sent into the middle of the crashed holder's unfinished transfer<br>
Low, likely but not proven. **Partly fixed**, see [above](#partly-fixed). [crates/rongta-usb/src/windows.rs:914](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L914)
<details><summary>What could happen</summary>

The GUI is ended in Task Manager while it uploads logos (FS q) or prints an image. The mutex becomes abandoned. The next `wrongta-tool settings apply` acquires it immediately and sends its bytes, which the printer may consume as remaining image data. The settings are lost and a corrupted logo may be stored. Nothing tells the user that the previous program died mid-operation, although the code knew.

</details>

**`usb-14`** A later empty serial key erases a serial number that was already read<br>
Low. **Fixed**. [crates/rongta-usb/src/identity.rs:103](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/identity.rs#L103)
<details><summary>What could happen</summary>

Firmware reports `MFG:RONGTA;SN:GD1;SERN:;`, filling only one of the spellings this parser treats as the same key. The empty SERN value overwrites SN, so the printer falls back to its instance identity and, if that is socket-based, loses its profile when it moves to another USB port. An empty MFG or MDL repeat erases those fields in the same way.

</details>

**`usb-15`** A zero-length USB packet is treated as the end of input, so draining can stop in front of a stale status byte and a query can return no answer before its timeout<br>
Low, likely but not proven. **Fixed**. [crates/rongta-usb/src/lib.rs:530](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/lib.rs#L530)
<details><summary>What could happen</summary>

A printer sends a zero-length packet before or between answers. drain\_input sees Ok(0) and stops, leaving a late DLE EOT byte queued behind it. The next register query reads that byte as its own answer. Status bytes of all four registers share the same fixed bits, so the stale byte passes validation and the wrong register is decoded, for example 'paper OK' from an answer about the printer state. In query(), a zero-length packet ends the wait at once and the request fails with 'no answer' long before the timeout.

</details>

**`usb-16`** The administrator's USB ID list is ignored without any message when the registry key or value is rejected<br>
Low. **Fixed**. [crates/rongta-usb/src/windows.rs:626](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L626)
<details><summary>What could happen</summary>

An administrator or a deployment tool creates HKLM\\SOFTWARE\\wrongta with a user account as owner, or writes IncludeUsbIds as REG\_SZ. The allowed printers never appear. `wrongta-tool usb-ids list` prints only '0FE6:811E  Rongta, always handled', as if nothing were stored, and `list` finds no printer. There is no hint that a list exists but was rejected.

</details>

**`usb-8`** The identity check after opening compares cached 1284 data with itself, so a swap that leaves the arrival time unchanged is not detected<br>
Nit, likely but not proven. **Fixed**. [crates/rongta-usb/src/windows.rs:679](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L679)
<details><summary>What could happen</summary>

The GUI stays open while the PC sleeps. An identical printer without a USB serial, or one whose serial Windows ignores because this tool set IgnoreHWSerNum, is plugged into the same socket during sleep. If the hub driver sees the same descriptors on resume and does not re-enumerate, LastArrivalDate stays the same. enumerate() returns the old printer's 1284 serial from the cache, check\_identity passes, and settings or logos meant for printer A go to printer B.

</details>

**`usb-11`** instance\_from\_path cuts the instance at a '\#', so two printers whose USB serials contain '\#' get the same identity<br>
Nit. **Fixed**. [crates/rongta-usb/src/identity.rs:357](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/identity.rs#L357)
<details><summary>What could happen</summary>

Two printers of the same model have USB serials `ab#1` and `ab#2` and no 1284 serial. Both become instance:ab with the same port name and profile, so neither can be selected by --id or --port, and install skips both. A device can choose such a serial deliberately to collide with another printer's instance identity.

</details>

**`usb-12`** Serial numbers with bytes that are not UTF-8 are decoded lossily, so different serials become the same identity<br>
Nit. **Fixed**. [crates/rongta-usb/src/identity.rs:140](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/identity.rs#L140)
<details><summary>What could happen</summary>

Firmware that stores the serial in GBK, or with high bytes, reports B0 A1 B0 A2 on one unit and B1 A3 B4 A5 on another. Every invalid byte becomes U+FFFD, so both give the same token. Connected together, they are wrongly flagged as sharing a serial. Used one after the other on the same PC, the second silently takes over the first one's profile, and check\_identity cannot tell them apart in the same socket.

</details>

**`usb-13`** Bidirectional and zero-width characters from the device survive clean\_field and reach the CLI, the GUI and the model label<br>
Nit. **Fixed**. [crates/rongta-usb/src/identity.rs:174](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/identity.rs#L174)
<details><summary>What could happen</summary>

A device with an allowed USB ID reports a model or serial containing U+202E (right-to-left override) or zero-width characters. `wrongta-tool list` prints the serial and `info` prints model and serial raw, and the GUI shows the model in its printer list. The rest of the line, including the --id hint, can be displayed reversed, or two different serials can look identical when the user picks a printer.

</details>

**`usb-18`** Paper status is reported as unreadable during a job, although usbprint.sys offers a status request that does not use the data pipe<br>
Nit, likely but not proven. **Open**, see [above](#open). [crates/rongta-usb/src/windows.rs:83](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L83)
<details><summary>What could happen</summary>

The paper runs out during a Windows job. As design.md records for the RP332, Windows kept the job's printing flag set for the full 150 s observed and reported no fault, so Wrongta refuses the status query and can only suggest checking paper, cover and power.

</details>

**`usb-19`** An unreadable or oversized Base Name is treated as missing, so a port of another class is reported as USBnnn<br>
Nit. **Fixed**. [crates/rongta-usb/src/windows.rs:473](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L473)
<details><summary>What could happen</summary>

The interface's Base Name value exists but is not REG\_SZ, or is longer than 31 characters (64-byte buffer, ERROR\_MORE\_DATA). The code falls back to "USB" and returns USB003 for a port that is not USB003. The queue check and queue creation would then act on another printer's port.

</details>

**`usb-20`** overlapped\_request takes shared references to the OVERLAPPED while the kernel may still be writing to it<br>
Nit. **Fixed**. [crates/rongta-usb/src/windows.rs:211](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-usb/src/windows.rs#L211)
<details><summary>What could happen</summary>

The request is pending and the kernel holds the pointer made from `&mut ov`. The code then creates `&ov` for CancelIoEx and GetOverlappedResult while the kernel can update Internal and InternalHigh. Under Rust's aliasing rules, memory behind a shared reference to a type without UnsafeCell must not change, and using `ov` directly invalidates the earlier raw pointer. I know of no miscompilation today, because the references immediately become raw pointers in FFI calls. The function's safety argument is still incomplete, and a future refactor could turn it into a real fault.

</details>

### Unusual Windows installations

21 findings.

**`windows-environments-0`** An elevated GUI or CLI that runs under a different account (Windows 11 Administrator protection, or a standard user entering an admin's password) reads and saves 'your own settings' in that other account's profile without saying so.<br>
Medium. **Fixed**. [crates/rongta-app/src/lib.rs:1438](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1438)
<details><summary>What could happen</summary>

Administrator protection is on, or a cashier account elevates with an administrator's password. The user right-clicks wrongta-gui \> Run as administrator, as README requires for 'Install driver + create queues'. In the same window they set density and Wi-Fi and press Save, then change cut mode on the Windows queue settings tab and press 'Save for me'. The GUI reports 'Settings saved' and 'Saved the settings of X for you (read back from your own settings)'. Both went to the other account: %APPDATA%\\Wrongta of the elevated profile, and that account's HKCU per-user DEVMODE (SetPrinter level 9). The cashier's print jobs and the normally started GUI show nothing changed. `wrongta-tool queue-settings Q --set buzzer=V1` and `settings set` from an elevated prompt behave the same way.

</details>

**`windows-environments-1`** When wrongta-gui cannot create its OpenGL window it exits with no visible message if it was started from Explorer, a shortcut, the property page or `wrongta-tool gui`.<br>
Medium. **Fixed**. [crates/rongta-gui/src/main.rs:74](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/main.rs#L74)
<details><summary>What could happen</summary>

On a VM, a Hyper-V basic display, some Remote Desktop sessions, or a till PC with the Microsoft Basic Display driver, only OpenGL 1.1 is available. The user double-clicks wrongta-gui.exe and nothing happens. 'Open full tool' on the property page and `wrongta-tool gui` also look successful, because the process did start; the CLI exits 0. The wrong-architecture refusal at line 29 is silent in the same way.

</details>

**`windows-environments-2`** A profile file that is not UTF-8 is loaded as all defaults, and the next save overwrites it, so every stored setting including the Wi-Fi name and key is lost.<br>
Medium. **Fixed**. [crates/rongta-app/src/lib.rs:1207](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1207)
<details><summary>What could happen</summary>

A user edits %APPDATA%\\Wrongta\\RongtaUSB\_PORT\_SN-....ini or default.ini and saves it as ANSI (the default of Notepad before Windows 10 1903, and of PowerShell 5.1 Set-Content) with an SSID such as 'Küche', or writes it with PowerShell 5.1 `>` (UTF-16LE). Then `wrongta-tool settings set wifi_mode 1` prints one warning, saves, exits 0 and replaces the file with defaults plus that one value. In the GUI a toast says some values use their defaults, and one press of Save does the same.

</details>

**`windows-environments-6`** The GUI bundles no Chinese, Japanese, Korean, Arabic, Hebrew or Thai glyphs, so queue names, paths and Windows' own error messages show as boxes on those systems.<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:179](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L179)
<details><summary>What could happen</summary>

On Chinese Windows a print queue is named '厨房打印机'. The printer list, Dashboard and queue tab show identical replacement boxes for it, so two printers cannot be told apart by name. Every failure that includes a Windows error text ('... failed: 拒绝访问。 (os error 5)') is unreadable too, because io::Error uses the localised FormatMessage text.

</details>

**`windows-environments-3`** If USB enumeration fails, the CLI says it uses the default profile but starts from built-in defaults, and `settings set` then overwrites default.ini with them.<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:707](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L707)
<details><summary>What could happen</summary>

rongta\_usb::enumerate() returns an error (a SetupAPI failure; always on non-Windows builds). `wrongta-tool settings set wifi_ssid Kueche` followed by `wrongta-tool settings set density 3` leaves default.ini with density=3 and an empty SSID. `settings list` shows defaults although default.ini holds other values. Each command prints 'using the default profile' and exits 0. On Windows this needs an enumeration failure, which should be rare; with a successful but empty enumeration the profile is loaded correctly.

</details>

**`windows-environments-4`** A UTF-8 byte order mark breaks INI files: import is refused with 'line 1: expected key=value', and a saved profile silently falls back to the old text syntax, so quoted values keep their quote characters.<br>
Low. **Fixed**. [crates/rongta-settings/src/ini.rs:164](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L164)
<details><summary>What could happen</summary>

The user opens an exported INI or a profile in Notepad on Windows 10 before 1903 ('UTF-8' there always writes a BOM), or writes it with PowerShell 5.1 `Set-Content -Encoding UTF8`. Import fails with a message that points at a comment line that looks correct. If the file is the profile itself, it loads, but the SSID ' My Shop ' becomes '" My Shop "' with literal quotes, and escapes such as \\t and \\" are no longer decoded. The next save writes the wrong value.

</details>

**`windows-environments-5`** Piped output of `queues`, `list` and `ports` is always UTF-8, so in Windows PowerShell 5.1 and cmd scripts a queue name with non-ASCII letters is garbled and cannot be passed back to `queue-settings` or `identify`.<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:1398](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1398)
<details><summary>What could happen</summary>

On a German PC (code page 850): `$q = wrongta-tool queues; wrongta-tool queue-settings $q --set cut_mode=NoCut` with a queue renamed to 'Küche'. \$q becomes 'K├╝che' and the tool answers 'error: K├╝che is not a Rongta print queue (see `wrongta-tool queues`)'. On Japanese (932) and Chinese (936) systems two bytes merge into other characters. The same applies to `for /f` in cmd. Typing the name by hand works, so it looks random.

</details>

**`windows-environments-7`** `wrongta-tool identify` prints nothing and exits 0 when it has no terminal, so a script or remote session believes the receipt was sent.<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:1201](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1201)
<details><summary>What could happen</summary>

An administrator runs `wrongta-tool identify "Kitchen"` through PowerShell remoting, a scheduled task or with output captured. The tool prints the question, 'no (no terminal to ask on)' and 'Not printed.', and exits 0. There is no option to confirm in advance, so the command cannot be used unattended at all.

</details>

**`windows-environments-8`** `wrongta-tool install` with no printer connected exits 0 and never says that no printer was found and no queue was created.<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:976](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L976)
<details><summary>What could happen</summary>

Intune, SCCM or an administrator runs the install before the printer is switched on, or while it uses another driver. The output is only 'driver: Rongta Receipt 80mm ...' lines and the exit code is 0. The deployment is reported as complete, but no user has a printer. In the GUI the same case shows a green 'Windows printers installed (0 queue(s))'.

</details>

**`windows-environments-9`** There is no supported unattended installation: deployment tools cannot tell success, reboot needed, partial success and failure apart, and nothing documents what runs as SYSTEM.<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:897](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L897)
<details><summary>What could happen</summary>

An IT department deploys Wrongta with Intune or SCCM in SYSTEM context. (1) A program file was in use and its old copy is deleted at the next reboot: only a warning, exit 0. (2) UniDrv files are waiting in 3\\New for a reboot: exit 1, reported as a failed install although Windows needs a restart. (3) Two printers share a serial number: the IgnoreHWSerNum question is answered 'no' and an identification receipt is skipped for each queue, visible only in captured output. (4) `settings import --file shop.ini` in the same script exits 0 but writes to C:\\Windows\\System32\\config\\systemprofile\\AppData\\Roaming\\Wrongta, which no user ever reads.

</details>

**`windows-environments-11`** The identification receipt drops every non-ASCII character of the queue name, so for a Chinese or Cyrillic name the 'Queue:' line is empty.<br>
Low. **Fixed**. [crates/rongta-driver/src/serials.rs:199](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/serials.rs#L199)
<details><summary>What could happen</summary>

Two printers have queues '厨房' and '前台' and share a serial number. `install` offers 'which printer is this?' receipts to tell them apart. Both receipts print 'Queue: ' with nothing after it. 'Küche' prints as 'Kche'. Only the USB port and instance lines still differ.

</details>

**`windows-environments-12`** The GUI's 'Text and formatting' print sends non-ASCII text as raw UTF-8 with no warning, so umlauts, the euro sign and CJK text print as wrong characters.<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4081](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4081)
<details><summary>What could happen</summary>

The user types 'Grüße 5 €' under Tools and presses Print. The printer interprets each UTF-8 byte in its current single-byte code page, or byte pairs as Chinese characters in Chinese mode, and prints several wrong characters. The GUI reports 'Print text: done'. The CLI documents this for `send --text`; the GUI shows nothing.

</details>

**`windows-environments-13`** INI export uses a path relative to the GUI's working directory and confirms only the bare file name, so from an elevated or property-page start the file lands in, or is refused by, a system folder.<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:3267](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3267)
<details><summary>What could happen</summary>

The user opens the GUI with 'Open full tool' (working directory %ProgramFiles%\\Wrongta) and presses Export: 'Cannot write rongta-settings.ini: Access is denied. (os error 5)'. When the GUI was started with 'Run as administrator', the working directory is usually C:\\Windows\\System32. The export succeeds there and the message is 'Wrote rongta-settings.ini', with no folder. With 'Export secrets' ticked, the Wi-Fi key is then in a file the user cannot find.

</details>

**`windows-environments-14`** `wrongta-tool gui` passes its own output handles to the GUI, so a script that captures or pipes the command waits until the GUI window is closed.<br>
Low. **Fixed**. [crates/rongta-tool/src/main.rs:688](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L688)
<details><summary>What could happen</summary>

`$x = wrongta-tool gui`, `wrongta-tool gui | Out-Null`, or a management agent that reads the command's output: the tool itself exits at once, but the reader never sees the end of the pipe while the GUI is open. The script or agent hangs. README says '`gui` exits 0 as soon as the GUI process has started'.

</details>

**`windows-environments-16`** Two installers running at the same time (a deployment tool and a user's GUI, or two sessions) are not kept apart and can delete each other's staged driver files.<br>
Low, likely but not proven. **Fixed**. [crates/rongta-driver/src/install.rs:2815](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2815)
<details><summary>What could happen</summary>

SCCM runs `wrongta-tool install` as SYSTEM while an administrator presses 'Install driver + create queues'. Run A writes WRONGTA\_\*.GPD into the shared driver directory. Run B finds the same bytes and plans 'use the file in place'. A finishes and deletes the file it wrote, and B's AddPrinterDriver then fails with a missing file. Alternatively both plan a copy and the second fails because the file exists, or both choose the same free queue name and the second AddPrinter fails. If one run is restoring files it also stops the spooler under the other.

</details>

**`windows-environments-19`** `uninstall` and 'Remove all Rongta queues' treat Remote Desktop redirected printers with a Rongta driver as local queues and would delete them.<br>
Low, likely but not proven. **Fixed**. [crates/rongta-driver/src/install.rs:2783](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2783)
<details><summary>What could happen</summary>

On a terminal server where 'Use Remote Desktop Easy Print printer driver first' is turned off and the Rongta driver is installed, clients' redirected receipt printers appear as local printers with that driver. An administrator who runs `wrongta-tool uninstall` to clean up the server also deletes the redirected printers of the sessions it can see. There is no confirmation in the CLI, and those users cannot print until they reconnect.

</details>

**`windows-environments-10`** `queue-settings` accepts a queue name only in exactly the same letter case, and `identify` ignores case only for ASCII letters, although Windows treats printer names as case-insensitive.<br>
Nit. **Fixed**. [crates/rongta-tool/src/main.rs:1462](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1462)
<details><summary>What could happen</summary>

The queue is 'Küche'. `wrongta-tool queue-settings küche` answers 'küche is not a Rongta print queue (see `wrongta-tool queues`)'. `wrongta-tool identify KÜCHE` answers 'no local print queue named KÜCHE'. `identify receipt` works for 'Receipt', but `queue-settings receipt` does not. The message says the queue is not a Rongta queue, which sends the user after a driver problem.

</details>

**`windows-environments-15`** A connection to a shared printer (`\\server\queue`) is rejected with 'is not a Rongta print queue', which hides that only local queues are supported.<br>
Nit. **Fixed**. [crates/rongta-tool/src/main.rs:1465](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-tool/src/main.rs#L1465)
<details><summary>What could happen</summary>

A second till prints to the receipt printer shared by the first. The user runs `wrongta-tool queue-settings "\\TILL1\Receipt"` to change their own cut setting. The answer is '\\\\TILL1\\Receipt is not a Rongta print queue (see `wrongta-tool queues`)', although Windows shows the Rongta driver for it. `identify` answers 'no local print queue named ...'. The GUI shows no queue at all.

</details>

**`windows-environments-17`** If Windows cannot resolve the name `NT SERVICE\Spooler`, the installer has no fallback SID for it and refuses the driver folder, while it does have one for the newer print service account.<br>
Nit. **Fixed**. [crates/rongta-driver/src/secure_fs.rs:733](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/secure_fs.rs#L733)
<details><summary>What could happen</summary>

LookupAccountNameW fails for the service account, for example while the LSA or RPC is unavailable. If the spooler's service SID holds write rights on spool\\drivers, spooler\_sids() then returns only the PrintSpoolerService SID and check\_spooler\_object treats the ordinary spooler entry as an untrusted writer. The install stops with a permissions message that shows only a raw S-1-5-80-... value.

</details>

**`windows-environments-18`** One local queue whose name is not valid UTF-16 blocks every direct printer command and `identify`, because the queue list fails as a whole.<br>
Nit, likely but not proven. **Fixed**. [crates/rongta-app/src/spooler.rs:337](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/spooler.rs#L337)
<details><summary>What could happen</summary>

Some other software created a queue with an unpaired surrogate in its name, for example an emoji cut in half by a length limit. status, test, cut, send and all GUI device actions on the Rongta printer then fail with 'The printer entry is unreadable.' although that queue uses another port. The message does not say which queue is at fault. `queues` and `list` still work, because the driver crate replaces the bad unit instead.

</details>

**`windows-environments-20`** The 'busy' message for the device lock does not say that the other program may run in another user's session, where this user cannot see or close it.<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:225](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L225)
<details><summary>What could happen</summary>

Two people share a till with fast user switching. User A's GUI is sending a logo upload, which can hold the lock for up to about 45 seconds, while user B presses Status. B sees 'RongtaUSB PORT:... is busy because another Wrongta program is using it' and finds no other Wrongta window. The message also uses the internal port name, not the queue name shown in the list.

</details>

### Upgrade and removal

16 findings.

**`upgrade-lifecycle-0`** Any change to a generated GPD byte blocks installation on every 0.4.0 PC; the only way forward is to delete all queues and the driver<br>
Medium. **Fixed**. [crates/rongta-driver/src/driver_files.rs:502](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/driver_files.rs#L502)
<details><summary>What could happen</summary>

1\) A PC runs 0.4.0 with two RP332 queues, one renamed to the name the POS software uses, with sharing, permissions and per-user settings. 2) The next release changes one GPD byte, for example a label. 3) The user runs `wrongta-tool install`. install\_program\_files replaces the programs first (install.rs:2832). The driver plan then fails on the hash, and install\_all\_with returns before any queue work (install.rs:2869-2883). 4) A newly connected third printer gets no queue either. 5) The message tells the user to remove all queues that use the driver, then the driver. Renamed queue names, sharing, permissions, defaults for every user, per-user settings and drawer/panel properties are lost, because create\_queue makes default queues with generated names. Until then the new programs run with the old driver and install exits 1.

</details>

**`upgrade-lifecycle-1`** No test pins the GPD bytes, so a label edit in SETTING\_DEFS silently makes the next release un-upgradable<br>
Medium. **Fixed**. [crates/rongta-driver/src/gpd.rs:270](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/gpd.rs#L270)
<details><summary>What could happen</summary>

A maintainer (or one of the fix agents working on this branch) rewords a setting label, changes a default or adds an option in crates/rongta-settings/src/lib.rs to improve the GUI. The same table feeds the GPD. All tests pass, the release ships, and every 0.4.0 PC is refused as described in the first finding.

</details>

**`upgrade-lifecycle-x0`** No test checks the command bytes that the GPD sends for the left margin, so a wrong encoder ships unnoticed<br>
Low. **Fixed**. [crates/rongta-settings/src/lib.rs:1961](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L1961)
<details><summary>What could happen</summary>

Someone edits the left\_margin encoder (GS L nL nH), for example to scale the value. Every Windows queue then prints with a margin 8 times too large when a margin is selected, and the test suite still passes.

</details>

**`upgrade-lifecycle-2`** The documented driver removal can leave the old GPD in the version-3 folder, and the next install then refuses that file with a misleading message<br>
Low, likely but not proven. **Fixed**. [crates/rongta-driver/src/driver_files.rs:216](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/driver_files.rs#L216)
<details><summary>What could happen</summary>

1\) The user follows the refusal text or README.md:956 and removes the queues and the driver with Print Management, printui or Remove-PrinterDriver. 2) If that tool removes only the registration, the old spool\\drivers\\x64\\3\\WRONGTA\_80\_203.GPD stays. 3) The next `install` sees the driver as missing, plans an add, and version3\_precheck fails on the leftover. The queues are already gone, so the PC cannot print until someone deletes the file by hand, which no message or document suggests.

</details>

**`upgrade-lifecycle-4`** Downgrading to 0.4.0 replaces the programs with older ones and then refuses the newer driver, so backing out a bad release costs all queues again<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:2832](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L2832)
<details><summary>What could happen</summary>

1\) The next release ships with a changed GPD and has a problem at a shop. 2) The admin runs the 0.4.0 zip's `wrongta-tool install`. 3) The 0.4.0 programs overwrite the newer ones without comment. 4) The driver step refuses because the installed GPD hash differs. The PC now has old programs, a new driver and an install error, and the only instruction is to delete all queues and the driver.

</details>

**`upgrade-lifecycle-5`** An older Wrongta driver, a tampered GPD and a downgrade all give the same message, with no version information<br>
Low. **Fixed**. [crates/rongta-driver/src/driver_files.rs:498](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/driver_files.rs#L498)
<details><summary>What could happen</summary>

An admin upgrading a fleet sees 'The SHA-256 hash of WRONGTA\_80\_203.GPD differs from the installer copy'. Nothing says whether this is a normal older version, a newer version, or a file someone changed. The advice to delete the queues is the same in all cases.

</details>

**`upgrade-lifecycle-6`** The hidden --ui-plugin option locks a PC out of plain installs, and out of every later release even when the GPD is unchanged<br>
Low. **Fixed**. [crates/rongta-driver/src/driver_files.rs:477](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/driver_files.rs#L477)
<details><summary>What could happen</summary>

A support person runs `wrongta-tool install --ui-plugin` once for diagnostics. Later a plain `install`, or the GUI's 'Install driver + create queues' button, which always uses the default options, fails because the driver lists extra files. Running with --ui-plugin again works only until the next release, because wrongta\_ui.dll is rebuilt and its hash differs. The reverse (plain install first, then --ui-plugin) fails too. Each way out needs the removal of all queues.

</details>

**`upgrade-lifecycle-7`** With no printer connected, one outdated driver variant that nothing uses blocks the whole install<br>
Low. **Fixed**. [crates/rongta-driver/src/install.rs:1934](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/install.rs#L1934)
<details><summary>What could happen</summary>

v0.3.0 installed all four variants. The user removes and replaces only the 80mm driver, as the installer asked with the printer connected. Later they run `install` with the printer switched off. driver\_variants\_for falls back to all four variants, the old 58mm driver fails the check, and the run ends with an error although the 80mm driver is fine.

</details>

**`upgrade-lifecycle-8`** Nothing enforces that queue option names keep their meaning, although saved tickets, scripts and printer properties refer to them by name<br>
Low. **Fixed**. [crates/rongta-settings/src/lib.rs:807](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/lib.rs#L807)
<details><summary>What could happen</summary>

A later release redefines V8 of left\_margin from 8 dots to 8 mm, or reorders buzzer values. A script with `queue-settings --set left_margin=V8`, or a queue setting read from the old driver and re-applied by name, then selects a different physical result with no error. If an option is removed instead, plan\_changes fails with '\<id\> has no option \<option\> on this queue' and existing scripts stop working.

</details>

**`upgrade-lifecycle-9`** After an upgrade from 0.3.0 the programs silently start with default settings; nothing at run time mentions the old profile folder<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:1435](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1435)
<details><summary>What could happen</summary>

A 0.3.0 user has profiles in %APPDATA%\\Rongta, upgrades to 0.4.0 or later and starts the GUI. It shows built-in defaults for the printer. The user saves or applies them and sends default density, width or Wi-Fi values to a configured printer. The move is described only in README.md:897-903; docs/windows-integration.md 'Upgrading' does not mention it.

</details>

**`upgrade-lifecycle-11`** The elevated installed tool can be another version than the running GUI, and nothing compares or shows versions<br>
Low. **Fixed**. [crates/rongta-app/src/elevate.rs:270](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/elevate.rs#L270)
<details><summary>What could happen</summary>

A user unzips only the new wrongta-gui.exe, or the tool failed to copy during an upgrade. They press 'Save for every user'. The GUI elevates the older %ProgramFiles%\\Wrongta\\wrongta-tool.exe with the new GUI's arguments. If a later version adds or renames a setting or flag, the old tool exits with an error after the UAC prompt, and the user cannot tell that the versions differ.

</details>

**`upgrade-lifecycle-13`** A staged GPD left in the shared driver folder blocks a later version<br>
Low. **Fixed**. [crates/rongta-driver/src/driver_files.rs:300](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-driver/src/driver_files.rs#L300)
<details><summary>What could happen</summary>

An earlier run could not delete its staged spool\\drivers\\x64\\WRONGTA\_80\_203.GPD (a scanner held it, or the PC lost power). That run reported at most a warning. A later version with another GPD finds the file, and decide\_placement refuses. The user is not told that the file is a harmless leftover.

</details>

**`upgrade-lifecycle-14`** The lists of leftovers omit the old profile folder with its possible plain-text Wi-Fi key, driver backups and old GPD files<br>
Low. **Fixed**. [README.md:952](https://github.com/0x9-ca/wrongta/blob/faa7e66/README.md#L952)
<details><summary>What could happen</summary>

A 0.3.0 user upgrades, later decommissions the PC and follows the 'What stays behind' table. %APPDATA%\\Rongta stays with a plain-text Wi-Fi key, because the table lists only %APPDATA%\\Wrongta. %ProgramFiles%\\Rongta with the old rongta-tool.exe also stays, and scripts or shortcuts that point to it keep running the old version against the old profiles.

</details>

**`upgrade-lifecycle-12`** A profile with a newer format marker is read as the oldest format, without a warning<br>
Nit. **Fixed**. [crates/rongta-settings/src/ini.rs:164](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-settings/src/ini.rs#L164)
<details><summary>What could happen</summary>

A later release bumps the marker to 'rongta-settings format 3'. The user downgrades, or a roaming profile is opened on a PC with the older version. That version takes text values literally, so an SSID or Wi-Fi key that was written quoted or escaped is loaded with the quotes and backslashes. 'Apply' then sends the wrong Wi-Fi key to the printer, and 'Save' stores it.

</details>

**`upgrade-lifecycle-15`** There is no upgrade section for 0.4.0 to a later version and no maintainer rule about GPD changes<br>
Nit. **Fixed**. [docs/windows-integration.md:261](https://github.com/0x9-ca/wrongta/blob/faa7e66/docs/windows-integration.md#L261)
<details><summary>What could happen</summary>

A 0.4.0 user downloads the next release and looks for upgrade steps. The only section is 'Upgrading from v0.3.0 and earlier', which says the driver differs and must be removed. The user deletes working queues although the driver may be unchanged and `install` would have kept it.

</details>

**`upgrade-lifecycle-16`** This clone has no tag for the hardware-tested 0.4.0<br>
Nit. **Fixed** (The release v0.4.0 now has its tag on the tested commit). [Cargo.toml:16](https://github.com/0x9-ca/wrongta/blob/faa7e66/Cargo.toml#L16)
<details><summary>What could happen</summary>

Someone later needs the exact bytes that ran on the tested PCs, for example to rebuild the known-hash table. `git tag` ends at v0.3.0 and several commits carry version 0.4.0, so it is unclear which one was tested.

</details>

### Window: everything else

38 findings.

**`gui-state-0`** Unsaved profile edits can never be saved to their printer once it has been off or unplugged during one Refresh; the user is trapped between 'select a printer' and 'discard'<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:2050](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2050)
<details><summary>What could happen</summary>

User edits settings of the only printer (or of one of several), switches the printer off, presses Refresh, switches it on and presses Refresh again. The edits are 'kept' but nothing gets selected. Save is disabled. Clicking the printer asks 'Unsaved changes'; 'Save, then switch' fails with 'no printer selected' and closes the dialog. The only ways out are Discard, or the non-obvious Export INI / Discard / Import. The same happens when any setting is edited, imported, or Defaults is pressed with no printer connected and the first printer is then plugged in.

</details>

**`gui-state-2`** Closing the window discards unsaved settings, unsaved queue settings and an edited logo list without asking<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:4453](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4453)
<details><summary>What could happen</summary>

User changes Ethernet or paper settings (the bar shows 'modified'), or edits the Windows queue settings, or arranges a list of logos, and closes the window with X or Alt+F4. Everything is lost with no question, although merely clicking another printer does ask.

</details>

**`gui-state-4`** Long errors push the banner's 'dismiss' button out of the window, so the banner cannot be dismissed<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:2565](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2565)
<details><summary>What could happen</summary>

Any error long enough to wrap, for example querying a printer that ran out of paper during a job. The button is drawn to the right of the wrapped text, partly or wholly outside the window. The banner 'stays until dismissed', so it stays for the session, takes page height, and can later push the Settings buttons out of the window. Widening the window does not help while the text still wraps.

</details>

**`gui-state-5`** At Windows text sizes from 150% controls are cut off, and at 200% to 225% Save, Load, Defaults, Export and Import cannot be reached in the default window<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:2933](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2933)
<details><summary>What could happen</summary>

A low-vision user has Windows Text size at 200-225%. Without a remembered value the program starts with that size, so in the default 1180x760 window the Settings page has no visible Save, Load, Defaults, Export, Import, 'Save for me' or 'Windows printer properties', and there is no scroll bar to reach them. On Tools most Print buttons are beyond the right edge. At 100% in the program's own minimum size (900x560) 'Print QR' is already cut off.

</details>

**`gui-state-6`** The GUI is built without egui's clipboard support, so nothing can be pasted from or copied to other programs<br>
Medium. **Fixed**. [crates/rongta-gui/Cargo.toml:14](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/Cargo.toml#L14)
<details><summary>What could happen</summary>

User copies an image path, a MAC/IP address or hex data and presses Ctrl+V in Wrongta: nothing happens. When 'Save for every user' fails, the GUI says 'To see the reason, run this command in PowerShell as administrator' and shows a long quoted command that cannot be copied. Activity log text and error messages cannot be copied into a support mail either.

</details>

**`gui-state-x0`** A Windows queue read error stays on the queue tab after a successful Refresh<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2066](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2066)
<details><summary>What could happen</summary>

The Print Spooler is stopped when the queue is first read, so the tab says 'Cannot read the Windows print queues'. The user starts the spooler and presses Refresh. The printer list shows the queue name again, but the Windows queue settings tab keeps the old error for the session until its own Retry or Reload is pressed. The Dashboard reads the same stored error and has no Retry button.

</details>

**`gui-state-1`** Saving Windows queue settings writes to a remembered queue name without checking that this queue still prints to the selected printer, so another printer's queue can be changed<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:3468](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3468)
<details><summary>What could happen</summary>

Two printers: 'Kitchen' on USB001 and 'Bar' on USB003. The user has an unsaved queue edit for printer 1, then swaps the two queue names in Windows (they were labelled the wrong way round) or changes a queue's port. Pressing Refresh keeps the panel on 'Kitchen' because edits exist. Save for me / Save for every user then writes to 'Kitchen', which is now printer 2, and reports success. Without any edit pending the same happens if the rename is done and Refresh is not pressed.

</details>

**`gui-state-x1`** The app's Save writes the profile in place, so a failed write leaves an empty profile file and the next load silently uses defaults<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs:1386](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L1386)
<details><summary>What could happen</summary>

The disk or quota is full, or the program is ended during Save. The old profile is truncated before the new text is written. The user sees 'Save failed', but the previous settings are gone. An empty INI loads as defaults with no warning.

</details>

**`gui-state-x2`** The Windows printers page has no scroll area, so 'Install driver + create queues' is below the window at 200% text size<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4174](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4174)
<details><summary>What could happen</summary>

A user with Windows Text size 200% or 225% opens the Windows printers page in the default 1180x760 window. The page ends before the port monitor row, the long source folder note and the button row, and nothing scrolls. The user must maximise the window or lower the text size.

</details>

**`gui-state-3`** A profile file that cannot be read is replaced by defaults, and the next Save silently overwrites it; the message says only '1 saved setting(s) could not be loaded'<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2285](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2285)
<details><summary>What could happen</summary>

A profile was saved as 'Unicode' (UTF-16) from Notepad, contains one non-UTF-8 byte, or is locked by sync/AV when the printer is selected. The whole profile falls back to the built-in defaults. A toast shows for 6 s '1 saved setting(s) could not be loaded and use their defaults'. The user changes one value and presses Save: the file with all previous settings (IP, MAC, text) is gone.

</details>

**`gui-state-7`** Direct image printing sends the whole raster in one USB request with a 3 second limit, so tall images are cut off and leave the printer waiting for raster data<br>
Low, likely but not proven. **Fixed**. [crates/rongta-gui/src/gui.rs:1925](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L1925)
<details><summary>What could happen</summary>

Tools \> Print logo with an image near the advertised limit ('at most 8000 dots tall', about 1 m of paper, 576 KB at 80 mm width). Printing takes longer than 3 s, usbprint accepts data only as fast as the printer drains it, the request is cancelled at 3 s and the GUI reports 'write failed ... (after N of M bytes)'. The interrupted GS v 0 band (up to 2047 rows x 72 bytes = 147 KB) is still open, so the start of the next receipt or command is swallowed as image data. Any image fails the same way when the printer pauses, for example when its cover is opened.

</details>

**`gui-state-8`** Results of a job on another printer do not say which printer, and an old error stays at the top after switching printers<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2138](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2138)
<details><summary>What could happen</summary>

With two RP332: start 'Test page' or 'Query status' on printer A, select B, and A's job fails or finishes. The banner over B's page says 'Test page failed: ...' and the toast says 'Query status: done' while B's Status page says 'No status queried yet.' The user troubleshoots or re-prints on the wrong printer.

</details>

**`gui-state-9`** Screen readers get nothing from the window: accessibility support is not compiled in, and the setting controls have no names<br>
Low. **Fixed**. [crates/rongta-gui/Cargo.toml:14](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/Cargo.toml#L14)
<details><summary>What could happen</summary>

A user of Narrator or NVDA opens the program and hears only the window title. No button, setting or error can be read or operated. Once support is compiled in, every toggle would still be announced only as 'On' or 'Off' and every drop-down without its setting's name.

</details>

**`gui-state-10`** Text in Chinese, Japanese, Korean, Arabic, Hebrew or Thai is drawn as empty boxes<br>
Low. **Fixed**. [crates/rongta-gui/Cargo.toml:14](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/Cargo.toml#L14)
<details><summary>What could happen</summary>

On a Chinese or Japanese Windows the queues have local names and Windows error texts (FormatMessage through std::io::Error) are localized. The printer list shows boxes instead of the queue names, so two printers cannot be told apart by name, and the reason of every error is unreadable.

</details>

**`gui-state-11`** Closing the window during a print or configuration write kills the write in the middle<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:1927](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L1927)
<details><summary>What could happen</summary>

The user prints a large image on Tools or confirms 'Apply Ethernet address' (several frames, 100 ms apart) and closes the window at once. The process ends with the USB write cancelled: the printer keeps waiting for the rest of the GS v 0 band and swallows the next receipt's first bytes, or only some of the group's frames are applied, without any message.

</details>

**`gui-state-12`** A slow queue read that finishes after a Refresh puts an older queue list back<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:3530](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3530)
<details><summary>What could happen</summary>

The Dashboard or the queue tab starts reading the queue (list first, then seconds of print capabilities). Meanwhile the user renames the queue in Windows and presses Refresh, which shows the new name. When the read finishes, the list, the port panel and the queue tab go back to the old name, and Save then addresses a queue that no longer exists or now belongs to another printer.

</details>

**`gui-state-13`** A Refresh that is running when an installation finishes hides the new queues until the next manual Refresh<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2153](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2153)
<details><summary>What could happen</summary>

The user presses 'Install driver + create queues', then Refresh while it runs. The enumeration listed the queues before they were created. After 'Windows printers installed (2 queue(s))' every printer still shows 'No Windows print queue' and the queue tab says to add a queue.

</details>

**`gui-state-14`** A failed background read of the queue or port monitor restarts every frame, flooding the log and re-raising the error banner<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2721](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2721)
<details><summary>What could happen</summary>

The queue read panics on an unexpected ticket (the release profile turns overflows into panics) or the thread cannot be started. The Dashboard and the queue tab start it again on the next frame, forever: endless spooler calls, an error banner that returns the moment it is dismissed, and an Activity log growing by one entry per run. The port monitor check on the Windows page (line 4211) has the same pattern and also blinks the Install button.

</details>

**`gui-state-15`** After the selected printer disappears, Refresh silently makes another printer the target of all commands<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2050](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2050)
<details><summary>What could happen</summary>

Three printers, the third is selected and the user works on the Tools page. The printer loses power, the user presses Refresh, and the first printer in the list becomes selected. The next Print, Send hex or 'Feed + cut' goes to a different till's printer. The Tools page itself does not name the target; the top bar shows only the model, which is the same for identical printers.

</details>

**`gui-state-16`** After a status query that could not open the printer, the Status page says 'No status queried yet.' and drops the last known status<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4149](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4149)
<details><summary>What could happen</summary>

The Status page shows 'online, paper near end'. The user queries again while a job is printing or the cable is out. The report disappears and the page says 'No status queried yet.' next to the banner with the failure.

</details>

**`gui-state-17`** Load, Import, Defaults, Reload and switching between 'Your own settings' and 'Default for every user' throw away unsaved edits without asking<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:3686](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3686)
<details><summary>What could happen</summary>

The user changes four queue settings under 'Your own settings', then decides they should apply to everybody and clicks 'Default for every user': all four changes vanish without a word. On the saved settings, 'Load' (next to 'Send now') or 'Import' drops all unsaved edits at once.

</details>

**`gui-state-18`** Export overwrites an existing file without asking, one click away from Import on the same path field<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:3266](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3266)
<details><summary>What could happen</summary>

The user types the path of a backup INI in order to import it and clicks 'Export', which comes first in the row. The backup is replaced by the current (possibly default) settings, with no question and no copy.

</details>

**`gui-state-19`** The export message does not say where the file went, and quoted paths from Explorer's 'Copy as path' are refused<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:3267](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3267)
<details><summary>What could happen</summary>

The user accepts the default name 'rongta-settings.ini' and sees 'Wrote rongta-settings.ini'. Depending on how the program was started the file is in the extraction folder, %ProgramFiles%\\\\Wrongta or, with 'Run as administrator', typically C:\\\\Windows\\\\System32. A path pasted or typed as \\"C:\\\\backup.ini\\" with quotes gives 'No such file or directory'. The image path fields behave the same.

</details>

**`gui-state-20`** When the queue list cannot be read, every printer is shown as having 'No Windows print queue'<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4515](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4515)
<details><summary>What could happen</summary>

The Print Spooler is stopped. After Refresh each printer in the list says 'No Windows print queue' and the port panel says '(no queue)', so the user reinstalls the driver and queues instead of starting the spooler.

</details>

**`gui-state-21`** The Settings page calls a disconnected printer's unsaved edits 'the default settings'<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2863](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2863)
<details><summary>What could happen</summary>

The selected printer with unsaved edits is switched off and Refresh is pressed. The page keeps showing the edited values but states 'No printer is selected: These are the default settings, not a printer's.' The user believes the edits are gone.

</details>

**`gui-state-23`** 'Send text' next to the raw data field sends the text of a different group<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4037](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4037)
<details><summary>What could happen</summary>

On Tools \> Raw data the user types 'Hello world' into the only field and presses 'Send text'. The printer receives 'Hello from wrongta-tool' from the 'Text and formatting' group, and since no line feed is sent it prints nothing until other data follows, where it then appears in front of the next receipt.

</details>

**`gui-state-24`** Refresh does not read the queue's settings again, so the Dashboard keeps showing old Windows queue settings<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2066](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2066)
<details><summary>What could happen</summary>

The user opens 'Windows printer properties' from the queue tab, changes Paper Cut there and returns. Dashboard \> 'Windows queue settings' still shows the old value; pressing Refresh does not change it. Only 'Reload' on the queue tab does. The settings page's 'Load' tooltip even promises 'Reload the saved settings and the Windows printer settings', but reload\_settings never touches the queue panel.

</details>

**`gui-state-25`** Save writes the whole in-memory profile over changes made meanwhile by the property page, wrongta-tool or a second window<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2285](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2285)
<details><summary>What could happen</summary>

Wrongta is open. An IP address is changed on the Rongta property page or with 'wrongta-tool settings set'. The user then changes an unrelated setting in the open window and presses Save: the IP address reverts to the old value with the message 'Settings saved'.

</details>

**`gui-state-26`** The Activity log has no times or printer names, keeps every entry for ever and lays all of them out each frame<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4435](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4435)
<details><summary>What could happen</summary>

Support asks when the printer failed: the log cannot tell. With two printers working, 'sent TX 1B 40 ...' lines cannot be matched to a printer. In a till program left open for weeks (or with the restart loop reported above) the list grows without limit and the page becomes slow.

</details>

**`gui-state-28`** If the window is minimised, a refused close gives no visible reason<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4467](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4467)
<details><summary>What could happen</summary>

An installation or logo upload runs, the window is minimised, and the user chooses 'Close window' from the taskbar. Nothing happens. When they restore the window more than 6 seconds later there is no explanation, so they end the task, which is exactly what the check is meant to prevent.

</details>

**`gui-state-29`** The Windows printers page does not say or check that installing and removing need administrator rights<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4266](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4266)
<details><summary>What could happen</summary>

A user starts the program normally and presses 'Install driver + create queues' or confirms 'Remove all Rongta queues'. The job runs and ends in access-denied errors in the output box. The page never mentioned that the program must be started as administrator.

</details>

**`gui-state-30`** A connected Rongta printer with a USB ID that is not enabled is reported as 'No USB printer found' without any hint<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2513](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2513)
<details><summary>What could happen</summary>

The owner of an RP80 (0DD4:0285) or any model other than the RP332 connects it and sees 'No USB printer found' and 'Connect a Rongta USB printer and press Refresh.' Nothing points to 'wrongta-tool usb-ids add', so the program appears broken.

</details>

**`gui-state-22`** Just showing the Paper tab changes a stored value and marks the profile as modified<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:3356](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3356)
<details><summary>What could happen</summary>

A profile holds a valid value that is not a multiple of the slider step, for example paper\_save=33 written by 'wrongta-tool settings set' or an earlier version. Opening Settings \> Paper rounds it to 35, shows 'modified', and from then on switching printers asks about unsaved changes the user never made. The control is even disabled (not supported on the RP332).

</details>

**`gui-state-27`** The armed confirmation of a configuration group survives leaving the page<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:2573](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2573)
<details><summary>What could happen</summary>

The user presses 'Apply Ethernet address', thinks better of it and goes to the Dashboard. An hour later somebody opens Settings \> Network and the group still shows 'Confirm': a single click rewrites the printer's network settings. The equivalent logo confirmation expires on navigation.

</details>

**`gui-state-31`** The 'Unsaved changes' dialog claims unsaved changes after the running queue save has already stored them<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:2610](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2610)
<details><summary>What could happen</summary>

The user presses 'Save for me' and clicks another printer while the save is running. The dialog asks about unsaved queue settings. When the save finishes, the dialog changes its text to 'The settings have unsaved changes ... discards the changes unless you save them first' with 'Save, then switch', although nothing is unsaved; that button then writes a profile file that nobody asked for.

</details>

**`gui-state-32`** A failed or partly failed save for every user keeps settings listed as unsaved although the queue already has them<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:3540](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3540)
<details><summary>What could happen</summary>

'Save for every user' changes the print ticket settings but the printer property step fails, so the tool exits with 1. The view is read back and shows the new values, yet 'modified' stays, switching printers warns about unsaved changes, and the next save asks for administrator rights again for settings that need no change.

</details>

**`gui-state-33`** Text that does not validate yet is dropped without a question when switching printers<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:2175](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2175)
<details><summary>What could happen</summary>

The user has typed most of a gateway address (still marked as an error) and clicks the other printer to look something up. The typed text is gone when they return, and no 'Unsaved changes' question appears.

</details>

**`gui-state-34`** The status page writes 'cover open: ok' and 'paper end: ok' when the cover is closed and paper is loaded<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:4726](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4726)
<details><summary>What could happen</summary>

A user reads 'cover open: ok' or 'paper end: ok' in the healthy state and cannot tell whether the cover is open. In the fault state the same words appear without ': ok', distinguished mainly by colour.

</details>

### Window: pictures, codes and logos

28 findings.

**`gui-images-0`** Print logo sends up to 576 KB in one write with a 3 s timeout, so long images (or any large image while the printer is out of paper) are cut off inside a GS v 0 block and the printer takes the next receipt as image data<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:1131](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L1131)
<details><summary>What could happen</summary>

Tools \> Logo, image 576 dots wide and 7000 to 8000 dots tall. The GUI accepts it (MAX\_LOGO\_ROWS = 8000). The printer cannot print 8000 rows within 3 s, so the write times out, CancelIoEx stops it, and the printer still expects the rest of the 2047-row band. The next Windows receipt is consumed as raster data. The same happens with a much shorter image (over about 900 rows if the receive buffer is 64 KB) when the cover is open or paper is out: Print logo does no readiness check. The GUI only says 'write failed: timed out writing to printer (after N of M bytes)' and does not say to power-cycle the printer.

</details>

**`gui-images-x0`** In the default window at a text size of 200 %, the Settings page's Save, Load, Defaults, Send now, Export and Import buttons lie below the window's edge with no way to scroll to them<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:3006](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3006)
<details><summary>What could happen</summary>

Windows Text size is 200 % (followed automatically at first start) or the user picks 200 % in the top bar, and the window has its default size of 1180x760. The page is then 590x380 points. On 9 of the 10 saved-settings tabs the button bar starts below the visible area, so settings cannot be saved, loaded or sent until the user enlarges the window. A 1366x728 window at 200 % has the same fault.

</details>

**`gui-images-3`** The 'Send text' button in the Raw data group sends the text of a different field, not what was typed next to the button<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:4037](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4037)
<details><summary>What could happen</summary>

The Raw data group has one input field with 'Send hex' and 'Send text' beside it. The user types text there and clicks 'Send text'. The printer receives 'Hello from wrongta-tool', the content of the 'Text and formatting' field further up. It is also sent without a line feed, so nothing prints; the text stays in the printer's line buffer and is added to the front of the next receipt. The toast still says 'Send text: done'.

</details>

**`gui-images-5`** Code128 data that starts with {C is sent as ASCII digits, so the printed barcode scans as a different number<br>
Medium. **Fixed**. [crates/rongta-escpos/src/commands.rs:119](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L119)
<details><summary>What could happen</summary>

Tools \> Barcode \> Code128, data '{C123456' for a compact numeric barcode. The GUI reports 'Print barcode: done'. The printer gets the bytes 31 32 33 34 35 36, which are code set C values 49 to 54, so the barcode scans as 495051525354 instead of 123456. The GUI has no way to enter the correct raw bytes. Letters after {C (values above 99) and a lone trailing '{' are also accepted. Data that starts literally with '{ABC}' is silently treated as code set A with the data 'BC}'.

</details>

**`gui-images-6`** At the program's own minimum window size, or at 150 % text size, the Print QR and Print barcode buttons are off the right edge with no way to scroll to them<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui.rs:3857](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3857)
<details><summary>What could happen</summary>

Window at its minimum size of 900x560: 'Print QR' is drawn at x 901 to 954 with the visible area ending at 900, and the underline slider is off-screen. Default window 1180x760 at a text size of 150 % (applied automatically from the Windows accessibility setting): 'Print barcode' is at 789 to 873 with the visible area ending at 787, and 'Print QR' is not drawn at all. The page scrolls only vertically, so QR printing cannot be used at that size.

</details>

**`gui-images-7`** Images with transparent white pixels lose thin dark lines when scaled down, because scaling happens before compositing onto white<br>
Medium. **Fixed**. [crates/rongta-gui/src/logo.rs:74](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/logo.rs#L74)
<details><summary>What could happen</summary>

A logo PNG with a transparent background whose hidden pixels are white (255,255,255,0), as many editors export it, wider than the paper. Black strokes that cover up to about 70 % of an output dot print as nothing, while the same logo on an opaque white background keeps them.

</details>

**`gui-images-8`** Images in light or mid-tone colours convert to an all-white raster and Print logo reports 'done' after printing blank paper<br>
Medium. **Fixed**. [crates/rongta-gui/src/logo.rs:97](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/logo.rs#L97)
<details><summary>What could happen</summary>

The user prints a white-on-transparent logo, a yellow logo or an orange brand logo (247,147,26). Every pixel has a luminance of 128 or more, so no dot is set. The printer feeds blank paper and the GUI shows 'Print logo: done'. Direct printing has no preview, so the user suspects the printer or the driver.

</details>

**`gui-images-9`** Fatal start errors are invisible when the GUI is started from Explorer: the wrong package (x86 on 64-bit Windows) or missing OpenGL 2.0 looks like nothing happened<br>
Medium. **Fixed**. [crates/rongta-gui/src/main.rs:29](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/main.rs#L29)
<details><summary>What could happen</summary>

A user on 64-bit Windows downloads the x86 package and double-clicks wrongta-gui.exe, or starts it in a VM or Remote Desktop session with only OpenGL 1.1. The process exits with status 1 and shows no window and no message. The same happens when a file is dropped on the exe ('unknown argument').

</details>

**`gui-images-1`** Closing the window while an image is printing is allowed and truncates the raster in the middle of a GS v 0 block<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4453](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4453)
<details><summary>What could happen</summary>

The user clicks Print logo, sees the paper start moving and closes the window. The process exits, Windows cancels the pending WriteFile, and the printer is left waiting for the remaining image bytes. The next receipt from the POS prints as garbage or is lost. The same applies to 'Apply Ethernet address' and the other multi-frame groups: apply\_group sleeps 100 ms between frames, so closing in between leaves half of the group applied.

</details>

**`gui-images-x1`** The INI file row on the Settings page does not wrap, so Import and Export are off the right edge at larger text sizes<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:2933](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L2933)
<details><summary>What could happen</summary>

Default window 1180x760 at 150 % text size: the Import button is not visible. At 175 %, or at the minimum window of 900x560 with 125 %, neither Export nor Import is visible, and the 'Export secrets' label is cut off. The row does not scroll sideways.

</details>

**`gui-images-2`** The Tools page ignores the selected paper width: it sends ESC &#64; and never GS W, so centred and right-aligned output is placed on an 80 mm line even with 58 mm paper<br>
Low. **Fixed**. [crates/rongta-gui/src/logo.rs:106](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/logo.rs#L106)
<details><summary>What could happen</summary>

Paper width is set to 58 mm (384 dots). Print logo scales the image to 384 dots, then sends ESC &#64; and ESC a 1. ESC &#64; resets the print area to the default 576 dots, so the 384-dot image starts at dot 96 and its right 96 dots (12 mm) fall beyond the 384-dot width of the paper. Text with 'Right' or 'Center' (text\_escpos) and the centred title of the test page have the same fault. Pressing 'Send now' first does not help, because every tool starts with ESC &#64;.

</details>

**`gui-images-4`** EXIF orientation is ignored, so phone photos print and are stored sideways or upside down<br>
Low. **Fixed**. [crates/rongta-gui/src/logo.rs:47](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/logo.rs#L47)
<details><summary>What could happen</summary>

The user adds a portrait photo or a photographed logo from a phone (JPEG with EXIF orientation 6, 3 or 8). Explorer and every viewer show it upright. Wrongta prints it rotated by 90 degrees and scales the wrong side to the paper width. For stored logos this can also cost one of the 10 recommended writes per day.

</details>

**`gui-images-10`** Saved logo copies disappear from the list when the printer's port name changes, for example when a second printer with the same serial number is connected<br>
Low. **Fixed**. [crates/rongta-gui/src/stored_logos.rs:173](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/stored_logos.rs#L173)
<details><summary>What could happen</summary>

One RP332 with a non-unique serial is connected and its uploaded logos are saved under SN-SAME. The user connects a second unit with the same serial. Both printers switch to ID-\<instance\> names. The Stored logos list of the first printer is now empty with no explanation, although the printer still holds the logos and the copies still exist on disk. The same happens when the 1284 ID query fails once and the identity falls back to the USB instance.

</details>

**`gui-images-11`** QR and barcode sizes are not checked, so data that cannot be printed is reported as done<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4113](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4113)
<details><summary>What could happen</summary>

QR code with 1300 bytes at level H, or 3000 characters of lower-case text at level L: both exceed what a version 40 symbol can hold in byte mode (1273 and 2953 bytes). A long URL with module size 16, or a Code128 of 40 characters at width 6, is several times wider than 576 dots. The GUI sends all of them and says 'done'; such printers generally print nothing or only feed paper. Module width 1 is offered although the usual ESC/POS range for GS w starts at 2.

</details>

**`gui-images-12`** Codabar without start and stop characters, and EAN/UPC codes with a wrong check digit, are accepted and reported as printed<br>
Low. **Fixed**. [crates/rongta-escpos/src/commands.rs:104](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-escpos/src/commands.rs#L104)
<details><summary>What could happen</summary>

The user switches the symbology to Codabar and keeps the default data '1234567890'. The required start and stop characters A to D are missing, so the result is not a valid Codabar symbol. For EAN13 the user types 5901234123450 (the correct last digit is 7) and gets a barcode that scanners reject. The GUI says 'done' for both.

</details>

**`gui-images-13`** Text tools send UTF-8 bytes, so any accented letter, euro sign or typographic quote prints as wrong characters without a warning<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4081](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4081)
<details><summary>What could happen</summary>

The user prints 'Café €5' with the Text tool or as the test page body. The printer interprets the multi-byte sequences as code page characters, or as Chinese double-byte characters when that mode is on, and prints garbage. The user concludes that the printer or driver is broken.

</details>

**`gui-images-14`** Paths pasted with Explorer's 'Copy as path' fail because the quotes are kept, and Add image then does not say which file or why<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:1453](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L1453)
<details><summary>What could happen</summary>

The GUI has no file dialog, so users paste a path. Windows 11's 'Copy as path' gives "C:\\Users\\me\\logo.png" with quotes. Add image answers only 'Choose a readable image file.' and Print logo says that it cannot read the file. A trailing space fails in the same way. With several dropped files the message does not name the bad one.

</details>

**`gui-images-15`** Add image hides the real reason for a rejected file and the supported formats are not stated anywhere<br>
Low. **Partly fixed**, see [above](#partly-fixed). [crates/rongta-gui/src/stored_logos.rs:91](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/stored_logos.rs#L91)
<details><summary>What could happen</summary>

The user drops a WebP, GIF, SVG or HEIC logo, or a photo above the 256 MiB decode limit. The message is 'Cannot open a.webp as an image. Choose a readable image file.' The file opens everywhere else, and the user is not told that only PNG, JPEG and BMP work or that the image is too large.

</details>

**`gui-images-16`** A failed local save after a successful upload cannot be repeated without uploading again, and Windows makes such failures likely while another program has a saved PNG open<br>
Low. **Partly fixed**, see [above](#partly-fixed). [crates/rongta-gui/src/stored_logos.rs:300](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/stored_logos.rs#L300)
<details><summary>What could happen</summary>

The upload succeeds. While the copies are saved, an antivirus scan, the search indexer or an Explorer preview has a file open in logos/\<printer\> or in the new staging folder. Renaming the folder fails with 'Access is denied'. The GUI shows the error, but the list is no longer marked as changed and there is no 'Save copies again'. After a restart the old list appears, labelled as saved after an earlier upload. The only remedy is another upload, which counts toward the 10 writes per day.

</details>

**`gui-images-17`** A 182-byte JPEG makes the decoder use about 800 MB, three times the documented 256 MiB limit, and a large file named .jpg is read into memory completely<br>
Low. **Fixed**. [crates/rongta-gui/src/logo.rs:31](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/logo.rs#L31)
<details><summary>What could happen</summary>

A crafted progressive JPEG with a 16384x16384 or 9400x9400 header and almost no data is dropped on the Stored logos tab or printed. Memory use peaks near 800 MB, and with 16 files per drop the work is repeated for each. For Print logo the printer stays busy meanwhile and the job cannot be cancelled. A multi-gigabyte file with a .jpg extension is loaded into memory before the format is checked.

</details>

**`gui-images-21`** Known 58 mm and 76 mm models still get 80 mm images by default<br>
Low. **Fixed**. [crates/rongta-gui/src/gui.rs:4057](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L4057)
<details><summary>What could happen</summary>

An administrator has allowed the USB ID of an RP58. With no saved profile, Print logo and Add image scale to 576 dots although the head has 384, so the right third of a full-width image is lost. The installer picks the 58 mm driver for the same printer from its model name. For the 180 dpi RP807, 80 mm means 512 dots in the driver but 576 in the GUI.

</details>

**`gui-images-18`** Print logo opens any path without checking that it is a regular file, so a pipe or device path blocks the printer in the GUI until restart<br>
Nit. **Fixed**. [crates/rongta-gui/src/logo.rs:36](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/logo.rs#L36)
<details><summary>What could happen</summary>

The path field names a named pipe or a device such as a serial port. Opening or reading it can block forever on the worker thread that holds the printer's job slot. Every button for that printer stays disabled until the program is restarted. Add image is not affected because it checks is\_file() first.

</details>

**`gui-images-19`** The 1F 77 block is bypassed in 'Send hex' by any leading byte, although the README says the command is never sent<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:665](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L665)
<details><summary>What could happen</summary>

The user pastes a captured command sequence such as '1B 40 1F 77 01' into Raw data. The GUI refuses '1F 77 01' but sends the longer form. The field's own default text begins with 1B 40, so this is the natural way to write it.

</details>

**`gui-images-20`** An empty hex field reports 'Send hex: done' although nothing was sent<br>
Nit. **Fixed**. [crates/rongta-app/src/lib.rs:757](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/lib.rs#L757)
<details><summary>What could happen</summary>

The user clears the Raw data field or enters only spaces and clicks 'Send hex'. The GUI takes the device lock, opens the printer, writes zero bytes and reports success, which looks like a printer that ignores commands.

</details>

**`gui-images-22`** After an upload the GUI says to print a stored logo, but the button is disabled by default and does not explain why<br>
Nit. **Fixed**. [crates/rongta-gui/src/gui.rs:3150](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/gui.rs#L3150)
<details><summary>What could happen</summary>

First use: the user uploads two logos. The message says 'print a stored logo to check it'. 'Print stored logo' is greyed out because Logo slot is 0 by default, and a disabled button shows no hover text. If the user picks slot 5 with only two logos stored, the printer feeds and cuts blank paper with 'done'.

</details>

**`gui-images-23`** Attaching to the parent console can undo a redirection when only one of stdout and stderr is redirected<br>
Nit, likely but not proven. **Fixed**. [crates/rongta-gui/src/console.rs:57](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/console.rs#L57)
<details><summary>What could happen</summary>

In cmd.exe: wrongta-gui --help \> help.txt. stdout is a file and stderr is the console handle or empty, so attach\_parent goes on to AttachConsole. If Windows replaces the standard handles, the text goes to the console and help.txt stays empty, because the code assumes the redirected handle is untouched and does not set it again.

</details>

**`gui-images-24`** A command-line argument that is not valid Unicode makes the program panic instead of reporting an unknown argument<br>
Nit. **Fixed**. [crates/rongta-gui/src/main.rs:35](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/main.rs#L35)
<details><summary>What could happen</summary>

A file whose name contains an unpaired surrogate (possible on NTFS) is dropped on wrongta-gui.exe, or a script passes such an argument. The program panics with exit status 101, the status that is documented for a rendering failure in --self-check.

</details>

**`gui-images-25`** rongta-gui depends on rongta-monreg but does not use it<br>
Nit. **Fixed**. [crates/rongta-gui/Cargo.toml:35](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/Cargo.toml#L35)
<details><summary>What could happen</summary>

Every build of the GUI prints an unused-dependency warning with the current cargo, which hides real warnings.

</details>

### Windows calls on x86 and ARM64

6 findings.

**`ffi-abi-x86-arm64-0`** wrongta-gui exits with no visible message when it refuses to run or cannot start its window, so the wrong zip or a missing OpenGL driver looks like a double-click that did nothing<br>
Medium. **Fixed**. [crates/rongta-gui/src/main.rs:29](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/main.rs#L29)
<details><summary>What could happen</summary>

(a) A user on 64-bit Windows downloads rongta-\<version\>-x86.zip and double-clicks wrongta-gui.exe. refuse\_wow64() returns an error, the text goes to eprintln!, and the process exits with status 1. No window, dialog or log appears. (b) On an ARM64 device without the OpenGL compatibility pack (README names this case), eframe::run\_native returns Err and the same path runs at line 74, again with nothing visible. These are the likely first-run failures for the two packages that have never been run.

</details>

**`ffi-abi-x86-arm64-1`** The hand-written Windows structs, vtables and slot numbers have no compile-time layout checks, although x86 and ARM64 have never been run<br>
Low. **Fixed**. [crates/rongta-ui/src/oemui.rs:118](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-ui/src/oemui.rs#L118)
<details><summary>What could happen</summary>

A maintainer adds, reorders or retypes a field in OemUiPsparam, PropsheetUiInfo, ShellExecuteInfo or Variant, or inserts a method in IPrintOemUiVtbl. An example is changing a pointer-sized field to u32, which keeps the x86 layout and breaks x64 and ARM64, or an explicit padding field that is right on 64-bit and wrong on x86. All host tests pass because this code is cfg(windows), and all three CI builds pass. The first symptom is a crash or stack corruption inside the process that shows printer properties, or a wrong WMI method being called. On x86 and ARM64 nobody would notice before a user does.

</details>

**`ffi-abi-x86-arm64-2`** CI does not check that wrongta\_ui.dll exports the undecorated names DllGetClassObject and DllCanUnloadNow, or that each binary has the machine type of its package<br>
Low. **Fixed**. [.github/workflows/build.yml:163](https://github.com/0x9-ca/wrongta/blob/faa7e66/.github/workflows/build.yml#L163)
<details><summary>What could happen</summary>

32-bit stdcall functions are normally decorated (\_DllGetClassObject&#64;12). If a toolchain change, a linker flag or an edit such as replacing \#\[no\_mangle\] with export\_name altered the exported names, or an export were lost, UniDrv's GetProcAddress("DllGetClassObject") would fail and the Rongta page would never appear. CI would still publish the x86 package. The same step would also accept a binary of the wrong architecture in a zip, which the user would first meet as an install error.

</details>

**`ffi-abi-x86-arm64-3`** The 256 MiB decoder limit for logo images does not bound JPEG memory: a 4 KB progressive JPEG takes 768 MiB with one 512 MiB block, and running out of memory aborts the GUI<br>
Low. **Fixed** (The memory for a JPEG file is now limited, up to about 700 MiB for the worst accepted file). [crates/rongta-gui/src/logo.rs:44](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-gui/src/logo.rs#L44)
<details><summary>What could happen</summary>

On the x86 build the process has 2 GB of address space, shared with the OpenGL driver and all DLLs. The user picks a very large progressive JPEG, or a damaged or crafted one that declares 16384 x 16384 grey, and prints it. The decoder asks for a contiguous 512 MiB block plus a 256 MiB output buffer. If the 512 MiB block is not available, Rust's allocation error handler aborts the process. catch\_unwind in the job runner cannot catch that, so the window disappears together with unsaved edits. A JPEG file is also read into memory completely before any limit applies, whatever its size.

</details>

**`ffi-abi-x86-arm64-4`** The busy check reads the queue and job lists with one size query and one read, so a job that arrives between the two calls makes the command fail with a spooler error<br>
Nit. **Fixed**. [crates/rongta-app/src/spooler.rs:286](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/spooler.rs#L286)
<details><summary>What could happen</summary>

On a busy till, a status request or settings write calls check\_idle, which calls EnumPrintersW and then EnumJobsW. A second document is queued, or a queue is added or renamed, between the size query and the read. The data no longer fits, the second call fails with ERROR\_INSUFFICIENT\_BUFFER (122), and the user gets "Cannot read the print jobs on USB001. The data area passed to a system call is too small" in place of the busy message or the result. Trying again works.

</details>

**`ffi-abi-x86-arm64-5`** Queue::devmode does not retry when the printer data grows between the two GetPrinter calls, and its error message leaves out the Windows error code<br>
Nit. **Fixed**. [crates/rongta-app/src/queue.rs:1107](https://github.com/0x9-ca/wrongta/blob/faa7e66/crates/rongta-app/src/queue.rs#L1107)
<details><summary>What could happen</summary>

The user opens the Windows queue settings tab while another program or administrator changes the same queue, for example a longer comment, location or devmode. The second GetPrinterW fails with ERROR\_INSUFFICIENT\_BUFFER and the tab shows "GetPrinter level 2 failed". If the call fails for another reason, such as access denied or the spooler stopping, the text is the same, so a support report cannot tell the cases apart.

</details>

## Rejected

The second look found no defect in these.

* **`driver-install-9`** Files staged in or restored to the spooler's driver folders keep the token's default owner, so the installer always refuses its own files where the default owner is the creating user<br>
  Windows has ignored the policy that this needs since Vista.
* **`usb-17`** --id instance: rejects the spelling Device Manager shows, because instance IDs are compared case-sensitively<br>
  Documented as intended, and the error message lists the right spelling.
* **`upgrade-lifecycle-3`** Relaxing the hash check alone would make add\_and\_check treat the new GPD as damage, delete the driver and restore the old file<br>
  The program cannot reach this state.
* **`upgrade-lifecycle-10`** No command removes the driver, program files or settings, although the code to delete a driver already exists<br>
  Documented as intended. The README says how to remove what stays.

## Second review

Other agents examined the finished branch (commit [`5ab2b51`](https://github.com/0x9-ca/wrongta/tree/5ab2b51)). They
reported 16 more findings, which are not in the numbers above. 15 are fixed and 1 was rejected.

**`data-0`** When a second printer with the same serial number is connected, the open window silently shows default settings in place of the saved ones and does not offer the saved ones<br>
Medium. **Fixed**. [crates/rongta-gui/src/gui/printers.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-gui/src/gui/printers.rs)
<details><summary>What could happen</summary>

The window is open on printer A, which has saved settings (58 mm paper, IP 192.168.7.50) and no unsaved edits. A second printer with the same serial number is plugged in and Refresh is pressed. A stays selected but is now named ID-... instead of SN-.... The Settings page now shows the built-in defaults (80 mm, 192.168.1.100). There is no message, no banner and no 'Use them' button. Only a line in the Activity log mentions it. Another Refresh does not bring the button back. If the user now presses Save, the defaults are stored under the new name, and after that the old profile is never offered again. Apply Ethernet address would send the default address. If the program is started fresh in the same situation, it does show 'Saved settings were found that can belong to this printer. / Use them'.

</details>

**`data-1`** `backup` and `settings` use default values without a word when the printer's saved settings are under its other name<br>
Medium. **Fixed**. [crates/rongta-tool/src/commands/settings.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-tool/src/commands/settings.rs)
<details><summary>What could happen</summary>

Printer A has a profile under SN-CLONE (58 mm, 192.168.7.50). A second printer with the same serial number is connected, so A is now ID-.... `wrongta-tool backup clone.txt --id instance:...` writes a backup with paper\_width=80 and network\_ip=192.168.1.100, says 'wrote clone.txt' and exits 0. The user believes that the setup is saved, but it holds only defaults. `settings send-group ethernet-address --confirm ethernet-address` sends the default address group, and `settings apply` sends 80 mm. `settings set density 9` creates a new ID-... file from the defaults, and after that the window no longer offers the old profile either. None of these commands mentions the existing file.

</details>

**`security-1`** The support report shows the full serial number of a printer that is switched off or unplugged, although it says serial numbers are shortened<br>
Medium. **Fixed**. [crates/rongta-app/src/report.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-app/src/report.rs)
<details><summary>What could happen</summary>

The installer names queues `Rongta <model> (<serial number or device token>)`. The user switches the printer off or unplugs it, which is a typical time to ask for support, and creates a report with `wrongta-tool support-report` or on the page "Support report". The section "Windows print queues" then shows the whole serial number in the queue name. The report's second line says "Serial numbers are shortened", and the GUI lists "Whole serial numbers" under what is left out. With the printer connected, the same name is shortened.

</details>

**`consist-0`** wrongta-gui --help sends the user to `wrongta-tool list` for the --port name, but `list` never prints it<br>
Low. **Fixed**. [crates/rongta-gui/src/options.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-gui/src/options.rs)
<details><summary>What could happen</summary>

A user with two printers wants a shortcut that opens the window for one of them. `wrongta-gui --help` says: "NAME is its port as "wrongta-tool list" shows it". They run `wrongta-tool list` and copy the only name shown for a printer without a USB port or queue, `serial:DEMO0001`. `wrongta-gui --port "serial:DEMO0001"` then starts with the error 'The program was started for the printer "serial:DEMO0001", but no connected printer has that name.' The port name that the option takes is printed by `wrongta-tool ports`, not by `list`.

</details>

**`consist-1`** With only an impact printer connected, the window says "The driver is installed ... no printer is connected", and both statements are false<br>
Low. **Fixed**. [crates/rongta-gui/src/gui/windows_page.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-gui/src/gui/windows_page.rs)
<details><summary>What could happen</summary>

An RP76 or RP76III is the only connected printer and is in the window's list. The user presses "Install driver + create queues" as administrator. The installer picks no driver variant and creates no queue for an impact printer, and it reports only a warning, so `report.ok()` is true and `report.queues` is empty. The success message then reads "The driver is installed. No queue was created, because no printer is connected." No driver was installed and a printer is connected. The text below it on the page says the opposite: "warning: no queue for the RP76III at ...: it is an impact printer ... Use Rongta's own driver for it". A user who trusts the message looks for a cable fault.

</details>

**`data-2`** Writing over an existing file drops its permissions, so a protected export with the Wi-Fi key becomes readable by others<br>
Low. **Fixed**. [crates/rongta-tool/src/files.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-tool/src/files.rs)
<details><summary>What could happen</summary>

The user keeps an export or backup in a file that only they may read (mode 600, or its own access list on Windows) and runs `settings export --file sec.ini --with-secrets` or `backup sec.txt --with-secrets` again. The file is replaced by a new one with the default permissions of the folder, and the plain-text Wi-Fi key is now readable by everybody who can read the folder. On Linux a file marked read-only is also replaced without an error.

</details>

**`data-3`** A logo upload never ends in the window when the printer gets another name while it runs<br>
Low. **Fixed**. [crates/rongta-gui/src/gui/logos.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-gui/src/gui/logos.rs)
<details><summary>What could happen</summary>

Upload logos to printer A is running. A second printer with the same serial number is connected and Refresh is pressed (the button stays enabled during an upload). A is renamed from SN-... to ID-.... The upload finishes successfully, but the logo section keeps saying 'Wrongta is waiting for the printer to finish storing the logos.' and 'These changes have not been uploaded yet.'. All its buttons stay disabled until the program is restarted, although no job is running. The saved copies are stored under the old name.

</details>

**`data-4`** `restore` does not say that the print queue was already changed when saving the profile then fails<br>
Low. **Fixed**. [crates/rongta-tool/src/commands/settings/setup.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-tool/src/commands/settings/setup.rs)
<details><summary>What could happen</summary>

On Windows, `wrongta-tool restore setup.txt --yes` with a backup that has queue settings. The queue is written successfully. Then the profile cannot be saved (disk full, file read-only or held by another program). The only result is 'error: cannot write ...ini: ...' with exit status 1. The user takes it that nothing was restored, but the print queue already has the settings of the backup.

</details>

**`data-5`** Installing with only an impact printer connected reports 'The driver is installed ... no printer is connected', and both parts are wrong<br>
Low. **Fixed**. [crates/rongta-gui/src/gui/windows_page.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-gui/src/gui/windows_page.rs)
<details><summary>What could happen</summary>

Only an RP76 (impact printer) is connected and the user presses 'Install driver + create queues'. The installer adds no driver and no queue for it. The window shows the green success message 'The driver is installed. No queue was created, because no printer is connected.' The real reason is only a warning line in the output below.

</details>

**`robust-0`** The text of a preview grows without limit: small print data takes gigabytes and aborts the program<br>
Low. **Fixed**. [crates/rongta-escpos/src/render.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-escpos/src/render.rs)
<details><summary>What could happen</summary>

Data: `1B 40`, `1D 4C FF FF` (left margin 65535 dots), then `1D 6B 00 00` (UPC-A barcode without digits) repeated. Every 4 input bytes add a line with 5,461 spaces in front of `[UPC-A: invalid data]`. Such labels take no rows of the picture, so `Options::max_rows` never stops the drawing. (1) `wrongta-tool render --text FILE` with a 2 MB file aborts under a 4 GB memory limit. (2) `wrongta-tool emulate --render` draws documents of up to 16 MiB from any peer. With --listen on an address other than 127.0.0.1, one 2 MB connection from another computer makes it build and print 2.7 GB of text, and 16 MB would need more than 20 GB. (3) Dropping such a file on the raw data page of the window does the same: a 400 KB file raised its memory to about 600 MiB.

</details>

**`robust-1`** With a network printer, the extra time for long data applies to every 4096-byte piece and to closing<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-app/src/lib.rs)
<details><summary>What could happen</summary>

`App::write` adds 1 s per 16 KiB because a USB write is one request. `NetConnection` uses that longer timeout for each piece of 4096 bytes and again as the limit for closing. A network printer that stops reading (paper out, cover open) in the middle of a long document is therefore noticed only after the whole extra time: 35 s more for a 576 KB picture, about 3 minutes for 3 MB, 17 minutes for 16 MB. A peer that takes all data but keeps sending holds the finished job for the same time.

</details>

**`security-0`** A left margin wider than the paper makes the preview write about 5,460 spaces per 4-byte command, so a small document aborts the program for lack of memory<br>
Low. **Fixed**. [crates/rongta-escpos/src/render.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-escpos/src/render.rs)
<details><summary>What could happen</summary>

Run `wrongta-tool emulate --render`. Any program that can connect (every computer on the network with `--listen 0.0.0.0`) sends `1D 4C FF FF` (left margin 65535), then `1D 6B 00 00` (empty UPC-A barcode) repeated. 1 MiB of this aborts the emulator under a 2 GB memory limit. The emulator accepts 16 MiB per connection, which by calculation needs about 22 GB of text. The same data in a file aborts `render --output x.png` and `render --text`. The GUI page for raw data accepts files up to 16 MiB and gives them to the same `render` function. There an allocation failure would end the whole window with its unsaved changes, because `catch_unwind` does not catch it (read in the code, not run). A repeated QR code that is too wide has the same effect.

</details>

**`winapi-0`** Writing a command's output to NUL (or another Windows device) fails, although replace() has a branch meant for it<br>
Low. **Fixed**. [crates/rongta-tool/src/files.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-tool/src/files.rs)
<details><summary>What could happen</summary>

On Windows: `wrongta-tool driver gpd --paper 80 --dpi 203 --file NUL`, or `--output NUL` on send, print or check. Version 0.4.0 wrote `driver gpd` and the settings export with std::fs::write, which works for NUL. Now files::replace() calls fs::metadata("NUL"), which returns an error on Windows. The match therefore takes the `_` branch for ordinary files, which creates `NUL.<pid>.tmp` and renames it over NUL. Before Windows 11, a name like `NUL.<pid>.tmp` is the NUL device itself, and a device cannot be synced or renamed like a file. Where it is an ordinary file name, a real file is created in the current folder and cannot be renamed onto a device. Either way the command ends with `cannot write NUL: ...` and an error exit code. In 0.4.0 it succeeded.

</details>

**`wine-0`** The new test a\_reader\_never\_sees\_a\_part\_of\_a\_save hangs for ever instead of failing when one save fails<br>
Low. **Fixed**. [crates/rongta-app/src/user_files.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-app/src/user_files.rs)
<details><summary>What could happen</summary>

The windows-test job runs `cargo test --workspace --locked` on windows-latest. If one of the 200 saves of the two writer threads is refused for longer than the retries of retry\_while\_held (about 0.3 s, for example because a virus scanner or indexer holds the file), the test does not fail. The test program never ends, libtest prints no panic text because the output of an unfinished test stays captured, and the job runs until its 45 minute limit. The sign job needs windows-test, so the release is blocked and the log does not say why. I have not seen a save fail on real Windows, only in Wine. The hang after such a failure follows from the code on every system.

</details>

**`wine-1`** stored\_logo\_timeout\_reports\_completed\_write needs two rounds within 10 ms of real time and fails on a busy machine<br>
Low. **Fixed**. [crates/rongta-app/src/lib.rs](https://github.com/0x9-ca/wrongta/blob/5ab2b51/crates/rongta-app/src/lib.rs)
<details><summary>What could happen</summary>

The test passes `Duration::from_millis(10)` as the whole wait and expects the text to end with `The print queue is busy.`. That text comes only from the second round of wait\_for\_logo\_status: the first round gives `timed out reading from printer`. If the test thread is paused for about 10 ms after the first round, which can happen while other tests of the same program run in parallel, the wait is over and the first text is left. The assertion fails, and with it a job that a release waits for (test or windows-test). The new windows-test job now also runs this test on Windows.

</details>

* **`security-2`** A `print --data` file of about 1 MB, within the 4 MiB limit, needs several gigabytes and aborts without a message<br>
  Rejected. Only a file built for this purpose has headings that long.
