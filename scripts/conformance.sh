#!/usr/bin/env bash
# Runs the esctest suite against Bayan's reader and engine, with no window, and
# fails on a test that is not in tests/conformance/esctest-known.txt.
# Linux only; docs/CONFORMANCE.md says what it covers. Nothing of the suite is
# kept in this repository: it is fetched at a fixed commit and run.
#
#   scripts/conformance.sh           compare with the list
#   scripts/conformance.sh --write   write the list again
set -euo pipefail
cd "$(dirname "$0")/.."

suite_url=https://github.com/ThomasDickey/esctest2
suite_commit=82893b9fcf97cedc5c856d70dc2fbfde8a3bc6bb
known=tests/conformance/esctest-known.txt
work=${CARGO_TARGET_DIR:-target}/conformance
mkdir -p "$work"
work=$(cd "$work" && pwd)

if [ "$(git -C "$work/esctest2" rev-parse HEAD 2>/dev/null)" != "$suite_commit" ]; then
  rm -rf "$work/esctest2"
  git init -q "$work/esctest2"
  git -C "$work/esctest2" fetch -q --depth 1 "$suite_url" "$suite_commit"
  git -C "$work/esctest2" checkout -q FETCH_HEAD
fi

host=$(cargo test --locked --no-run --bin bayan --message-format=json |
  python3 -c '
import json, sys
found = [m["executable"] for m in map(json.loads, sys.stdin)
         if m.get("executable") and m["profile"]["test"]]
print(found[-1])')

# Three parts side by side: a test that gets no answer waits for its timeout.
part() {
  BAYAN_VT_HOST="cd '$work/esctest2/esctest' && python3 esctest.py \
    --expected-terminal xterm --xterm-checksum 334 --max-vt-level 4 \
    --timeout ${ESCTEST_TIMEOUT:-0.5} --no-print-logs \
    --include '$2' --logfile '$work/$1.log'" \
    timeout 600 "$host" --exact term::vt_host::host_a_program \
    --ignored --nocapture </dev/null >"$work/$1.out" 2>&1
}
rm -f "$work"/part*.log
part part1 'test_[A-CE-HJ-Z]' & a=$!
part part2 'test_DEC[SR]' & b=$!
part part3 'test_D(E[^C]|[^E]|EC[^SR])|test_I' & c=$!
wait $a; wait $b; wait $c

python3 - "$known" "$work" "${1:-}" <<'P'
import pathlib, re, sys
known_file, work, write = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), sys.argv[3]
passed, failed = set(), set()
for log in sorted(work.glob("part*.log")):
    name = None
    for line in log.read_text(encoding="latin-1").splitlines():
        if m := re.match(r"Run test: (\S+)", line):
            name = m[1]
        elif name and line.startswith("Passed."):
            passed.add(name)
        elif name and "FAILED:" in line:
            failed.add(name)
if len(passed) + len(failed) < 500:
    sys.exit(f"only {len(passed) + len(failed)} tests ran: see {work}")
print(f"esctest: {len(passed)} pass, {len(failed)} fail")
if write == "--write":
    known_file.parent.mkdir(parents=True, exist_ok=True)
    known_file.write_text("".join(f"{n}\n" for n in sorted(failed)))
    sys.exit()
known = set(known_file.read_text().split())
for name in sorted(known & passed):
    print(f"passes now, take it off {known_file}: {name}")
new = sorted(failed - known)
for name in new:
    print(f"FAILED, and not in {known_file}: {name}")
sys.exit(1 if new else 0)
P
