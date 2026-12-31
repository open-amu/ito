#!/bin/sh
# Reopen one volume through a different loop device. The probe runs as
# the caller and keeps its original manifest outside the mounted volume.
set -eu

usage() {
    echo "Usage: $0 /path/to/remount_probe {core [xfs|ext4|btrfs]|native}" >&2
    exit 2
}

if [ "$#" -lt 2 ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    usage
fi
probe=$1
lane=$2
# Independent core runners each own one volume. The native build stays
# on one runner and must exercise the whole list.
case "$#:$lane:${3-}" in
    2:core:|2:native:) set -- xfs ext4 btrfs ;;
    3:core:xfs|3:core:ext4|3:core:btrfs) set -- "$3" ;;
    *) usage ;;
esac
owner=$(id -u)
group=$(id -g)
# The fixture needs a private test hook to drop a registered writer's lock.
proof=$(cargo test --locked --offline -p ito-sqlite --lib --no-run --message-format=json-render-diagnostics |
    python3 -I -c '
import json, sys
binary, = (item["executable"] for line in sys.stdin if (item := json.loads(line)).get("executable"))
print(binary)')
test -x "$proof"

admin() {
    if [ "$owner" -eq 0 ]; then
        "$@"
    else
        sudo -n -- "$@"
    fi
}

disconnect() {
    # A signal can arrive after mount succeeds but before the flag is set.
    if [ "$mounted" = yes ] || mountpoint -q -- "$volume"; then
        admin umount -- "$volume" || return 1
        mounted=no
    fi
    # A failed or interrupted detach is ambiguous. Preserve the image
    # for inspection and never send a second detach to a recycled slot.
    [ -z "$pending" ] || return 1
    if [ -n "$device" ]; then
        pending=$device
        device=
        admin losetup --detach "$pending" || return 1
        python3 -I tools/ci/loop_detach.py "$pending" "$image" || return 1
        pending=
    fi
}

cleanup() {
    status=$?
    trap - EXIT
    trap '' HUP INT TERM
    # Release the lazy mount even if a lock assertion failed.
    exec 5>&-
    if [ -n "$check_pid" ]; then
        exec 3>&- 4<&-
        wait "$check_pid" || :
    fi
    if ! disconnect; then
        echo "Unable to detach test devices, preserving $work" >&2
        exit 1
    fi
    # Never recurse into a mount, including after a failed probe.
    rm -f -- "$work"/*.img "$work"/*.manifest
    rm -f -- "$work/resume" "$work/ready" "$work/hidden" "$work/late-writes"
    rmdir -- "$volume" "$work"
    exit "$status"
}

start_proof() {
    profiles=$volume/profiles
    if [ "$fs" = btrfs ]; then
        profiles=$volume/source/profiles
    fi
    admin install -d -m 0700 -o "$owner" -g "$group" "$profiles"
    (
        unset ITO_REMOUNT_SNAPSHOT
        if [ "$fs" = btrfs ]; then
            export ITO_REMOUNT_SNAPSHOT=$volume/copy/profiles
        fi
        export ITO_REMOUNT_PROFILES="$profiles"
        exec timeout 120 "$proof" --exact --nocapture \
            process_lock::file::tests::reopen::remount::only_the_original_volume_can_recover_a_killed_owner_after_remount
    ) <"$work/resume" >"$work/ready" &
    check_pid=$!
    exec 3>"$work/resume" 4<"$work/ready"
    # An absent or renamed test cannot pass by running zero cases.
    timeout 75 grep -qx 'READY FOR REMOUNT' <&4
}

finish_proof() {
    # The hidden owner stays at its barrier while an observer in a fresh
    # PID namespace tries the now free lock. Drop privileges before the test.
    admin unshare --pid --fork --mount-proc setpriv --reuid="$owner" --regid="$group" \
        --clear-groups --no-new-privs env ITO_HIDDEN_OWNER="$profiles" \
        timeout 45 "$proof" --exact --nocapture \
        process_lock::file::tests::reopen::remount::a_live_owner_hidden_after_a_disk_change_cannot_pass_coverage \
        > "$work/hidden"
    grep -qx 'HIDDEN OWNER EXCLUDED' "$work/hidden"
    cat "$work/hidden"
    printf '\001' >&3
    exec 3>&-
    cat <&4
    exec 4<&-
    wait "$check_pid"
    check_pid=
}

mount_loop() {
    admin mount -t "$fs" -o nodev,nosuid,noexec "$device" "$volume"
    mounted=yes
    number=$(stat -c %d "$volume")
    # Btrfs reports a synthetic st_dev. Query the loop block device itself.
    block=$(stat -c '%Hr:%Lr' "$device")
    diskseq=$(cat "/sys/dev/block/$block/diskseq")
    case "$diskseq" in
        ''|0*|*[!0-9]*) echo "$fs invalid diskseq for $device" >&2; return 1 ;;
    esac
    printf '%s UUID=%s loop=%s st_dev=%s diskseq=%s\n' "$fs" "$uuid" "$device" "$number" "$diskseq"
}

attach() {
    # Do not claim the slot for cleanup until losetup succeeds. A competing
    # process may have taken it since --find, in which case the job fails.
    pending=$1
    admin losetup "$1" "$image" || return 1
    device=$1
    pending=
    mount_loop
}

require_conflict() {
    # The contender must open the name independently. Only flock's explicit
    # conflict status counts, never a missing file or another I/O error.
    result=0
    flock -x -n -E 42 6 5>&- 6<"$1" || result=$?
    if [ "$result" -ne 42 ]; then
        echo "$fs expected a lock conflict, got status $result" >&2
        return 1
    fi
}

check_lazy_unmount() {
    lock=$volume/lifetime.lock
    admin install -m 0600 -o "$owner" -g "$group" /dev/null "$lock"
    # The supervisor keeps this open file description after flock exits.
    exec 5<>"$lock"
    flock -x -n 5
    require_conflict "$lock"
    before_lazy=$diskseq
    mounted=no
    admin umount --lazy -- "$volume"
    if mountpoint -q -- "$volume"; then
        echo "$fs mount still visible after lazy unmount" >&2
        return 1
    fi
    mount_loop
    if [ "$diskseq" != "$before_lazy" ]; then
        echo "$fs diskseq changed across a lazy unmount" >&2
        return 1
    fi
    require_conflict "$lock"
    exec 5>&-
    flock -x -n 6 6<"$lock"
    echo "$fs lock survived lazy unmount and became available after close"
}

work=$(mktemp -d "${TMPDIR:-/tmp}/ito-remount.XXXXXXXX")
# sysfs reports the physical absolute name even for a relative TMPDIR.
work=$(CDPATH= cd -P -- "$work" && pwd -P)
volume=$work/volume
root=$volume/downloads
device=
pending=
mounted=no
check_pid=
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir "$volume"
mkfifo "$work/resume" "$work/ready"
if [ "$lane" = core ]; then
    cc -std=c11 -Wall -Wextra -Werror -O2 -pthread adapters/ito-volume-sys/tests/late-writes.c \
        -o "$work/late-writes"
fi
for fs in "$@"; do
    image=$work/$fs.img
    manifest=$work/$fs.manifest
    truncate -s 2G "$image"
    case "$fs" in
        xfs) mkfs.xfs -q "$image" ;;
        ext4) mkfs.ext4 -q -F "$image" ;;
        btrfs) mkfs.btrfs -q "$image" ;;
    esac
    uuid=$(blkid -p -s UUID -o value "$image")
    test -n "$uuid"
    attach "$(admin losetup --find)"
    first_device=$device
    check_lazy_unmount
    original_diskseq=$diskseq
    disconnect
    attach "$first_device"
    if [ "$diskseq" = "$original_diskseq" ]; then
        echo "$fs retained diskseq after reattaching $first_device" >&2
        exit 1
    fi
    first_diskseq=$diskseq
    if [ "$fs" = btrfs ]; then
        admin btrfs subvolume create "$volume/source"
        root=$volume/source/downloads
    fi
    first_number=$number
    admin install -d -m 0700 -o "$owner" -g "$group" "$root"
    "$probe" first "$root" "$manifest" "$uuid"
    start_proof
    # Find the next slot while the first is still taken. Lazy detach can
    # otherwise free the original slot just in time for --find to reuse it.
    second_device=$(admin losetup --find)
    if [ "$second_device" = "$first_device" ]; then
        echo "$fs found no independent loop device" >&2
        exit 1
    fi
    disconnect
    attach "$second_device"
    if [ "$diskseq" = "$first_diskseq" ] || [ "$diskseq" = "$original_diskseq" ]; then
        echo "$fs reused diskseq after switching loop devices" >&2
        exit 1
    fi
    # Btrfs assigns a synthetic st_dev per subvolume, independent of the loop.
    if [ "$fs" != btrfs ] && [ "$number" = "$first_number" ]; then
        echo "$fs retained st_dev $number across different loop devices" >&2
        exit 1
    fi
    "$probe" again "$root" "$manifest" "$uuid"
    if [ "$fs" = btrfs ]; then
        # Snapshot before any opener replaces the killed owner's record.
        admin btrfs subvolume snapshot "$volume/source" "$volume/copy"
    fi
    finish_proof
    # Use a private sibling, never the sealed tree that is compared below.
    # Run compiled tests here without writing executables to the noexec mount.
    scratch=$volume/contracts
    admin install -d -m 0700 -o "$owner" -g "$group" "$scratch"
    if [ "$lane" = core ]; then
        # The payload is on the selected filesystem, the executable is not.
        (cd "$scratch" && timeout 120 "$work/late-writes" 200 && timeout 15 "$work/late-writes" 1 control)
        python3 -I tools/ci/container_restart.py "$probe" --image ubuntu:26.04 --bind "$scratch"
        ITO_TEST_DISK_FILE="$volume/lifetime.lock" ITO_TEST_DISKSEQ="$diskseq" \
            TMPDIR="$scratch" cargo test --locked --workspace --lib --tests
        TMPDIR="$scratch" cargo test --locked --workspace --manifest-path tests/Cargo.toml --lib --tests
    else
        TMPDIR="$scratch" ./tools/check.sh native --mounted-data
    fi

    if [ "$fs" = btrfs ]; then
        # A snapshot copies tokens, object numbers and the filesystem UUID,
        # but it must never inherit the registered subvolume's authority.
        copy=$volume/copy/downloads
        test "$(stat -c %i "$root")" = "$(stat -c %i "$copy")"
        test "$(stat -c %i "$root/.ito-owner")" = "$(stat -c %i "$copy/.ito-owner")"
        "$probe" changed "$copy" "$manifest" "$uuid"
        root=$volume/downloads
    fi
    disconnect

    if [ "$fs" = ext4 ]; then
        # Change just the filesystem UUID while retaining the same directory,
        # seal, object numbers and tokens. The old seal must remain intact.
        tune2fs -U random "$image"
        changed=$(blkid -p -s UUID -o value "$image")
        test -n "$changed"
        test "$changed" != "$uuid"
        uuid=$changed
        attach "$(admin losetup --find)"
        "$probe" changed "$root" "$manifest" "$uuid"
        disconnect
    fi
done

# Unsupported volumes must be rejected before registration creates a seal.
admin mount -t tmpfs -o nodev,nosuid,noexec,size=1M tmpfs "$volume"
mounted=yes
admin install -d -m 0700 -o "$owner" -g "$group" "$root"
"$probe" unsupported "$root"
disconnect
