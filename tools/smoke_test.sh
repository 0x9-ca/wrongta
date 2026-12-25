#!/usr/bin/env bash
# Starts the programs of an unpacked release package on Windows (Git Bash).
#
# Usage: smoke_test.sh FOLDER VERSION native|wow64
#
# native: the package is for this Windows. Nothing here needs a printer,
#         changes the system or sends anything.
# wow64:  FOLDER is the x86 package on 64-bit Windows, where both programs must
#         refuse to run and name the right package.
#
# It runs in Bash because PowerShell does not wait for wrongta-gui.exe, a
# program without a console window.
set -euo pipefail

if (( $# != 3 )) || [[ -z "$2" || ( "$3" != native && "$3" != wow64 ) ]]; then
  echo "usage: smoke_test.sh FOLDER VERSION native|wow64" >&2
  exit 2
fi
cd -- "$1"
version=$2 mode=$3
tool=./wrongta-tool.exe gui=./wrongta-gui.exe
failed=0

# expect STATUS TEXT COMMAND...: the command must exit with STATUS and print
# TEXT somewhere.
expect() {
  local status=$1 text=$2 actual=0 output
  shift 2
  output=$("$@" 2>&1) || actual=$?
  if (( actual == status )) && [[ "$output" == *"$text"* ]]; then
    echo "ok: $* (exit status $actual)"
  else
    echo "::error::$*: exit status $actual, expected $status and \"$text\""
    printf '%s\n' "$output" | head -n 50
    failed=1
  fi
}

expect 0 "wrongta-gui.exe: OK" sha256sum -c SHA256SUMS.txt
if [[ "$mode" == wow64 ]]; then
  refusal="this is the 32-bit (x86) build, but Windows is 64-bit"
  expect 1 "$refusal" "$tool" --version
  expect 1 "$refusal" "$gui" --self-check --demo
  exit "$failed"
fi

expect 0 "wrongta-tool $version" "$tool" --version
expect 0 "Usage:" "$tool" --help
expect 2 "Usage:" "$tool" no-such-command
expect 0 "RP80" "$tool" driver models
for variant in 58:203 76:203 80:180 80:203; do
  paper=${variant%:*} dpi=${variant#*:}
  expect 0 "WRONGTA_${paper}_${dpi}.GPD" "$tool" driver gpd --paper "$paper" --dpi "$dpi"
done
expect 0 "wrongta-gui $version" "$gui" --version
expect 0 "--self-check" "$gui" --help
expect 1 "unknown argument: --no-such-option" "$gui" --no-such-option
# Draw every page without a window, with simulated printers and with what this
# Windows really has.
expect 0 "" "$gui" --self-check --demo
expect 0 "" "$gui" --self-check

# For information only: the answer depends on the print spooler of this PC.
status=0
"$tool" list || status=$?
echo "wrongta-tool list: exit status $status"
exit "$failed"
