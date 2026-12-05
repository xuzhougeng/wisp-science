# Invoked only by the native installer through macOS's authorization dialog.
# Arguments are data, quoted by AppleScript; never interpolate them into code.
set -eu
umask 077
[ "$#" -eq 10 ] || exit 64
current=$1
archive=$2
work=$3
lock=$4
archive_digest=$5
archive_size=$6
binary_digest=$7
team=$8
version=$9
old_version=${10}
identifier=science.wisp-science.gpui
bundle=wisp-science-gpui.app
parent=${current%/*}
staging_parent=/private/var/tmp
backup=$work/previous.app
created=0
locked=0
installed=0
retained=0

fail() { printf '%s\n' "$1" >&2; exit 1; }
exists() { [ -e "$1" ] || [ -L "$1" ]; }

# Never run a privileged pathname transaction through an untrusted ancestor.
# Ordinary per-user app folders use the unprivileged installer instead.
[ "$(/usr/bin/id -u)" = 0 ] || fail 'Administrator authorization is required.'
case "$current" in /*.app) ;; *) fail 'Invalid app location.' ;; esac
case "$current/" in */../*|*/./*|*//*) fail 'The app location must be canonical.' ;; esac
[ "${work%/*}" = "$staging_parent" ] && [ "${lock%/*}" = "$parent" ] || fail 'Invalid staging location.'
case "${work##*/}" in .wisp-gpui-update-*) ;; *) fail 'Invalid staging name.' ;; esac
case "${lock##*/}" in .wisp-gpui-update-lock-*) ;; *) fail 'Invalid update lock.' ;; esac
ancestor=$parent
while :; do
    [ -d "$ancestor" ] && [ ! -L "$ancestor" ] || fail 'The installation directory changed.'
    owner=$(/usr/bin/stat -f '%u' "$ancestor")
    group=$(/usr/bin/stat -f '%g' "$ancestor")
    mode=$(/usr/bin/stat -f '%Lp' "$ancestor")
    [ "$owner" = 0 ] || fail 'Move Wisp to Applications before authorizing an update.'
    [ "$((0$mode & 2))" -eq 0 ] || fail 'The installation directory is writable by other users.'
    if [ "$((0$mode & 16))" -ne 0 ]; then
        [ "$group" = 0 ] || [ "$group" = 80 ] || fail 'The installation directory has an untrusted writable group.'
    fi
    [ "$ancestor" != / ] || break
    ancestor=${ancestor%/*}
    [ -n "$ancestor" ] || ancestor=/
done

# A root-owned directory under a sticky system temp directory cannot be renamed
# or replaced by an unprivileged process, even an admin that can write /Applications.
ancestor=$staging_parent
while :; do
    [ -d "$ancestor" ] && [ ! -L "$ancestor" ] || fail 'The system staging directory changed.'
    [ "$(/usr/bin/stat -f '%u' "$ancestor")" = 0 ] || fail 'The system staging directory has an untrusted owner.'
    mode=$(/usr/bin/stat -f '%Lp' "$ancestor")
    if [ "$ancestor" = "$staging_parent" ]; then
        [ "$((0$mode & 512))" -ne 0 ] || fail 'The system staging directory must have its sticky bit set.'
    else
        [ "$((0$mode & 18))" -eq 0 ] || fail 'An ancestor of system staging is writable by other users.'
    fi
    [ "$ancestor" != / ] || break
    ancestor=${ancestor%/*}
    [ -n "$ancestor" ] || ancestor=/
done

# Perl is part of macOS (also used by shasum). POSIX rename never follows a
# destination symlink or nests inside an existing directory, unlike mv.
rename_app() {
    /usr/bin/perl -e 'rename($ARGV[0], $ARGV[1]) or die "Could not rename app: $!\n"' -- "$1" "$2"
}

cleanup() {
    status=$?
    trap - EXIT HUP INT TERM
    # Inspect the backup itself: a signal can arrive after rename succeeds but
    # before the next shell assignment. Such a backup must never be deleted.
    if [ "$created" = 1 ] && exists "$backup" && [ "$installed" = 0 ]; then
        if ! exists "$current" && rename_app "$backup" "$current"; then
            printf '%s\n' 'The previous app was restored.' >&2
        else
            retained=1
            printf 'Could not restore the previous app. It is kept at %s. Restore it with administrator authorization or reinstall the GPUI release.\n' "$backup" >&2
        fi
    fi
    if [ "$created" = 1 ] && [ "$retained" = 0 ]; then
        if ! /bin/rm -rf "$work"; then retained=1; fi
    fi
    if [ "$locked" = 1 ]; then /bin/rmdir "$lock" || true; fi
    if [ "$installed" = 1 ]; then
        if [ "$retained" = 1 ]; then
            printf WISP_GPUI_INSTALLED_BACKUP_RETAINED
        else
            printf WISP_GPUI_INSTALLED
        fi
        exit 0
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

/bin/mkdir -m 700 "$lock" || fail 'Another update may be running. If no updater is running, remove the stale update lock with administrator authorization.'
locked=1
/bin/mkdir -m 700 "$work"
created=1
[ "$(/usr/bin/stat -f '%d' "$work")" = "$(/usr/bin/stat -f '%d' "$parent")" ] || fail 'Move Wisp to Applications before authorizing an update across filesystems.'

hash() {
    digest=$(/usr/bin/shasum -a 256 < "$1")
    printf '%s' "${digest%% *}"
}
plist() { /usr/bin/plutil -extract "$2" raw -o - "$1/Contents/Info.plist"; }
verify_identity() {
    /usr/bin/codesign --verify --deep --strict --test-requirement "=identifier \"$identifier\" and anchor apple generic and certificate leaf[subject.OU] = \"$team\"" "$1" >&2
    [ "$(plist "$1" CFBundleIdentifier)" = "$identifier" ] || fail 'The bundle identifier does not match GPUI.'
    [ "$(plist "$1" CFBundleExecutable)" = wisp-gpui ] || fail 'The bundle executable does not match GPUI.'
}

# Copy first. Hashing or verifying a user-writable file as root and then using
# that same file later would leave an authorization-time replacement race.
/bin/cp "$archive" "$work/update.zip"
[ "$(/usr/bin/stat -f '%z' "$work/update.zip")" = "$archive_size" ] || fail 'The authorized copy has the wrong package size.'
[ "$(hash "$work/update.zip")" = "$archive_digest" ] || fail 'The authorized copy has the wrong package digest.'
/bin/mkdir "$work/expanded"
/usr/bin/ditto -x -k --rsrc --extattr "$work/update.zip" "$work/expanded" >&2
staged=$work/expanded/$bundle
verify_identity "$staged"
[ "$(plist "$staged" CFBundleVersion)" = "$version" ] || fail 'The update version changed.'
[ "$(plist "$staged" CFBundleShortVersionString)" = "$version" ] || fail 'The update version changed.'
# Rust checked this digest's Mach-O architecture directly in the signed ZIP.
[ "$(hash "$staged/Contents/MacOS/wisp-gpui")" = "$binary_digest" ] || fail 'The update executable changed.'
minimum=$(plist "$staged" LSMinimumSystemVersion)
os_version=$(/usr/bin/sw_vers -productVersion)
/usr/bin/awk -v minimum="$minimum" -v actual="$os_version" 'BEGIN {
    if (minimum !~ /^[0-9]+\.[0-9]+(\.[0-9]+)?$/ || actual !~ /^[0-9]+\.[0-9]+(\.[0-9]+)?$/) exit 1;
    split(minimum, needed, "."); split(actual, have, ".");
    for (i=1; i<=3; i++) { if (have[i]+0 > needed[i]+0) exit 0; if (have[i]+0 < needed[i]+0) exit 1; }
}' || fail 'The update requires a newer version of macOS.'

# The final bundle cannot remain writable by the archive's original build user.
/usr/sbin/chown -Rh root:wheel "$staged"
/bin/chmod -R u+rwX,go+rX,go-w "$staged"
verify_identity "$current"
[ "$(plist "$current" CFBundleVersion)" = "$old_version" ] || fail 'The installed app changed while authorization was open. Check again.'
rename_app "$current" "$backup"
if exists "$current"; then fail 'Another app appeared at the installation path.'; fi
rename_app "$staged" "$current"
installed=1
