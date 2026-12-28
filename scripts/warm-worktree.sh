#!/bin/sh
# Run in a new git worktree: takes the models and the compiled dependencies from another checkout,
# by default the main one, so that the first build only compiles OpenLib itself.
# The copies are APFS clones: they take no space until they change. Usage: warm-worktree.sh [checkout]
set -eu

root=$(dirname "$0")/..
from=$(cd "${1:-$(git -C "$root" worktree list --porcelain | sed -n '1s/^worktree //p')}" && pwd -P)
cd "$root"
here=$(pwd -P)
if [ "$from" = "$here" ]; then
    printf '%s\n' 'Run this in another worktree than the one to copy from.' >&2
    exit 1
fi

models=assets/models/beat-this
# A copied link would lead back into the other checkout.
for path in "$from/$models" "$from/target" "$from/target/debug" "$from/target/debug/build" \
    "$from/target/debug/deps" "$from/target/debug/.fingerprint" target; do
    if [ -L "$path" ]; then
        printf 'Not copying: %s is a symbolic link.\n' "$path" >&2
        exit 1
    fi
done
stage= pending=
# A copy that was just interrupted can still write a last file, so this tries again.
clean() {
    for try in 1 2 3; do
        rm -rf ${stage:+"$stage"} ${pending:+"$pending"} 2>/dev/null && return
        sleep 1
    done
}
trap clean EXIT
trap 'exit 1' HUP INT TERM
# Unlike `mv`, this fails if the folder has been made meanwhile.
place() {
    perl -e 'rename($ARGV[0], $ARGV[1]) or die "Could not put $ARGV[1] in place: $!\n"' "$1" "$2"
}

if [ -d "$from/$models" ] && [ ! -e "$models" ]; then
    pending=$(mktemp -d "$models.XXXXXXXX")
    cp -cR "$from/$models/." "$pending"
    chmod 755 "$pending"
    place "$pending" "$models"
fi

if [ -e target/debug ]; then
    printf '%s\n' 'This worktree already has a build.'
    exit 0
fi
if [ ! -d "$from/target/debug/deps" ]; then
    printf 'There is no build in %s to start from.\n' "$from" >&2
    exit 1
fi

mkdir -p target
stage=$(mktemp -d target/.warm.XXXXXXXX)
# Under Cargo's own locks, so that nothing is copied while a build there is writing it.
set -- sh -ec 'for part in build deps .fingerprint; do cp -cRp "$0/$part" "$1/$part"; done' \
    "$from/target/debug" "$stage"
for lock in .cargo-artifact-lock .cargo-build-lock .cargo-lock; do
    if [ -e "$from/target/debug/$lock" ]; then
        set -- lockf -kn -t 900 "$from/target/debug/$lock" "$@"
    fi
done
"$@"
# What OpenLib itself compiled to belongs to the other checkout.
find "$stage/deps" "$stage/build" "$stage/.fingerprint" -mindepth 1 -maxdepth 1 \
    \( -name 'openlib*' -o -name 'libopenlib*' \) -exec rm -rf {} +
chmod 755 "$stage"
place "$stage" target/debug
printf 'Dependencies taken from %s\n' "$from"
