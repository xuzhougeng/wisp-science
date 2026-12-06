#!/bin/bash
# Prototype B (throwaway): one-shot macOS probes that need no sudo.
# Usage: scratch/proto-b/macos/probes.sh SCRATCH_DIR > scratch/proto-b/results/macos_probes.txt
# Needs: Xcode CLT (cc, codesign), a non-SIP Python at $PY.
set -u
S="$1"; mkdir -p "$S"; S=$(cd "$S" && pwd -P)
HERE=$(cd "$(dirname "$0")" && pwd)
PY=${PY:-/opt/homebrew/bin/python3.12}
to() { perl -e 'alarm shift; exec @ARGV' "$@"; }
count() { local n; n=$(grep -c "$1" "$2" 2>/dev/null); echo "${n:-0}"; }

echo "# macOS $(sw_vers -productVersion) $(uname -m); SIP: $(csrutil status | sed 's/.*: //')"
cc -dynamiclib -O2 -o "$S/openlog.dylib" "$HERE/openlog.c"
cc -O2 -o "$S/reader_plain" "$HERE/reader.c"
cp "$S/reader_plain" "$S/reader_hardened"; codesign -f -s - --options runtime "$S/reader_hardened" 2>/dev/null
cat > "$S/ent.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><dict><key>com.apple.security.cs.allow-dyld-environment-variables</key><true/></dict></plist>
EOF
cp "$S/reader_plain" "$S/reader_hardened_allow"; codesign -f -s - --options runtime --entitlements "$S/ent.plist" "$S/reader_hardened_allow" 2>/dev/null
sed 's#<true/></dict>#<true/><key>com.apple.security.cs.disable-library-validation</key><true/></dict>#' "$S/ent.plist" > "$S/ent2.plist"
cp "$S/reader_plain" "$S/reader_hardened_allow2"; codesign -f -s - --options runtime --entitlements "$S/ent2.plist" "$S/reader_hardened_allow2" 2>/dev/null
echo hi > "$S/g.txt"

echo; echo "## DYLD_INSERT_LIBRARIES interposer: is the read of g.txt logged?"
shim() { rm -f "$S/l.tsv"; OPENLOG_PATH="$S/l.tsv" DYLD_INSERT_LIBRARIES="$S/openlog.dylib" "$@" >/dev/null 2>&1; count g.txt "$S/l.tsv"; }
echo "homebrew python3.12 open():            $(shim "$PY" -c "open('$S/g.txt').read()")"
echo "Xcode python3 (Apple-signed, not SIP): $(shim /Applications/Xcode.app/Contents/Developer/usr/bin/python3 -c "open('$S/g.txt').read()")"
echo "/usr/bin/python3 (SIP shim):           $(shim /usr/bin/python3 -c "open('$S/g.txt').read()")"
echo "/bin/cat (SIP):                        $(shim /bin/cat "$S/g.txt")"
echo "sh -c -> python3.12 grandchild:        $(shim /bin/sh -c "$PY -c \"open('$S/g.txt').read()\"")"
echo "python3.12 -> execv python3.12:        $(shim "$PY" -c "import os,sys; os.execv(sys.executable,[sys.executable,'-c',\"open('$S/g.txt').read()\"])")"
echo "own C binary, unsigned-adhoc:          $(shim "$S/reader_plain" "$S/g.txt")"
echo "own C binary, hardened runtime:        $(shim "$S/reader_hardened" "$S/g.txt")"
echo "own C binary, hardened + allow-dyld:   $(shim "$S/reader_hardened_allow" "$S/g.txt")"
echo "  ... + disable-library-validation:    $(shim "$S/reader_hardened_allow2" "$S/g.txt")"
echo "DYLD var visible inside /bin/sh:       [$(DYLD_INSERT_LIBRARIES=x /bin/sh -c 'echo $DYLD_INSERT_LIBRARIES')]"

echo; echo "## Privileged tracers without sudo"
echo "fs_usage: $(to 4 fs_usage -w -f filesys 2>&1 | head -1)"
echo "dtrace:   $(to 4 dtrace -n 'syscall::open*:entry { trace(copyinstr(arg0)); }' -c /bin/echo 2>&1 | tail -1)"
echo "log stream (unified log, as this admin user): $(to 2 log stream --predicate 'sender == "Sandbox"' 2>&1 | head -1)"
echo "user in admin group: $(id -Gn | tr ' ' '\n' | grep -qx admin && echo yes || echo no)"

echo; echo "## atime on the APFS Data volume (mount flags: $(mount | grep ' on /System/Volumes/Data ' | sed 's/.*(//'))"
f="$S/at.txt"; echo x > "$f"; sleep 1.2
a1=$(stat -f %a "$f"); /bin/cat "$f" >/dev/null; a2=$(stat -f %a "$f")
sleep 1.2; /bin/cat "$f" >/dev/null; a3=$(stat -f %a "$f")
sleep 1.2; echo y >> "$f"; sleep 1.2; /bin/cat "$f" >/dev/null; a4=$(stat -f %a "$f")
echo "first read after write updates atime:     $([ "$a1" != "$a2" ] && echo yes || echo no)"
echo "second read (atime already > mtime):       $([ "$a2" != "$a3" ] && echo yes || echo no)"
echo "read after a new write updates atime again: $([ "$a3" != "$a4" ] && echo yes || echo no)"

echo; echo "## FSEvents (kFSEventStreamCreateFlagFileEvents): events for pure reads?"
cc -O2 -o "$S/fsevents_probe" "$HERE/fsevents_probe.c" -framework CoreServices 2>/dev/null
D="$S/fsev"; rm -rf "$D"; mkdir -p "$D"; echo a > "$D/read_me.txt"; echo b > "$D/write_me.txt"; sleep 1
"$S/fsevents_probe" "$D" 4 > "$S/fsev.txt" & sleep 1
/bin/cat "$D/read_me.txt" >/dev/null; "$PY" -c "open('$D/read_me.txt').read()"; sleep 1; echo c >> "$D/write_me.txt"; wait
echo "events mentioning read_me.txt:  $(count read_me.txt "$S/fsev.txt")"
echo "events mentioning write_me.txt: $(count write_me.txt "$S/fsev.txt")"

echo; echo "## sandbox-exec presence"
echo "$(man sandbox-exec 2>/dev/null | col -b | grep -m1 DEPRECATED | sed 's/^ *//')"
