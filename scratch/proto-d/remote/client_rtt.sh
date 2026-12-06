#!/bin/sh
# Prototype D client-side RTT kit (NOT run yet). Usage: sh client_rtt.sh <ssh-alias>
# Measures fresh-connection cost vs reuse of one connection (OpenSSH ControlMaster
# in a private temp dir), i.e. the two costs the report models.
set -u
H=$1; C=$(mktemp -d); now() { perl -MTime::HiRes=time -e 'printf "%.4f\n", time'; }
for i in 1 2 3 4 5; do t0=$(now); ssh -o BatchMode=yes "$H" true; t1=$(now); echo "fresh $t0 $t1"; done
ssh -o BatchMode=yes -o ControlMaster=yes -o ControlPath="$C/m" -o ControlPersist=60 -fN "$H"
for i in $(seq 1 20); do t0=$(now); ssh -o ControlPath="$C/m" "$H" true; t1=$(now); echo "reuse $t0 $t1"; done
ssh -o ControlPath="$C/m" -O exit "$H" 2>/dev/null; rm -rf "$C"
