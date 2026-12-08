#!/bin/sh
# Writes a PDF of PAGES US Letter pages to PATH, each saying "Page N" in
# Helvetica, then pads it with an unused stream of PAD_MIB mebibytes of
# zeros, so its size can be chosen apart from its pages:
# gen-big-pdf.sh 100000 257 /tmp/big.pdf
set -eu

if [ $# -ne 3 ]; then
    echo "usage: $0 PAGES PAD_MIB PATH" >&2
    exit 2
fi
pages=$1 pad=$2 out=$3
for n in "$pages" "$pad"; do
    case $n in
    '' | *[!0-9]*)
        echo "$0: not a whole number: $n" >&2
        exit 2
        ;;
    esac
done
pad_bytes=$((pad * 1048576))

# Objects: 1 the catalog, 2 the page tree (every page a kid of it), 3 the
# font, then each page and its content stream (4 + 2i and 5 + 2i), and last
# the padding stream. awk writes all but the padding's bytes, counting every
# byte it writes (all ASCII, so length() counts bytes), and leaves the
# cross-reference table and trailer, which follow the padding, in PATH.tail.
awk -v pages="$pages" -v pad="$pad_bytes" -v tail="$out.tail" 'BEGIN {
    at = 0
    out("%PDF-1.7")
    count = 4 + 2 * pages
    offset[1] = at
    out("1 0 obj")
    out("<< /Type /Catalog /Pages 2 0 R >>")
    out("endobj")
    offset[2] = at
    out("2 0 obj")
    out("<< /Type /Pages /Count " pages)
    out("/Kids [")
    for (i = 0; i < pages; i++) {
        kids = kids (4 + 2 * i) " 0 R "
        if (length(kids) > 4000) {
            out(kids)
            kids = ""
        }
    }
    if (kids != "") out(kids)
    out("] >>")
    out("endobj")
    offset[3] = at
    out("3 0 obj")
    out("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    out("endobj")
    for (i = 0; i < pages; i++) {
        page = 4 + 2 * i
        offset[page] = at
        out(page " 0 obj")
        out("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] " \
            "/Resources << /Font << /F1 3 0 R >> >> " \
            "/Contents " (page + 1) " 0 R >>")
        out("endobj")
        text = "BT /F1 24 Tf 72 400 Td (Page " (i + 1) ") Tj ET"
        offset[page + 1] = at
        out((page + 1) " 0 obj")
        out("<< /Length " length(text) " >>")
        out("stream")
        out(text)
        out("endstream")
        out("endobj")
    }
    padding = count
    offset[padding] = at
    out(padding " 0 obj")
    out("<< /Length " pad " >>")
    out("stream")
    at += pad
    # After the zeros: a line feed, the end of the stream and the object.
    at += length("\nendstream\nendobj\n")
    printf "\nendstream\nendobj\n" > tail
    xref = at
    printf "xref\n0 %d\n", padding + 1 > tail
    printf "0000000000 65535 f \n" > tail
    for (n = 1; n <= padding; n++) printf "%010d 00000 n \n", offset[n] > tail
    printf "trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n",
        padding + 1, xref > tail
}
function out(line) {
    print line
    at += length(line) + 1
}' >"$out"
if [ "$pad_bytes" -gt 0 ]; then
    head -c "$pad_bytes" /dev/zero >>"$out"
fi
cat "$out.tail" >>"$out"
rm "$out.tail"
