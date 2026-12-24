#!/usr/bin/env bash
#
# Print the licence texts of everything built into the Rust flasher.
#
# Usage:
#   scripts/rust_notices.sh TARGET > THIRD-PARTY-NOTICES.txt
set -euo pipefail
export LC_ALL=C

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT/rust"

echo "BananaLinux Flasher contains the following third-party software."
section() { printf '\n%s\n%s\n' "================================================================" "$1"; }

# For packages which declare this licence but do not contain its text.
mit() {
  cat <<EOF

Copyright (c) $1

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
EOF
}

section "Font: Hack (MIT and Bitstream Vera)"
cat "$ROOT/docs/fonts/LICENSE-Hack.txt"
for file in "$ROOT"/docs/fonts/OFL-*.txt; do
  section "Font: $(basename "$file" .txt | sed 's/^OFL-//') (OFL-1.1)"
  cat "$file"
done

packages="$(cargo metadata --locked --format-version 1 --filter-platform "$1" |
  jq -r '.packages[] | select(.source) |
    [.name + " v" + .version, .license, .repository // "",
     (.authors | if . == [] then ["the authors of the package"] else . end | join(", ")),
     .manifest_path] | join("|")' |
  tr -d '\r')"

cargo tree --locked -e normal --target "$1" --prefix none -f '{p}' | tr -d '\r' |
  sed -n 's/^\([^ ]* v[^ ]*\).*/\1/p' | sort -u | grep -v '^bananalinux-flasher ' |
  while read -r package; do
    IFS='|' read -r _ license url authors manifest < <(grep -F "$package|" <<< "$packages" | grep "^$package|")
    section "$package ($license)"
    echo "$url"
    dir="${manifest//\\//}"
    dir="${dir%/Cargo.toml}"
    files="$(find "$dir" -maxdepth 2 -type f \( -iname 'licen[cs]e*' -o -iname 'copying*' \
      -o -iname 'copyright*' -o -iname 'notice*' -o -iname 'unlicense*' \
      -o -path "$dir/fonts/*.txt" \) ! -name '*.rs' | sort)"
    if [ -n "$files" ]; then
      while read -r file; do printf '\n'; cat "$file"; done <<< "$files"
    elif [[ "$license" == *Apache-2.0* ]]; then
      echo "Used under the Apache License 2.0, printed with other packages in this file."
    elif [ "$license" = MIT ]; then
      mit "$authors"
    else
      echo "error: no licence text for $package ($license)" >&2
      exit 1
    fi
  done
