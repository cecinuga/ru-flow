#!/usr/bin/env bash
# Runs a ruflow binary on databases in a real NFS mount: this computer exports a folder to itself.
#
#   packaging/linux/try-nfs.sh path/to/ruflow
#
# Needs Linux with NFS in the kernel, sudo and apt-get. It installs nfs-kernel-server and sqlite3,
# and leaves them installed. Everything else is undone at the end.
set -euo pipefail

ruflow=$(realpath "${1:?usage: $0 path/to/ruflow}")
export RUST_LOG=warn

work=$(mktemp -d)
mkdir "$work/export" "$work/mount"
was_running=no
if systemctl is-active --quiet nfs-kernel-server 2>/dev/null; then was_running=yes; fi

cleanup() {
    if mountpoint -q "$work/mount"; then sudo umount "$work/mount" || sudo umount -l "$work/mount"; fi
    sudo exportfs -u "127.0.0.1:$work/export" 2>/dev/null || true
    if [ "$was_running" = no ]; then sudo systemctl stop nfs-kernel-server 2>/dev/null || true; fi
    # --one-file-system: never delete through a mount that is still there.
    rm -rf --one-file-system "$work"
}
trap cleanup EXIT

fail() {
    echo "FAILED: $*" >&2
    exit 1
}

# The journal mode in the file: "1 1" is rollback, "2 2" is WAL.
mode() {
    od -An -tu1 -j18 -N2 "$1" | xargs
}

# Runs ruflow on a database. Its output goes to $work/out, its log to $work/log.
# The time limit is long because a fresh NFS server may refuse locks for 90 seconds.
run() {
    local db=$1
    shift
    timeout 180 "$ruflow" "$@" --tracking-uri "sqlite:///$db" >"$work/out" 2>"$work/log" ||
        fail "ruflow $* on $db: $(cat "$work/log")"
}

check_warning() {
    cat "$work/log"
    grep -q 'network drive' "$work/log" || fail "no warning about the network drive"
    [ "$(grep -c WARN "$work/log")" = 1 ] || fail "expected exactly one warning"
    if grep -Eq 'may be on .*network drive' "$work/log"; then
        fail "ruflow isn't sure that NFS is a network drive"
    fi
}

check_rollback() {
    [ "$(mode "$1")" = "1 1" ] || fail "$1 isn't in rollback mode: $(mode "$1")"
    for suffix in -wal -shm; do
        [ ! -e "$1$suffix" ] || fail "$1$suffix is still there"
    done
}

sudo apt-get install -y -q nfs-kernel-server sqlite3 >/dev/null
sudo systemctl start nfs-kernel-server
# fsid: some file systems, such as tmpfs, can't be exported without it.
sudo exportfs -o rw,sync,no_subtree_check,no_root_squash,insecure,fsid=29 "127.0.0.1:$work/export"
sudo mount -t nfs "127.0.0.1:$work/export" "$work/mount"
echo "Mounted as: $(stat -f -c %T "$work/mount")"

echo "== A new database on NFS"
run "$work/mount/new.db" experiments create -n first
check_warning
run "$work/mount/new.db" experiments search
grep -q first "$work/out" || fail "the experiment is gone"
check_rollback "$work/mount/new.db"

echo "== A database in WAL mode, with data that is only in the -wal file"
run "$work/export/wal.db" experiments create -n second
if grep -q 'network drive' "$work/log"; then fail "a warning on the local disk"; fi
sqlite3 "$work/export/wal.db" >/dev/null <<'SQL'
.dbconfig no_ckpt_on_close on
PRAGMA journal_mode = WAL;
UPDATE experiments SET name = 'only-in-the-wal' WHERE experiment_id = 0;
SQL
[ "$(mode "$work/export/wal.db")" = "2 2" ] || fail "the test database isn't in WAL mode"
[ -s "$work/export/wal.db-wal" ] || fail "the test database has no -wal file"
run "$work/mount/wal.db" experiments search
check_warning
for name in second only-in-the-wal; do
    grep -q "$name" "$work/out" || fail "lost the experiment '$name'"
done
check_rollback "$work/mount/wal.db"

echo "OK"
