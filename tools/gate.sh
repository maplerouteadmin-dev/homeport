#!/usr/bin/env bash
# The local test gate: one command, the full test set, the same way every
# time, one result file (gate-result.txt) with exact counts per crate and
# every test that didn't run, by name. Handovers and releases quote it.
#
#   tools/gate.sh            Windows: all tests except port-opening ones; Linux: all tests
#   tools/gate.sh --net      only the port-opening tests (from Windows: in WSL)
#   tools/gate.sh --all      Windows: both, in one result file (the release gate)
#   tools/gate.sh -p swrc-gui        one crate (marked PARTIAL)
#   tools/gate.sh --help     every option
#
# Waits (up to 15 min) for 8 GB of free memory before building; builds with
# -j 2 into target-gate/ (CARGO_TARGET_DIR to change). Exit 0 = PASS or
# PASS-WITH-GAPS, 1 = FAIL, 2 = INCOMPLETE. See docs/releasing.md.
set -u
cd "$(dirname "$0")/.."
PY=python3
command -v $PY >/dev/null 2>&1 && $PY -c "" 2>/dev/null || PY=python
exec $PY tools/gate/gate.py "$@"
