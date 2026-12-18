#!/bin/bash
# The nightly check: the core games and the next few others at fixed settings,
# then the same games at the player's own. Starts no game after $1 (HH:MM,
# 07:00 by default). Registers nothing: put it in a scheduler yourself.
cd "$(dirname "$0")" || exit 3
until=${1:-07:00}
PY=${PYTHON:-python}
work=$("$PY" -c 'import tomllib; print(tomllib.load(open("local.toml", "rb"))["work"])' | tr -d '\r') || exit 3
[ -n "$work" ] || exit 3
log="$work/nightly.log"
{
  echo "== $(date '+%Y-%m-%d %H:%M')"
  # Both runs take the same games: what rotate picks is read before it moves on.
  # (A nearly full drive ends the night at once, with exit code 4.)
  games=$("$PY" regress.py names core rotate | tr -d '\r')
  "$PY" regress.py run core rotate --until "$until"; a=$?
  if [ $a = 4 ]; then echo "== STOPPED: too little disk space"; exit 4; fi
  "$PY" regress.py run $games --settings player --until "$until"; b=$?
  echo "== done $(date '+%H:%M'): fixed settings $a, player's settings $b (0 pass, 1 fail, 2 look, 3 not run, 4 disk full)"
  if [ $b = 4 ]; then r=4; elif [ $a = 1 ] || [ $b = 1 ]; then r=1; elif [ $a = 2 ] || [ $b = 2 ]; then r=2
  elif [ $a = 3 ] || [ $b = 3 ]; then r=3; else r=$((a > b ? a : b)); fi
  exit $r
} 2>&1 | tee -a "$log"
exit "${PIPESTATUS[0]}"
