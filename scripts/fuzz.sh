#!/usr/bin/env bash
# HD-07: run one fuzz target. Usage: scripts/fuzz.sh <target> <seconds> [extra libFuzzer args]
#
# The limits every target runs under: inputs up to 2 MB (the board file-size limit), 1 s per input
# (a hang is a crash), 256 MB resident (an allocation bomb is a crash). The sanitizer is cargo-fuzz's
# default, AddressSanitizer, which also watches the heap of the C in tree-sitter and SQLite. New
# finds go to fuzz/work/<target>/ (ignored) so the committed seeds in fuzz/corpus/<target>/ stay
# small; the run reads both.
#
# The toolchain is the dated nightly in fuzz/NIGHTLY (cargo-fuzz needs -Z flags); CI reads the same
# file, so a local run and CI use one compiler. FUZZ_NIGHTLY overrides it.
set -euo pipefail
target=${1:?usage: scripts/fuzz.sh <target> <seconds> [libFuzzer args]}
secs=${2:?usage: scripts/fuzz.sh <target> <seconds> [libFuzzer args]}
shift 2
cd "$(dirname "$0")/.."
nightly=${FUZZ_NIGHTLY:-$(tr -d '[:space:]' < fuzz/NIGHTLY)}
work=${FUZZ_WORK:-fuzz/work}
mkdir -p "$work/$target"
# ASan's quarantine (freed memory held back to catch use-after-free) is 256 MB by default and counts
# toward libFuzzer's RSS limit, so any target that allocates and frees a lot trips -rss_limit_mb=256
# without leaking a byte. 2 MB still catches an immediate use-after-free and leaves the limit about the target.
# ASan also keeps the call stack of every allocation, each distinct one for the rest of the run. A
# recursive parser (toml_edit in config_edit) makes a new 30-frame stack for each new mix of nesting:
# 3 million TOML inputs left 700,000 stacks (180 MB) and the nightly at 256 MB. 12 frames left 33,000
# (9 MB), and a report still shows where in our code the memory was allocated and freed.
export ASAN_OPTIONS="${ASAN_OPTIONS:-quarantine_size_mb=2:malloc_context_size=12}"
# cargo-fuzz defaults to the triple it was built for; a prebuilt one (CI) is static musl, which ASan
# can't use. Build for the toolchain's own host instead.
host=$(rustc "+$nightly" -vV | sed -n 's/^host: //p')
exec cargo "+$nightly" fuzz run --target "$host" --fuzz-dir fuzz "$target" "$work/$target" "fuzz/corpus/$target" -- \
  -max_len=2097152 -timeout=1 -rss_limit_mb=256 -max_total_time="$secs" "$@"
