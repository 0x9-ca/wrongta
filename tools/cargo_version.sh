#!/usr/bin/env bash
# Prints the version of the workspace (workspace.package.version in the root
# Cargo.toml). CI compares it with the release tag and with the version that
# the finished programs report.
set -euo pipefail

manifest="$(dirname -- "${BASH_SOURCE[0]}")/../Cargo.toml"
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\([^"]*\)".*/\1/p' "$manifest")
if [[ -z "$version" ]]; then
  echo "no workspace.package.version in $manifest" >&2
  exit 1
fi
printf '%s\n' "$version"
