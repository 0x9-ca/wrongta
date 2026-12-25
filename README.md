# Wrongta: a driver and tools for Rongta receipt printers

Wrongta prints on Rongta thermal receipt printers from Windows. It has three
parts:

* a Windows driver with one print queue for every printer, so any program can
  print receipts;
* `wrongta-gui`, a window to print, change settings and find faults;
* `wrongta-tool`, the same and more on the command line, for scripts and
  monitoring.

It is a clean-room reimplementation in Rust of Rongta's driver and of the
`PrinterTool` program. It is not published or supported by Rongta. The main
difference is that **several identical printers work on one PC at the same
time**. Rongta's programs always opened the first printer they found.

> **Tested successfully on real hardware.** Version 0.4.0 works on Windows 11
> 26H2 (x64) with two Rongta RP332 printers on USB: installation, printing
> through both queues, queue settings, status, paper running out, paper save,
> print width mode and stored logos ([results](#tested-successfully)).
>
> **Not tested on hardware yet.** Everything added after 0.4.0 has only passed
> automatic tests and trials with simulated printers. That is most of the
> window, most commands, printing over the network and the upgrade from 0.4.0.
> Other printers and the x86 and ARM64 packages have never been tried either.
> [Not tested yet](#not-tested-yet) has the list and
> [A hardware test session](#a-hardware-test-session) the steps to test it.

This file is the only documentation in the release zip. Links to `docs/` and
the pictures work only in the repository.

**Contents:** [Install](#install) |
[First print](#first-print) |
[Everyday tasks](#everyday-tasks) |
[Several printers](#several-printers) |
[Receipts from templates](#receipts-from-templates) |
[Monitoring and support](#monitoring-and-support) |
[Unattended installation and scripts](#unattended-installation-and-scripts) |
[Settings](#settings) |
[Troubleshooting](#troubleshooting) |
[Upgrade](#upgrade) |
[Uninstall](#uninstall) |
[Security](#security) |
[Limits](#limits) |
[Hardware test status](#hardware-test-status) |
[For developers](#for-developers)

## Install

### What you need

* Windows 10 version 1607 or later, and administrator rights.
* The zip for your Windows: `x64` for Intel and AMD, `arm64` for ARM, `x86` for
  32-bit Windows. The installer refuses the wrong one.
* The printer on USB, switched on. The RP332 is set up without a question.
  Other models of the driver's list have to be [allowed](#usb-ids) first.
* For the window: a graphics driver with OpenGL 2.0 or later. Some virtual
  machines, remote desktops and ARM PCs lack it. `wrongta-tool` works without.

The impact printers RP76, RP76II and RP76III get no driver and no queue. Use
Rongta's own driver for them.

### Unpack and install

The programs must lie in a folder that only administrators can change, because
the installer copies them from there with full rights. Open **Windows PowerShell
as administrator** in the folder with the download and run, with your version
and architecture:

```powershell
Get-FileHash .\rongta-v0.4.0-x64.zip          # must match SHA256SUMS.txt of the release
Unblock-File .\rongta-v0.4.0-x64.zip          # prevents "Windows protected your PC"
Expand-Archive .\rongta-v0.4.0-x64.zip "$env:ProgramFiles\Wrongta-setup"
cd "$env:ProgramFiles\Wrongta-setup\rongta-v0.4.0-x64"
.\wrongta-tool.exe install
```

`gh attestation verify <zip> -R OWNER/REPO` checks the origin of the zip when
the release has an attestation.

Or start `wrongta-gui.exe` from that folder with **Run as administrator**, open
**Windows printers > Driver and queues** and press **Install driver + create
queues**. Neither program asks for administrator rights by itself.

`install` does this:

1. It copies the programs to `%ProgramFiles%\Wrongta`.
2. It installs the driver for the connected printers, or all four drivers when
   none is connected. A driver that is already there is kept when it comes from
   this version or an unchanged one of 0.4.0 or later. A driver of version 0.3.0
   or earlier [stops the installation](#from-030-and-earlier).
3. It creates one queue for every printer on the USB port that Windows gave it,
   for example `Rongta 80Series2 (DEMO001)` on `USB001`. Existing queues are
   kept.

It is safe to run it again, for example with another printer connected. Only one
installation or removal can run at a time on a PC. In a terminal it asks before
three things, and the default answer is no:

| Question | When | Say yes if |
|---|---|---|
| Move a queue to another USB port? | A printer has no queue, and a queue prints to a port without a printer | The queue belongs to this printer. Say no if its own printer is only switched off: its waiting documents would come out here |
| Set `IgnoreHWSerNum`? | Several RP332 have the same serial number or none | They share one number. Windows then ties every printer of this model to its USB socket. The installation stops there: reconnect the printers and run it again |
| Print a receipt? | After such a serial number problem | You want to see which queue reaches which printer |

The programs are then in `%ProgramFiles%\Wrongta`. There is no Start menu entry,
and the folder is not in `PATH`. To type `wrongta-tool` as in this file, run this
in PowerShell first, or add it to your profile:

```powershell
Set-Alias wrongta-tool "$env:ProgramFiles\Wrongta\wrongta-tool.exe"
```

The unpacked folder is no longer needed. If the installer says that your own
account owns the folder, run `icacls "<folder>" /setowner *S-1-5-32-544 /T /C`
as administrator and try again.

### USB IDs

Only the ID that the RP332 reports, `0FE6:811E`, is used without asking. The
other IDs of the original driver include devices of other makers, so an
administrator has to allow each one:

```text
wrongta-tool usb-ids                   # the allowed IDs
wrongta-tool usb-ids add 0FE6:8800     # as administrator, then run install
wrongta-tool usb-ids remove 0FE6:8800
```

`list` names a connected printer whose ID is not allowed yet. A printer with an
unknown model name gets the driver for 80 mm and 203 dpi, with a warning.

## First print

1. Put in paper and close the cover.
2. Start `wrongta-gui`. The printer is in the list on the left, and the
   **Dashboard** shows its name, port and state.
3. Press **Test page**. A short receipt comes out and is cut.
4. Print something from another program, for example Notepad, to the new queue.

The same on the command line:

```text
wrongta-tool list                 # the connected printers and their queues
wrongta-tool status               # "online", or what is wrong
wrongta-tool test                 # a short receipt
```

If nothing comes out, press **Why is my printer not found?** or open **Status
and help > Printer does not print**, or run `wrongta-tool doctor`.

![The Dashboard: three demo printers in the list on the left, the data of the selected one, the buttons Test page, Initialize, Feed and cut, Query status and Self test, and the current settings](docs/images/dashboard.png)

## Everyday tasks

The window has six tabs. Some have several pages, chosen in the row below the
tabs.

| Tab | Pages |
|---|---|
| Dashboard | Printer data, quick buttons, current settings |
| Print | Text, Codes, Pictures, Receipts, Test pages, Paper and drawer, Raw data |
| Settings | Printer settings, Copy a setup |
| Status and help | Printer status, Printer does not print, Support report |
| Windows printers | Driver and queues, Waiting documents |
| Activity | What was sent and what went wrong. Can be copied and saved |

What you do always applies to the printer named at the top. Every page under
**Print** draws the paper before you print. Letters look different on real paper.
`wrongta-gui --demo` shows everything with made-up printers.

| Task | Window | Command |
|---|---|---|
| Is it ready, does it have paper? | Dashboard > Query status | `wrongta-tool status` |
| Print text | Print > Text | `wrongta-tool text "Table 4" "2 x Espresso" --size 2x2` |
| Print a text file | Paste it into Print > Text | `wrongta-tool text --file note.txt` |
| Barcode | Print > Codes > Barcode | `wrongta-tool barcode ean13 4006381333931` |
| QR code for a web page | Print > Codes > QR code | `wrongta-tool qr url https://example.com --below "Our menu"` |
| QR code for the guest Wi-Fi | Print > Codes > QR code | `wrongta-tool qr wifi "Cafe Guest" --password-stdin` |
| PDF417 code | Print > Codes > PDF417 | `wrongta-tool pdf417 "ABC 123"` |
| Print a picture | Print > Pictures, or drop the file on the window | `wrongta-tool image logo.png --width 50%` |
| Receipts, vouchers, tickets | Print > Receipts | `wrongta-tool print` ([templates](#receipts-from-templates)) |
| Test sheets | Print > Test pages | `wrongta-tool test --sheet ruler` |
| Feed paper, cut | Print > Paper and drawer | `wrongta-tool feed --mm 30`, `wrongta-tool cut --mode full` |
| Open the cash drawer, beep | Print > Paper and drawer | `wrongta-tool drawer`, `wrongta-tool beep --times 2` |
| Self test of the printer | Dashboard > Self test | none |
| Waiting documents | Windows printers > Waiting documents | `wrongta-tool jobs`, `wrongta-tool jobs cancel 12 "Front counter"` |

`wrongta-tool <command> --help` explains every option. These are shared by the
commands that print:

| Option | Meaning | Commands |
|---|---|---|
| `--preview FILE` | Draw the paper into a PNG file and send nothing | `text`, `barcode`, `qr`, `pdf417`, `image`, `print`, `test`, `name-slip` |
| `--dry-run` | List what would be sent and send nothing | all that send data |
| `--output FILE` | Write the bytes to a file and send nothing. `send --file` prints it later | all that send data, except `query` |
| `--paper 58\|76\|80` | Paper width in mm, 80 if not given. The saved settings are not used here | like `--preview` |
| `--align left\|center\|right` | Position | `text`, `barcode`, `qr`, `pdf417`, `image` |
| `--cut partial\|full\|none`, `--feed LINES` | What happens at the end | `text`, `barcode`, `qr`, `pdf417`, `image` |
| `--above TEXT`, `--below TEXT` | Text around the code or picture | `barcode`, `qr`, `image` |
| `--code-page`, `--replace-missing` | How to print characters outside ASCII | `text`, `print` |

* A code that is wider than the paper is an error that names the largest size,
  because the printer may print nothing. A missing check digit of an EAN or UPC
  number is added, and a wrong one is an error.
* Accents and the euro sign are printed with the printer's code pages. Characters
  that it has on no page, such as Chinese ones, are an error, or a `?` with
  `--replace-missing`. A picture can show them.
* Pictures can be PNG, JPEG or BMP. The printer has only black dots. Use
  `--dither floyd-steinberg` for photos.
* The Wi-Fi password is readable for everybody who sees the paper. On the command
  line, `--password-stdin` keeps it out of the history.

### Other ways to reach a printer

| Option | Prints |
|---|---|
| none | directly over USB, when no document waits in the printer's queue |
| `--queue NAME` | through a Windows queue, one document after the other. Nothing can be read from the printer this way |
| `--host ADDRESS[:PORT]` | to a network printer on port 9100. Not tested with an RP332. Documents of other PCs are not noticed |
| `--simulate STATE` | nowhere: a made-up printer that is `ok`, `near-end`, `paper-out`, `cover-open`, `offline`, `cutter-error`, `silent` or sends `garbage` |

The window prints only on USB printers. A command that cannot use an option
refuses it and does nothing.

`wrongta-tool emulate --render` is a network printer without paper: it shows
what any program sends to it, and `--save-dir FOLDER` keeps it. It accepts
connections from this PC only unless `--listen` says otherwise. `decode FILE`
lists the commands in printer data, and `render FILE --output receipt.png` draws
it. `send` prints raw data and `query --hex "1d 49 43"` asks the printer something.

### Stored logos

The printer can keep up to 64 logos, which print fast and work in templates
(`@logo 1`). Use **Settings > Printer settings > Logo / firmware** or

```text
wrongta-tool logos upload logo1.png logo2.png   # replaces all logos in the printer
wrongta-tool logos print 1
wrongta-tool logos show                         # the copies on this PC
wrongta-tool logos export C:\Logos              # saves them as PNG files
wrongta-tool logos clear
```

* An upload **replaces every logo in the printer**, also those of other programs,
  and nothing can read them back first. The order of the files is their number.
* Rongta recommends at most 10 uploads or clears a day.
* Keep the printer on until it is done. After an interruption switch it off and
  on, because it may still wait for the rest of the picture.
* A logo can be 576 dots wide and 2,304 dots high. All logos together can have
  65,536 bytes, because the size of the RP332's memory is not known.
* Uploads work only over USB, and not while Wrongta runs as administrator and
  your other programs do not.

## Several printers

With more than one printer, the window shows a list. A command that needs one
printer stops and lists them until you choose:

```text
> wrongta-tool list
Front counter                    USB001   serial DEMO001              0FE6:811E  --id "serial:DEMO001"
Kitchen                          USB002   serial DEMO002              0FE6:811E  --id "instance:5&1&0&2"  [serial shared with another printer]
(no Rongta queue)                USB003   serial DEMO002              0FE6:811E  --id "instance:5&1&0&3"  [serial shared with another printer]

> wrongta-tool test --id "serial:DEMO001"
```

* `--id` takes the value from `list`, with the quotes. Letter case matters.
  `--port` takes the port name from `ports`, such as `RongtaUSB PORT:SN-DEMO001`.
* **Which one is it?** Press **Print > Test pages > Which printer is this?** or
  run `wrongta-tool name-slip --id ...`. `wrongta-tool identify --all-queues`
  prints a receipt through every Windows queue that names the queue.
* You can rename the queues in Windows. Wrongta finds them by their USB port.
* `wrongta-gui --port "Kitchen"` starts with this printer selected, for example in a
  shortcut. It also takes `USB002` or the port name.
* Printers with the same serial number are told apart by their USB socket. Keep
  them in their sockets, or their names, settings and queues change places.
  `wrongta-tool serial-flag status` and `serial-flag remove` manage the Windows
  flag that `install` may have set.

To set up a second printer like the first, open **Settings > Copy a setup** and
press **Copy for another printer**, or use a file:

```text
wrongta-tool backup counter1.txt --id "serial:DEMO001"
wrongta-tool restore counter1.txt --id "serial:DEMO002"
```

The file has the saved settings and those of the Windows queue. It does not have
the paper size, sharing and permissions of the queue, stored logos, and what the
printer itself remembers. `restore` shows the changes and asks. It keeps the
network addresses of the second printer unless you add `--with-addresses`, which
is right when it replaces the first one. The Wi-Fi key is left out unless you
add `--with-secrets` to `backup`, but the Wi-Fi name, the addresses and the serial
number are in the file. The cash drawer and panel button settings need
`--all-users` and an administrator.

A printer can get another name when a second one with the same serial number is
connected, or when its serial number cannot be read. If its settings are then
only under the other name, `settings` and `restore` print a warning with the command
that takes them over, and `backup` stops, because the file would hold only default
values.

## Receipts from templates

A template is a text file. Values come from the command line, a JSON file or a
table (CSV, for example from Excel). `wrongta-tool examples C:\Receipts` writes
three templates with data, and the window has similar ones under **Print >
Receipts**.

```text
@center @bold @size 2x2 {shop.name}
@rule
@each items
@row {count} x {name} | {price}
@end
@rule
@bold @row Total | {total}
@center @qr {link}
@cut
```

```text
wrongta-tool print receipt.txt --data receipt.json --preview receipt.png
wrongta-tool print receipt.txt --data receipt.json
wrongta-tool print voucher.txt --data vouchers.csv --set "shop=Corner Bakery" --rows 1-2
wrongta-tool print queue-ticket.txt --set "shop=Corner Bakery" --set number=42
```

![The page Receipts: the text of a template on the left, fields for its values below, and the drawn receipt on the right](docs/images/receipts.png)

A line is text, or starts with one or more directives:

| Directive | Meaning |
|---|---|
| `@left`, `@center`, `@right` | Position |
| `@bold`, `@underline`, `@inverse`, `@size 2x3`, `@font b`, `@plain` | Style. In front of text for that line, alone on a line for all that follow. `@bold=off` ends it, `@plain` ends all |
| `@rule`, `@rule =` | A line across the paper |
| `@row Coffee \| 3.20` | Columns, the last one at the right. `@columns 20 6 *` sets the widths |
| `@barcode code128 {number}` | Barcode, with `height=`, `width=` and `text=` before the data |
| `@qr {link}`, `@pdf417 {data}` | Codes. `@qr size=6 ec=h {link}` |
| `@image logo.png`, `@logo 1` | A picture from the folder of the template, a stored logo |
| `@feed 2`, `@feed 10mm`, `@cut`, `@cut full` | Paper |
| `@drawer`, `@beep 2` | Cash drawer, buzzer |
| `@codepage windows-1252` | A certain code page instead of the automatic choice |
| `@each items` ... `@end`, `@if note` ... `@end` | Repeat for every entry, leave out when empty |
| `@# text` | A comment |

* `{name}` is a value, `{shop.name}` one inside an object. Write `@@`, `{{`, `}}`
  and, in a row, `||` for the characters themselves.
* The headings of a table are the names: `Valid until` is `{valid_until}`. `--set`
  goes before the file.
* A missing value is an error, so that no receipt goes out incomplete.
  `--allow-missing` prints nothing for it.
* A JSON object is one receipt. A JSON array and a table are one receipt for
  every entry, at most 500 in one run. All are checked before the first is printed.
* Several receipts and a template that opens the cash drawer need a yes, or
  `--yes` and `--allow-drawer` in scripts.

The window keeps templates as **designs** in the settings folder.

## Monitoring and support

| Question | Window | Command |
|---|---|---|
| What does the printer report? | Status and help > Printer status | `wrongta-tool status` |
| Why does it not print, and what can I do? | Status and help > Printer does not print | `wrongta-tool doctor` |
| Is everything fine? For a monitoring system | none | `wrongta-tool check` |
| A report for whoever helps me | Status and help > Support report | `wrongta-tool support-report --output report.txt` |

![The page Printer does not print: a document may be stuck, with what to do and a button to cancel it, and a warning that the paper roll is almost empty](docs/images/troubleshooter.png)

The support report leaves out Wi-Fi data, printed data and the names of documents
and users, and it shortens serial numbers. It goes nowhere by itself. Read it
before you share it, because queue names and addresses are in it.

`check` prints one line for Nagios, Icinga or Checkmk and ends with 0 (OK), 1
(warning), 2 (critical) or 3 (unknown, also for a wrong option):

```text
wrongta-tool check --id "serial:DEMO001"              # is it connected, does its queue move?
wrongta-tool check --id "serial:DEMO001" --query      # also ask for paper, cover and errors
wrongta-tool check --format prometheus --output C:\metrics\wrongta.prom --watch 60
```

* Name the printer with `--id`. Without it `check` looks only at printers that are
  connected, so it does not notice that one is missing.
* A document that is not printed after 120 seconds counts as stuck
  (`--stuck-after`). When paper runs out during a job, this is the only sign that
  Windows gave in our test.
* `--query` never asks while Windows prints, but a document can start at the same
  moment and mix with the question. Do not ask every few seconds.
* The names of the metrics begin with `wrongta_printer_` and `wrongta_queue_`.

## Unattended installation and scripts

```powershell
.\wrongta-tool.exe install --non-interactive --expect-printers 2
if ($LASTEXITCODE -ne 0) { throw "Wrongta was not set up completely" }
.\wrongta-tool.exe queue-settings --all-queues --all-users --set cut_mode=PartialAfterPage --set feed_mm=V11
```

* `--non-interactive` never asks and answers every question with no.
  `--expect-printers N` fails when fewer printers have a queue at the end. What
  could be installed stays.
* `install` ends with 0 when every connected, supported printer is set up, also
  when none is connected. It never asks for a restart.
* `queue-settings --all-users` is the default for everyone. `settings` changes only
  the account that runs it, so a deployment tool that runs as SYSTEM changes
  nothing for the users.
* The setup folder has to be [writable for administrators only](#unpack-and-install)
  here too.

| Exit status | Meaning |
|---|---|
| 0 | Success. For `status` all four answers came, even if they report a problem. `list` and `doctor` end with 0 whatever they find |
| 1 | Any other error |
| 2 | Wrong command line, or a confirmation is missing. Nothing was done |
| 3 | No such printer, or several and none chosen |
| 4 | The printer is busy, not ready or does not answer |
| 5 | Administrator rights are needed |

`check` has its own codes ([above](#monitoring-and-support)). `wrongta-gui` ends
with 1 for a wrong option or when its window cannot open.

| Option | Meaning |
|---|---|
| `--json` | One JSON document on stdout with `ok`, `notes`, `warnings`, `error` and the result. In an error, `kind` names the reason and `exit_status` the number above |
| `--quiet` | Only results, warnings and errors |
| `--timeout MS` | Longest wait for the printer, 3000 if not given. Over USB, large data gets more |
| `--yes` | Do what would be asked, for `print`, `send`, `query`, `identify`, `logos`, `restore` and `uninstall` |

Results go to stdout, messages to stderr. In a script:

* Prefer `--json` and its exit status. The text for people can change.
* Windows PowerShell 5.1 changes bytes with `>` and `|`. Let the program write
  the file (`--output`, `--file`). For letters outside ASCII run
  `[Console]::OutputEncoding = [Text.UTF8Encoding]::new()` first, in cmd
  `chcp 65001`, or name a queue by its port (`--usb-port USB001`).
* PowerShell 5.1 drops an empty argument `""`. Write `'""'`. Put `--` before text
  that starts with a hyphen.
* Commands that save settings wait up to 3 seconds for each other. When that is
  not enough, the command ends with an error and saves nothing.
* Tab completion: add `wrongta-tool completions powershell | Out-String |
  Invoke-Expression` to your PowerShell profile. bash, zsh, fish and elvish work
  too.

## Settings

Three places keep settings. Know which one you need:

| Place | What | Used by | Change it with |
|---|---|---|---|
| Windows queue | Cut, feed after print, buzzer, code page, font, Chinese mode, left margin, alignment, inverse, cash drawer, panel buttons | **Every program that prints in Windows** | Settings > Printer settings > Windows queue settings, `queue-settings`, or the printer's settings in Windows |
| Settings file on this PC, one per printer | Paper width, logo slot, and the values of the groups below | Wrongta only | Settings > Printer settings, `settings` |
| The printer | Configuration groups, stored logos | Everything it prints | The **Apply** buttons, `settings send-group`, `logos` |

### Windows queue settings

```text
wrongta-tool queues
wrongta-tool queue-settings "Front counter"                              # what can be set, and to what
wrongta-tool queue-settings "Front counter" --set cut_mode=NoCut --set feed_mm=V11
wrongta-tool queue-settings --all-queues --all-users --set cut_mode=AfterDocument   # for everyone, as administrator
```

The option names come from the driver: `V11` is 11 mm, `V0` is off. `cut_mode` can
be `PartialAfterPage`, `FullAfterPage`, `AfterDocument` (always a partial cut) or
`NoCut`. In the window, **Save for me** changes your own settings and **Save for
every user (administrator)** the default for everyone. The cash drawer and the
panel buttons always apply to everyone. `--export FILE` and `--import FILE` copy
the settings of a queue.

### Settings of the printer on this PC

```text
wrongta-tool settings list
wrongta-tool settings describe paper_width       # what it does, what it accepts, what sends it
wrongta-tool settings set paper_width 58
```

| Command | What it does |
|---|---|
| `list`, `get ID`, `describe [ID]` | Show the values, one value, or the help |
| `set ID VALUE ...` | Save one or more values. `--apply` also sends what can be sent |
| `apply` | Send the paper width until the next job. The window calls it **Send now (lasts until the next job)** |
| `send-group GROUP` | Write a group into the printer (see below) |
| `diff` | Differences from the defaults, a file (`--file`) or another printer (`--printer`) |
| `export --file`, `import --file`, `validate FILE` | Settings files. An import changes only the values in the file |
| `copy --to IDENTITY` | Copy to another printer's file |
| `save`, `load`, `reset` | Create the file, show it, go back to the defaults |

`settings --default` uses the default file, which serves printers without a file of
their own. The window saves only when you press **Save**, and then only what you
changed there. **Export** and `settings export` leave out the Wi-Fi key unless you
tick **Export secrets** or add `--with-secrets`.

### Configuration groups of the RP332

These values are stored in the printer. Rongta documents no commands for them.
Wrongta sends what Rongta's own PrinterTool sends. Every group has its own
**Apply** button in the window, shows the exact bytes and asks first. On the
command line:

```text
wrongta-tool settings set print_width_mode 80
wrongta-tool settings send-group print-width-mode
```

| Group | Values | Tested on the RP332 |
|---|---|---|
| `paper-save` | Shorten blank space at the top and bottom, line spacing, line feeds and barcodes | yes, 0.4.0 |
| `print-width-mode` | 80 or 58 mm | yes, 0.4.0 |
| `black-mark` | Length, width, print and cut position, on or off. Switch the printer off and on afterwards | no |
| `ethernet-address` | DHCP, or address, mask and gateway, and the duplex mode | no |
| `ethernet-mac-address` | MAC address | no |
| `sound-and-light-alarm` | Beep and light | no |

The printer cannot report these values. Print the self test and note the old ones
first. Nobody has checked yet whether a value survives switching the printer off.
The groups can only be sent over USB.

Some settings are only stored and never sent, because no command is known that
works on the RP332: density, speed, heat, page mode, TCP port and Wi-Fi. The
serial port values and auto reprint are stored only as well. `describe` says so for
each. The buzzer, cut and drawer of Windows documents are queue settings.

### Files

| Folder or file | Content |
|---|---|
| `%APPDATA%\Wrongta` | The settings folder, for each user (`~/.config/wrongta` on Linux) |
| `RongtaUSB_PORT_....ini`, `default.ini` | Settings of a printer, and of all printers without a file |
| `....ini.bak-1` to `.bak-5` | Older copies, made before a file is replaced that was damaged or changed by another program |
| `logos\`, `designs\`, `text-size.txt` | Copies of the uploaded logos, templates of the window, its text size |
| `.lock` | Empty. Programs that save settings wait for each other with it |
| Documents folder | `rongta-settings.ini` (Export), `wrongta-setup.txt`, `wrongta-report.txt` and `wrongta-activity.txt` from the window |

**The settings files and their copies hold the Wi-Fi key in plain text**, and the
folder moves with a roaming profile. A save writes a new file and then replaces the
old one, so a power cut leaves a whole file. A file that cannot be read is never
replaced.

While Wrongta runs as administrator and your other programs do not, it saves
settings with your normal rights, and only to a local disk. Start it normally when
your profile is on a server.

## Troubleshooting

Start with **Status and help > Printer does not print** or `wrongta-tool doctor`.
Both name the cause and the next step.

| What you see | What to do |
|---|---|
| The printer is not in the list | Check power and cable, and try another USB socket. In Device Manager it must be "USB Printing Support". `list` says when its [USB ID](#usb-ids) is not allowed |
| "USB001 is busy" or "A print job has stopped" | Wrongta sends nothing while a document waits, so that receipts do not mix. Check paper, cover and power. Let the document print, or remove it under **Windows printers > Waiting documents** |
| A document stays although it was printed | Remove it from the queue. Windows does this when "Keep printed documents" is on |
| Status does not answer | Switch the printer off and on. If printing works all the same, the printer may not know the question |
| Strange characters after an interrupted print or upload | Switch the printer off and on |
| Wrong accents | Print `wrongta-tool test --sheet codepages`, find the page that is right and use it with `--code-page` |
| Nothing or text comes out in place of a code | The printer does not know this kind of code, or it is too wide for the paper. Try a smaller size or another code |
| Paper is narrower than the print | Choose the paper size in the printing preferences of the queue, and `--paper` for commands |
| A setting has no effect on other programs | Change it in the [Windows queue](#windows-queue-settings), not in the settings file |
| Receipts come out of the wrong printer | `wrongta-tool identify --all-queues`, then rename the queues or [swap the sockets](#several-printers) |
| "Administrator rights are needed" | Start PowerShell or `wrongta-gui` with "Run as administrator" |
| "Another Wrongta installation or removal is running" | Wait for it. It can be in the session of another user |
| `install` stops and names a driver | See [From 0.3.0 and earlier](#from-030-and-earlier). `wrongta-tool driver list` compares the installed drivers |
| `install` complains about the folder | [Unpack it](#unpack-and-install) into a folder that only administrators can change |
| The window does not open | It needs OpenGL 2.0. Install the graphics driver, on ARM also the OpenCL and OpenGL Compatibility Pack from the Microsoft Store. `wrongta-tool` works without |
| "Windows protected your PC" | See [Code signing](#code-signing) |
| "cannot be read" when saving settings | Close the program that has the file open, or move the file away. It is never overwritten |

Ctrl+plus, Ctrl+minus and Ctrl+0 change the text size of the window.

## Upgrade

### From 0.4.0

Close `wrongta-gui`, unpack the new version and run `install` from it. The programs
are replaced. Drivers, queues and settings stay. The driver has not changed since
0.4.0. If a program was still running, its old file is kept as `*.old` until the
next restart. **This upgrade has not been tried on Windows yet.** Save your setup
first with `backup` of the new version, which needs no installation.

What scripts for 0.4.0 have to know:

| Command | Now |
|---|---|
| all | New [exit statuses](#unattended-installation-and-scripts) 3, 4 and 5 in place of 1. Options that a command cannot use are an error (2) and no longer ignored |
| `uninstall`, `identify` | Ask first. Without a terminal they need `--yes` |
| `settings export` | Leaves out the Wi-Fi key. Add `--with-secrets` |
| `settings import` | Changes only the values in the file. Run `settings reset` first to replace everything |
| `install` | Ends with 1 when a supported printer is connected and no queue was created |
| `send` | Checks the data. Commands that change the printer need a yes, or `--yes` |

### From 0.3.0 and earlier

The old driver does not fit the new one, so `install` stops and names it. Windows
removes a driver only when no queue uses it.

1. Note the names, sharing and settings of the queues. Connect the printers to
   their usual USB sockets.
2. Remove the queues and then the driver named in the message, in Print
   Management or with `printui /s /t2`.
3. Run `install` again.
4. Run `wrongta-tool monitor status`. If the old port monitor of Wrongta is still
   registered and no queue uses it, remove it with `wrongta-tool monitor uninstall`.
   A monitor of the same name can belong to Rongta's driver. Then use Rongta's
   uninstaller.

| Up to 0.3.0 | Now |
|---|---|
| `rongta-gui.exe`, `rongta-tool.exe` in `%ProgramFiles%\Rongta` | `wrongta-gui.exe`, `wrongta-tool.exe` in `%ProgramFiles%\Wrongta`. Close the old ones, change scripts and shortcuts, and delete the old folder |
| Settings in `%APPDATA%\Rongta` | Not read. Copy the `.ini` files to `%APPDATA%\Wrongta` and delete the old ones, which can hold the Wi-Fi key |
| `%ProgramData%\Rongta` (0.2.0) | Not used. Delete it |

Versions before 0.3.0 could store the Wi-Fi key in the registry where every user can
read it. `install` deletes it.

## Uninstall

As administrator:

```text
wrongta-tool uninstall             # lists all Rongta queues, asks, and removes them
wrongta-tool uninstall --monitor   # also removes the port monitor of version 0.3.0 and earlier
```

Or **Windows printers > Driver and queues > Remove all Rongta queues**. Waiting
documents are not cancelled: a queue that still has some is reported, and disappears
when they are gone. If a removal fails, the command tries the rest and ends with an
error.

This stays on the PC:

| What | Remove it with |
|---|---|
| The "Rongta Receipt" drivers | `printui /s /t2`, Print Management, or `Get-PrinterDriver \| Where-Object Name -like "Rongta Receipt*" \| Remove-PrinterDriver` |
| `%ProgramFiles%\Wrongta` with programs, `*.old` files and `driver-backup-*` folders | Delete the folder |
| `%APPDATA%\Wrongta` of every user, with settings and Wi-Fi keys | Delete the folder |
| Files you exported, backups and reports in the Documents folder | Delete them |
| Allowed USB IDs in `HKLM\SOFTWARE\wrongta` | `wrongta-tool usb-ids remove VID:PID` before you delete the programs |
| The `IgnoreHWSerNum` flag, if `install` set it. `uninstall` says so | `wrongta-tool serial-flag remove`, then reconnect the printers |
| `System32\rongta_mon.dll.*.old` of version 0.3.0 and earlier | Delete it after a restart |
| `%ProgramFiles%\Rongta`, `%APPDATA%\Rongta`, `%ProgramData%\Rongta` of version 0.3.0 and earlier | Delete the folders, unless Rongta's own programs use them |

## Security

* **Every user can print past the queue.** Windows lets any local user open a USB
  printer directly and read its status. Permissions, pauses and logs of the queue do
  not apply to that. Wrongta adds nothing that such a user could not do anyway.
* **Direct prints can mix with a Windows document** that starts at the same moment.
  Wrongta looks for waiting documents before it opens the printer and again just
  before it sends, and it locks the printer against its own other copies. Windows
  does not know this lock, and any local user can hold it.
* **A serial number proves nothing.** A USB device can claim to be another printer.
* **Network printing is not protected.** Whatever answers at the address gets the
  data, without encryption. `emulate --listen` with another address than `127.0.0.1`
  takes documents from the network, and shows and saves what is in them.
* **Dangerous commands** in raw data are found before sending. `1F 77`, which sets
  the Wi-Fi of other models, is always refused where the printer could take it for a
  command. Commands that change the printer's memory need a confirmation and work
  only over USB.
* **Secrets.** Settings files hold the Wi-Fi key in plain text. Exports, backups and
  reports leave it out unless you ask for it. Printed Wi-Fi codes contain the
  password.
* **The installer** trusts only files that nobody but SYSTEM, Administrators and
  TrustedInstaller can change, and copies exactly the bytes it checked. It cannot
  know whether you downloaded the right ones, so compare the checksum. The list of
  allowed USB IDs is used only while its registry key is protected in the same way.
* **DLLs.** Release builds load DLLs from `System32` only. No code of Wrongta runs in
  the Print Spooler. The Rongta page for Windows' printer properties
  (`wrongta_ui.dll`) is not registered by default.

The repository has the full [threat model](docs/design.md#threat-model).

### Code signing

Releases are not signed unless the publisher has set up a certificate. The driver
uses Microsoft's own signed files, so Windows accepts it. The programs can be
affected:

| Protection | Effect on unsigned programs |
|---|---|
| SmartScreen | "Windows protected your PC". `Unblock-File` on the verified zip before unpacking prevents it |
| UAC | "Unknown publisher". No further effect |
| App Control for Business, Smart App Control | Can block the programs. Allow them by file hash, for each version, or sign them yourself |
| Antivirus and attack surface reduction rules | Can block rarely seen programs |

Two more Windows features matter with or without a signature. **Windows protected
print mode** allows no driver like this one. **Shared queues**: an administrator has to
run `install` on each PC that uses the queue. [Signing
releases](docs/development.md#signing-releases) explains how to sign.

## Limits

* The window works with USB printers. `wrongta-tool` also prints over the network and
  through Windows queues, but it installs no queue for a network printer and does not
  search for one. COM and LPT ports, firmware updates and page mode are missing.
* While Windows prints, nobody can ask the printer, because the question would end up
  in the document. When the paper ran out in our test, Windows showed the document as
  printing for 150 seconds and reported no fault. All receipts came out complete after
  the paper was replaced.
* Every queue offers 58, 76 and 80 mm paper, also on a 58 mm printer. A page is at most
  about 3.3 m long. "Feed after print" also runs with "Do not cut" and between pages.
  At the end of a document only a partial cut is possible.
* A left margin in the queue settings cuts off the right side of the page by the same
  amount, unless you choose a narrower paper size.
* The paper width in the settings file is sent in dots for 203 dpi, also to printers
  with 180 dpi.
* The preview draws its own letters. It does not show the distance to the cutter or
  settings stored in the printer.
* Raw files can have 16 MiB, CSV files 4 MiB, and one run prints at most 500 receipts.
* The window has no file dialogs. Type or paste a path, or drop the file on the
  window.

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

**Nothing that was added after 0.4.0 has run on a printer or been used on a Windows
PC.** GitHub's build service runs the automatic tests on Windows Server 2025 and
starts the programs of all three packages (ARM64 on Windows 11). But it has no
printer, installs no driver and does not open the window of `wrongta-gui`. Try the new
parts in this order:

1. The upgrade of an installed 0.4.0, and `install` with its new checks and questions
2. The test sheets, and text with styles, sizes, accents and code pages
3. Feeding and cutting with the new commands and pages
4. Pictures, with every way to make dots
5. Receipts from templates
6. Barcodes, QR codes and PDF417. The two Rongta command sets that we checked do
   not list the command for QR codes and PDF417 (`GS ( k`)
7. The buzzer and the cash drawer, with the commands and with the settings of the
   queue: saving these was tested, but not whether the drawer opens, the buzzer
   sounds and the panel buttons are locked
8. Printing through a Windows queue (`--queue`), and the list of waiting documents
9. Backup, restore and copying a setup, with the settings of the queue
10. `check`, `doctor` and the support report with real faults
11. The window on Windows: text size, fonts, drag and drop, clipboard, screen readers,
    and its message when OpenGL is missing
12. The cutter count query and the uploads of logos with the new checks
13. Printing over the network with a printer that has Ethernet
14. `install --non-interactive` and `--expect-printers` in a deployment

Open since 0.4.0:

* The x86 and ARM64 packages, and driver variants other than 80 mm at 203 dpi
* Printers other than the RP332
* Moving a queue to another Windows USB port during installation, and how
  Windows assigns USB ports after printers are unplugged, swapped between
  sockets or restarted, including the effect of `IgnoreHWSerNum`
* The black mark, Ethernet address, Ethernet MAC address and alarm groups, and
  whether any configuration group survives switching the printer off
* `uninstall`, `identify` and `usb-ids`. No test of them is recorded.
* Interrupted logo uploads, logos larger than 200 x 128 dots and the capacity
  of the RP332's logo memory
* IEEE-1284 ID queries (`IOCTL_USBPRINT_GET_1284_ID` = `0x220034`), their
  response formats and the handling of the length prefix. Printing works
  without a valid answer, so the tests above do not show whether they succeed.
* Partial writes, cancelling a write that is blocked and unplugging a printer
  during a transfer
* The lock between several Wrongta programs, also across user sessions
* The optional Rongta property page, including "Open full tool", saving
  from an unelevated property sheet and whether Windows loads
  `wrongta_ui.dll` inside `spoolsv.exe`
* Replies to `DLE EOT` 2 through 4 with the cover open, and replies for other
  printer states such as an error
* Exact raster band spacing, the feed and cut order of jobs with several
  pages, and the 58 mm and 76 mm paper sizes of the generated GPD
* Whether `wrongta-gui` starts in VMs, Remote Desktop sessions and on ARM64
  devices

### A hardware test session

About 30 minutes and one and a half metres of 80 mm paper. Note for every step what
you saw, also when it was right. Do steps 1 to 5 in any case.

| # | Do this | It is right when |
|---|---|---|
| 1 | `wrongta-tool install` as administrator, then `wrongta-tool list` | Every printer has a line with a queue and a port such as `USB001`. After an upgrade the old queues are still there, with their settings |
| 2 | Print from Notepad to every queue | The text comes out of the right printer and is cut |
| 3 | `wrongta-tool test` | Short receipt with a cut |
| 4 | `wrongta-tool test --sheet ruler` | Both edge lines are complete. Measure the ruler with a real one |
| 5 | `wrongta-tool test --sheet head` | No gap at the same place in both patterns. A gap is a dirty or dead dot |
| 6 | `wrongta-tool test --sheet codepages` | The characters 80 to FF fit the name of each page. Take a sharp photo |
| 7 | `wrongta-tool test --sheet fonts` | Each line shows the font, size and style that it names |
| 8 | `wrongta-tool test --sheet codes` | A phone or scanner reads every code. Note which are missing |
| 9 | `wrongta-tool test --sheet density` | Neighbouring fields differ, and thin lines are complete |
| 10 | `wrongta-tool text "Crème brûlée 4,50 €" "Table 4" --bold --size 2x2` | Accents and the euro sign are right, letters twice as wide and high |
| 11 | `wrongta-tool pdf417 "ABC 123" --cut none`, then `wrongta-tool cut --feed 5` | A code comes out. If it is text or nothing, the printer does not know PDF417 |
| 12 | `wrongta-tool examples C:\Receipts`, `cd C:\Receipts`, then `wrongta-tool print receipt.txt --data receipt.json`, and once more with `--preview receipt.png` | Paper and picture have the same lines, columns and QR code |
| 13 | `wrongta-tool image photo.jpg --dither floyd-steinberg` | The photo has no stripes or shifted lines |
| 14 | `wrongta-tool beep --times 2`, `wrongta-tool drawer` | Two beeps. The drawer opens, if you have one |
| 15 | `wrongta-tool text "Through Windows" --queue "<queue>"` | The slip comes out. `wrongta-tool jobs` is empty afterwards |
| 16 | Open the cover: `wrongta-tool status`. Take out the paper: `wrongta-tool check --query`, `wrongta-tool doctor` | They name the open cover and the missing paper, and `check` ends with 2 (`$LASTEXITCODE`) |
| 17 | Start `wrongta-gui` and open every page. Print from **Text**, **Receipts** and **Test pages** | Nothing is cut off, and the preview fits the paper |

Then run `wrongta-tool support-report --output report.txt`, read it, and open an issue
in the GitHub repository this release came from, with

* the printer model, the Windows version and `wrongta-tool --version`;
* the number of every step that failed or that you left out, and the error message;
* photos of the sheets from steps 4 to 9, straight from above, and the report.

Printers other than the RP332 are welcome too.

## For developers

The repository has the source code and these documents:

* [docs/development.md](docs/development.md): building, testing, releasing, signing,
  layout of the repository
* [docs/design.md](docs/design.md): how it works and why, how several printers are
  told apart, threat model
* [docs/windows-integration.md](docs/windows-integration.md): what is installed
  where, ports, the property page, upgrade details
* [docs/reverse-engineering.md](docs/reverse-engineering.md): findings about the
  original programs
* [docs/audit-findings.md](docs/audit-findings.md): the findings of the audit of
  version 0.4.0, and which are still open
* [docs/ui-readability.md](docs/ui-readability.md): sizes, colours and text scaling of
  the window
