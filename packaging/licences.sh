#!/usr/bin/env bash
# Prints the licence texts of what is built into programs of this workspace besides
# their own code, the fonts of the window among it: most of these licences ask to be
# handed on with the program. Usage, after a build:
#
#   packaging/licences.sh <target> <package>...
#
# All of it comes from the sources that cargo fetched for the build and held to the
# checksums of Cargo.lock. A package whose source is not there ends this with an error.
set -euo pipefail
export LC_ALL=C

target=$1
shift
programs=()
for program in "$@"; do programs+=(-p "$program"); done

home="${CARGO_HOME:-$HOME/.cargo}"
# Windows: `sha256sum` writes a path with backslashes in another form.
if command -v cygpath > /dev/null; then home="$(cygpath -u "$home")"; fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# One line for each package: name and version, licence, address. Ours are left out.
cargo tree --locked --target "$target" --edges normal --prefix none \
  --format '{p}|{l}|{r}' "${programs[@]}" > "$work/tree"
sed -E 's/ \(\*\)$//; s/^([^ ]+) v([^ |]+)[^|]*/\1-\2/' "$work/tree" \
  | grep -vE '^(reach-[a-z]+|reachshell)-[0-9]|^$' | sort -u > "$work/packages"

: > "$work/files"
while IFS='|' read -r package _; do
  found=("$home"/registry/src/*/"$package")
  [ -f "${found[0]}/Cargo.toml" ] || { echo "no source of $package" >&2; exit 1; }
  printf '%s\0' "${found[0]}" >> "$work/files"
done < "$work/packages"
# Licence files by their usual names, and the texts that lie beside the fonts.
xargs -0 -I '{}' find '{}' -type f '(' -iname 'licen[sc]e*' -o -iname 'copying*' \
  -o -iname 'copyright*' -o -iname 'notice*' -o -iname 'unlicense*' \
  -o -path '*/epaint_default_fonts-*/fonts/*.txt' ')' \
  '!' -name '*.rs' '!' -name '*.py' '!' -name '*.toml' '!' -name '*.html' -print0 \
  < "$work/files" | sort -z | xargs -0 sha256sum > "$work/sums"

awk -v sums="$work/sums" '
  BEGIN {
    # "<sum>  <path>", each text once, under all the files that have it.
    while ((getline entry < sums) > 0) {
      sum = substr(entry, 1, 64)
      path = substr(entry, 67)
      name = path
      sub(/.*\/registry\/src\/[^\/]*\//, "", name)
      package = name
      sub(/\/.*/, "", package)
      has[package] = 1
      if (!(sum in file)) { file[sum] = path; order[++texts] = sum }
      users[sum] = users[sum] name "\n"
    }
    print "What is built into the programs besides their own code, and its licences."
    print "Where several are offered with OR, none of the GPL family is chosen."
    print ""
    FS = "|"
  }
  {
    print $1
    print "  licence: " $2
    if ($3 != "") print "  source: " $3
    if (!($1 in has)) print "  Its package brings no licence text; the usual ones are below."
  }
  END {
    for (i = 1; i <= texts; i++) {
      print "\n================================================================"
      printf "%s", users[order[i]]
      print "----------------------------------------------------------------\n"
      while ((getline text < file[order[i]]) > 0) {
        sub(/\r$/, "", text)
        print text
      }
      close(file[order[i]])
    }
    if (NR == 0 || texts == 0) exit 1
  }
' "$work/packages"
