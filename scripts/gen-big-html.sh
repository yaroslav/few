#!/bin/sh
# Writes an HTML page of about SIZE bytes to PATH, as a browser saves one: its
# pictures (three made-up SVG drawings) beside it in PATH's name with _files
# in place of its extension. The page has a title, a navigation bar, then its
# main content: sections of a heading, paragraphs with links, a list, and
# every few sections a table or a code block; the first sections show the
# pictures. It ends on a whole section, so it may run past SIZE by part of
# one. SIZE takes a K, M or G suffix (powers of 1024):
# gen-big-html.sh 60M /tmp/big.html
set -eu

if [ $# -ne 2 ]; then
    echo "usage: $0 SIZE PATH   (SIZE like 512K, 60M, 1G or plain bytes)" >&2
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

out=$2
files=${out%.*}_files
mkdir -p "$files"
for n in 1 2 3; do
    case $n in
    1) colour=#c0392b shape='<circle cx="60" cy="40" r="30"/>' ;;
    2) colour=#27ae60 shape='<rect x="20" y="10" width="80" height="60"/>' ;;
    3) colour=#2980b9 shape='<polygon points="60,5 115,75 5,75"/>' ;;
    esac
    svg='<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"'
    printf '%s fill="%s">%s</svg>\n' \
        "$svg" "$colour" "$shape" >"$files/picture$n.svg"
done

# Sections are made from a few fixed pieces, so awk stays fast: only the
# numbers differ. Every byte is ASCII, so awk's length() counts bytes; the
# page goes out a hundred sections at a time.
awk -v target="$((num * mult))" -v files="${files##*/}" 'BEGIN {
    nword = split("harbour bridge ferry market library garden lantern " \
        "meadow river orchard tower station", word, " ")
    head = "<!doctype html>\n<html lang=\"en\">\n<head>\n" \
        "<meta charset=\"utf-8\">\n" \
        "<title>A big page</title>\n</head>\n<body>\n" \
        "<nav><a href=\"index.html\">Home</a> " \
        "<a href=\"about.html\">About</a></nav>\n<main>\n" \
        "<h1>A big page</h1>\n"
    buf = head
    total = length(buf)
    for (k = 1; total < target; k++) {
        w = word[1 + k % nword]
        s = "<h2 id=\"s" k "\">Section " k ": the " w "</h2>\n" \
            "<p>Section " k " tells of the " w " in a few plain " \
            "sentences, so a reader has words to wrap and to look for. " \
            "It links to <a href=\"#s" (k + 1) "\">the next section</a> " \
            "and back to <a href=\"#s1\">the first</a>, and its words go " \
            "on long enough to fill a line or two of any window.</p>\n" \
            "<ul>\n<li>The " w " first</li>\n<li>Then the " \
            word[1 + (k + 1) % nword] "</li>\n" \
            "<li>And last the " word[1 + (k + 2) % nword] "</li>\n</ul>\n"
        if (k <= 3) {
            s = s "<p><img src=\"" files "/picture" k ".svg\" " \
                "alt=\"Picture " k "\"></p>\n"
        }
        if (k % 5 == 0) {
            s = s "<table>\n" \
                "<tr><th>Item</th><th>Count</th><th>Price</th></tr>\n" \
                "<tr><td>" w "</td><td>" k % 97 "</td><td>" k % 13 \
                ".50</td></tr>\n" \
                "<tr><td>" word[1 + (k + 3) % nword] "</td><td>" k % 89 \
                "</td><td>" k % 7 ".25</td></tr>\n" \
                "</table>\n"
        }
        if (k % 7 == 0) {
            s = s "<pre><code class=\"language-rust\">fn section_" k \
                "() -&gt; u32 {\n" \
                "    let " w " = " k ";\n    " w " * 2\n}</code></pre>\n"
        }
        buf = buf s
        total += length(s)
        if (k % 100 == 0) {
            printf "%s", buf
            buf = ""
        }
    }
    printf "%s</main>\n</body>\n</html>\n", buf
}' >"$out"
