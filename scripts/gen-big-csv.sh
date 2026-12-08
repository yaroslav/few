#!/bin/sh
# Writes a CSV file of about SIZE bytes to PATH: a header, then records of 8
# columns (id, date, city, product, quantity, price, ratio, note). About 1
# record in 50 has a quoted note holding a comma, and 1 in 500 a quoted note
# holding a line break. The file ends on a whole record, so it may run past
# SIZE by part of one. SIZE takes a K, M or G suffix (powers of 1024):
# gen-big-csv.sh 1G /tmp/big.csv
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

# 1000 record bodies are made once and reused in turn, so awk stays fast:
# only the id differs. Bodies 0, 50, 100, ... have a comma in a quoted note,
# and 0 and 500 a line break there too. Every byte is ASCII, so awk's length()
# counts bytes; records go out a thousand at a time.
awk -v target="$((num * mult))" 'BEGIN {
    srand(1)
    ncity = split("Lisbon Porto Tallinn Riga Vilnius Ljubljana Valletta " \
        "Reykjavik Bergen Turku Gdansk Brno Graz Ghent Utrecht Aarhus",
        city, " ")
    nproduct = split("lamp kettle notebook stool shelf mug blanket teapot " \
        "ladder basket candle clock mirror rug vase", product, " ")
    nnote = split("in stock|back order|discontinued|on display|seasonal|" \
        "clearance|new|returned", note, "|")
    for (k = 0; k < 1000; k++) {
        date = sprintf("20%02d-%02d-%02d", 20 + int(rand() * 7),
            1 + int(rand() * 12), 1 + int(rand() * 28))
        cell = note[1 + int(rand() * nnote)]
        if (k % 500 == 0) {
            cell = "\"" cell ", see the store\nchecked again\""
        } else if (k % 50 == 0) {
            cell = "\"" cell ", see the store\""
        }
        body[k] = sprintf(",%s,%s,%s,%d,%.2f,%.3e,%s\n", date,
            city[1 + int(rand() * ncity)],
            product[1 + int(rand() * nproduct)], 1 + int(rand() * 500),
            rand() * 1000, rand() / 100, cell)
    }
    buf = "id,date,city,product,quantity,price,ratio,note\n"
    total = length(buf)
    for (n = 1; total < target; n++) {
        record = n body[n % 1000]
        buf = buf record
        total += length(record)
        if (n % 1000 == 0) {
            printf "%s", buf
            buf = ""
        }
    }
    printf "%s", buf
}' >"$2"
