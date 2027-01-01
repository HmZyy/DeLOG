#!/usr/bin/env bash
set -euo pipefail

max="${1:?usage: check-glibc.sh <max-version> <binary>...}"
shift
[ "$#" -gt 0 ] || { echo "no binary given" >&2; exit 2; }

status=0
for binary in "$@"; do
    symbols="$(objdump -T "$binary")"
    needed="$(grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' <<<"$symbols" | sed 's/^GLIBC_//' | sort -Vu | tail -n 1)"
    newest="$(printf '%s\n%s\n' "$max" "$needed" | sort -V | tail -n 1)"
    if [ "$newest" = "$max" ]; then
        echo "$binary needs glibc $needed (limit $max)"
    else
        echo "$binary needs glibc $needed, newer than the limit $max:" >&2
        grep -F "GLIBC_$needed" <<<"$symbols" >&2
        status=1
    fi
done
exit "$status"
