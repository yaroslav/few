#!/bin/sh
# Writes numbered lines of 60-120 printable ASCII characters to PATH until it
# is SIZE bytes (about: the last line may overshoot). SIZE takes a K, M or G
# suffix (powers of 1024): gen-big-file.sh 10G /tmp/big.txt
set -eu

if [ $# -ne 2 ]; then
    echo "usage: $0 SIZE PATH   (SIZE like 512K, 64M, 10G or plain bytes)" >&2
    exit 2
fi

case $1 in
*[Kk]) mult=1024 num=${1%?} ;;
*[Mm]) mult=1048576 num=${1%?} ;;
*[Gg]) mult=1073741824 num=${1%?} ;;
*) mult=1 num=$1 ;;
esac
case $num in
'' | *[!0-9]*)
    echo "$0: bad size: $1" >&2
    exit 2
    ;;
esac

# awk prints lines forever; head stops it at the byte count (and the SIGPIPE
# ends awk), so the file is exactly SIZE bytes and may end in a partial line.
# Each line is its number and a slice of a random pool, so awk stays fast.
awk 'BEGIN {
    srand(1)
    chars = "abcdefghijklmnopqrstuvwxyz ABCDEFGHIJKLMNOPQRSTUVWXYZ " \
        "0123456789 .,;:-_/"
    nchars = length(chars)
    pool = ""
    for (i = 0; i < 8192; i++) {
        pool = pool substr(chars, 1 + int(rand() * nchars), 1)
    }
    # 1000 random bodies and line lengths, reused in turn: only the number
    # differs
    for (k = 0; k < 1000; k++) {
        body[k] = substr(pool, 1 + int(rand() * 8000), 120)
        want[k] = 60 + int(rand() * 61)
    }
    for (n = 1; ; n++) {
        k = n % 1000
        prefix = n " "
        buf = buf prefix substr(body[k], 1, want[k] - length(prefix)) "\n"
        if (k == 0) {
            printf "%s", buf
            buf = ""
        }
    }
}' | head -c "$((num * mult))" >"$2"
