#!/bin/sh

export PATH=/usr/bin:/bin:/usr/sbin:/sbin
umask 027

label=com.zapret2gui.helper
launchd_job="system/$label"
daemon_plist="/Library/LaunchDaemons/$label.plist"
helper_dir=/Library/PrivilegedHelperTools/com.zapret2gui
helper="$helper_dir/zapret2-svc"
log_dir=/Library/Logs/zapret2
runtime_dir=/private/var/run/zapret2gui

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

require_system_target() {
    [ "$(/usr/bin/id -u)" -eq 0 ] && [ "$1" = / ] ||
        fail 'The zapret2 helper requires administrator authorization on the startup volume.'
}

check_root_path() {
    [ ! -L "$1" ] || fail "Unexpected symlink at $1"
    if [ -e "$1" ]; then
        owner_and_mode=$(/usr/bin/stat -f '%u %OLp' "$1")
        owner=${owner_and_mode% *}
        mode=${owner_and_mode#* }
        [ "$owner" -eq 0 ] && [ "$((0$mode & 022))" -eq 0 ] ||
            fail "Unexpected ownership or mode at $1"
    fi
}

check_install_paths() {
    for path in /Library/PrivilegedHelperTools "$helper_dir" "$helper" "$helper_dir/tpws" \
        "$daemon_plist" "$log_dir" "$log_dir/helper.log" "$runtime_dir"; do
        check_root_path "$path"
    done
}

stop_helper() {
    was_loaded=false
    if /bin/launchctl print "$launchd_job" >/dev/null 2>&1; then
        /bin/launchctl bootout "$launchd_job"
        was_loaded=true
    fi
    if [ -x "$helper" ] && ! "$helper" --cleanup; then
        # Keep the installed version available for recovery if its PF teardown fails.
        if [ "$was_loaded" = true ]; then
            /bin/launchctl bootstrap system "$daemon_plist" || :
        fi
        fail 'The existing helper could not finish cleaning up its PF state.'
    fi
}
