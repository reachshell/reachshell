#!/usr/bin/env bash
# Checks what an unpacked download holds: these files and no others, a README.txt that
# says what it has to, and checksums that hold. Usage:
#
#   packaging/check-archive.sh <directory> <commit> <target> <program or other file>...
#
# It says everything that is wrong, not only the first.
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
is="$(find . ! -type d | sed 's|^\./||' | sort)"
should="$(printf '%s\n' "${files[@]}" | sort)"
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
# Every licence file by its name.
for file in LICENSE*; do says+=("$file"); done
for file in "$@"; do
  if [[ $file = *reachshell-app* ]]; then says+=('setup text' reachshell-setup.txt); break; fi
done
for words in "${says[@]}"; do
  grep -qF -e "$words" README.txt || fail "README.txt does not say: $words"
done
if grep -nE '@[A-Z]+@' README.txt; then fail 'README.txt has a place that nobody filled in'; fi
if grep -nE 'rss?1\.[A-Za-z0-9_-]{8}' README.txt; then fail 'README.txt has a setup text or an invite'; fi
grep -qF 'SIL OPEN FONT LICENSE' LICENSES-OTHERS.txt \
  || [[ " $* " != *reachshell-app* ]] || fail 'the licence of the fonts is missing'

if [ -f SHA256SUMS ]; then
  sha256sum -c SHA256SUMS || fail 'SHA256SUMS does not hold'
  # `sha256sum -c` says nothing of a file that is not in the list.
  listed="$(sed -E 's/^[0-9a-f]{64} [ *]//; s|^\./||' SHA256SUMS | sort)"
  [ "$listed" = "$(grep -vx SHA256SUMS <<< "$is")" ] || fail 'SHA256SUMS does not list every file once'
fi
exit "$wrong"
