#!/bin/sh
# Runs one fuzz target from its committed seeds: fuzz/run.sh <target> <seconds>.
# What it finds beyond them is kept in fuzz/corpus, which is not committed.
set -eu
target=$1
seconds=$2
cd "$(dirname "$0")/.."
mkdir -p "fuzz/corpus/$target"
dictionary=fuzz/dicts/$target.dict
set -- -max_total_time="$seconds"
if [ -f "$dictionary" ]; then
    set -- "$@" -dict="$PWD/$dictionary"
fi
# New inputs go to the first directory.
exec cargo fuzz run "$target" "fuzz/corpus/$target" "fuzz/seeds/$target" -- "$@"
