#!/bin/bash
# usage: .github/run-tests.sh [AT_ONCE]
#
# Runs all tests, up to AT_ONCE test programs at a time (4 if it is left out), and
# in each program one test after the other. Tests that use the real clipboard, focus
# or registry share one lane, so no two of them run together.
#
# Many tests wait for something, and a busy machine can make that too long. So a
# program that fails runs once more, alone, and counts as passed if that works. The
# line "failed only while others ran" names it.
set -u
shopt -s nullglob
cd "$(dirname "$0")/.." || exit
at_once=${1:-4}
logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT

cargo test --workspace --locked --no-fail-fast --no-run || { echo "error: the tests do not compile"; exit 101; }

# On macOS every call of cargo deletes this file and copies it once more, so a test that starts it
# beside another call can find nothing there. A hard link to its own file is left alone.
if [ "$(uname)" = Darwin ]; then
  program=target/debug/hoardling
  find target/debug/build/hoardling -type f -name hoardling \
    -exec cmp -s "$program" {} \; -exec ln -f {} "$program" \;
fi

run() {
  cargo test --workspace --locked --no-fail-fast "${@:2}" -- --test-threads=1 > "$logs/$1.log" 2>&1
  echo $? > "$logs/$1.code"
}
passed() { [ "$(cat "$logs/$1.code")" = 0 ]; }

desktop=(--lib --bins)
for file in crates/sys/tests/*.rs crates/app/tests/{delivery,private_mark,start,console,end,quit,release,real_window}.rs; do
  desktop+=(--test "$(basename "$file" .rs)")
done
run desktop "${desktop[@]}" &
run doc --doc &
# These need features that the program does not switch on everywhere.
{
  cargo test --locked -p hoardling-core --all-features --lib --test bitmap --test ditto -- --test-threads=1 \
    > "$logs/features.log" 2>&1
  echo $? > "$logs/features.code"
} &

# The slowest come first, so that none of them is left over at the end.
names=$({
  printf '%s\n' store editor_screen rescue settings_screen lock app frame unlock_screen worker
  for file in crates/{app,core,sync}/tests/*.rs; do basename "$file" .rs; done
} | awk '!seen[$0]++')
for name in $names; do
  [[ " ${desktop[*]} bitmap ditto " == *" $name "* ]] && continue
  while [ "$(jobs -rp | wc -l)" -ge "$at_once" ]; do sleep 1; done
  run "$name" --test "$name" &
done
wait

result=0
for log in "$logs"/*.log; do
  name=$(basename "$log" .log)
  if ! passed "$name" && [[ " desktop doc features " != *" $name "* ]]; then
    failed=$(grep -aoE '^test .* \.\.\. FAILED' "$log" | sed 's/ \.\.\. FAILED//' | tr '\n' ' ')
    run "$name" --test "$name"
    if passed "$name"; then echo "failed only while others ran: $name: $failed"; fi
  fi
  cat "$log"
  passed "$name" || result=101
done
exit $result
