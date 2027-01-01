#!/usr/bin/env bash
# Checks what an unpacked download holds: these files and no others, a README.txt that
# says what it has to, and checksums that hold. Usage:
#
#   packaging/check-archive.sh <directory> <commit> <target> <program or other file>...
#
# It says everything that is wrong, not only the first; after a name with a setup text in it
# it says no more.
set -euo pipefail
export LC_ALL=C

directory=$1 commit=$2 target=$3
shift 3
cd "$directory"

wrong=0
fail() {
  echo "WRONG: $*"
  wrong=1
}

# In every download.
files=("$@" LICENSE LICENSE-UNICODE LICENSES-OTHERS.txt LICENSES-RUST.html README.txt SHA256SUMS)
# With the folders that the files are in, so that an empty one is noticed too.
should="$(
  for file in "${files[@]}"; do
    while [ "$file" != . ]; do
      echo "$file"
      file="$(dirname "$file")"
    done
  done | sort -u
)"
is="$(find . -mindepth 1 | sed 's|^\./||' | sort)"
# First of all, and the end if it is so: everything below may print a name, and the log
# of the run is public.
if grep -qE 'rss?1\.[A-Za-z0-9_-]{8}' <<< "$is"; then
  fail 'a name has a setup text or an invite in it'
  exit "$wrong"
fi
echo "$is"
# Nothing else: above all no reachshell-setup.txt, which can hold the access token of a
# relay and which the app would take its relay from.
[ "$is" = "$should" ] || fail "the files are not these:"$'\n'"$should"
for file in "${files[@]}"; do
  [ -f "$file" ] && [ ! -L "$file" ] && [ -s "$file" ] || fail "$file is missing, empty or no file"
done

says=(
  unsigned 'not signed' "Commit: $commit" "Target: $target"
  # What each system says, and what to do about it.
  'Windows protected your PC' 'Run anyway' 'could not' 'Open Anyway' com.apple.quarantine
  'Linux: nothing warns you'
  'not a release' 'no outside security review'
)
for file in "$@"; do
  if [[ $file = *reachshell-app* ]]; then
    says+=('setup text' reachshell-setup.txt 'Windows 10' 'macOS 11' 'glibc 2.35')
    # How to unpack it, what the person does next, and what the helper does.
    says+=('unpack the whole .zip' 'unpack the .tar.gz' 'Get help' 'Copy invite'
      'reachshell relay' 'reachshell connect -')
    break
  fi
done
for words in "${says[@]}"; do
  grep -qF -e "$words" README.txt || fail "README.txt does not say: $words"
done
# Every licence file by its whole name: LICENSE is also a part of the others.
for file in LICENSE*; do
  grep -qE "(^|[^A-Za-z0-9._-])${file//./\\.}([^A-Za-z0-9_-]|\$)" README.txt \
    || fail "README.txt does not name $file"
done
if grep -nE '@[A-Z_]+@' README.txt; then fail 'README.txt has a place that nobody filled in'; fi
# In no file, as in no name above. Only the programs, which know how such texts begin, and
# the icon are left out. The log gets the name of the file and not what is in it.
found="$(
  find . -type f ! -name reachshell ! -name reachshell-app ! -name '*.exe' ! -name '*.icns' \
    -exec grep -alE 'rss?1\.[A-Za-z0-9_-]{8}' {} ';' || true
)"
[ -z "$found" ] || fail "there is a setup text or an invite in: $found"
grep -qF 'SIL OPEN FONT LICENSE' LICENSES-OTHERS.txt \
  || [[ " $* " != *reachshell-app* ]] || fail 'the licence of the fonts is missing'

# Not where there is such a text: it may be in the list, whose names this prints.
if [ -f SHA256SUMS ] && [ -z "$found" ]; then
  sha256sum -c SHA256SUMS || fail 'SHA256SUMS does not hold'
  # `sha256sum -c` says nothing of a file that is not in the list.
  listed="$(sed -E 's/^[0-9a-f]{64} [ *]//; s|^\./||' SHA256SUMS | sort)"
  [ "$listed" = "$(printf '%s\n' "${files[@]}" | grep -vx SHA256SUMS | sort)" ] || fail 'SHA256SUMS does not list every file once'
fi
exit "$wrong"
