# Terminals

How few should show a picture, its links, a table, a PDF and a book in each
terminal. Try each item and write what you saw in its **Result** line: `ok`,
or what went wrong.

## What to try

Use a PNG or JPEG a few hundred pixels or more across, and a text file beside
it:

1. `few photo.png`: the picture shows, or its place says it can't.
2. The status row ends in `kitty`, `iTerm2` or `sixel` when few draws the
   picture, `no graphics` when it can't.
3. `=`: the `Graphics` row says the same (`kitty`, `iTerm2`, `sixel` or
   `none`). `Esc` closes it, and the picture is whole again.
4. `Ctrl+Z`, then `fg`: few comes back with the picture.
5. `few photo.png notes.txt`, then `:n` and `:p`: the picture goes with its
   file, the text shows with nothing of the picture left between its lines,
   and the picture comes back with its file.
6. Resize the window: the picture is drawn again to fit.
7. A picture taller than the window (`j`, `Space`, `G`, the wheel): it
   scrolls, with nothing of the part shown before left behind.
8. `q`: the screen is as it was before few, with nothing of the picture left
   and nothing typed at the prompt.
9. `cat photo.png | few`: the picture shows as in 1, once all of it has
   come, with `stdin` in the status row.
10. `few anim.gif` (an animated GIF smaller than the window; an animated
    WebP and an APNG too): the first frame at once, then, where the checklist
    says it plays, the picture moving at its own pace, and the status row
    counting its frames (`GIF · 480×270 px · 12 frames · kitty`). With
    `--no-animation`, the first frame only, everywhere.
11. `few build.log`, a log naming a web address and a file beside it (`see
    https://example.com` and ` --> src/main.rs:2:5`, with `src/main.rs`
    there): both are underlined in blue, the line and column part of the
    file's link. Open each as the checklist item says (Cmd+click on macOS,
    Ctrl+click elsewhere, unless it says otherwise): the address opens in the
    browser, the file in what the terminal opens files with. Nothing opens
    where the item says `links not supported`. With `EDITOR=code`, a click on
    `src/main.rs:2:5` opens VS Code at line 2, column 5.
12. `few photo.png`, then `+` three times, `→`, `-`, `0`: the picture grows,
    with nothing left of either size around it; `→` shows its right part; `0`
    brings back the starting size. In Ghostty and kitty each `+` and `-`
    resizes the picture at once, a little soft (it may sit up to a cell off),
    then it sharpens in place a moment later; elsewhere, and for an animated
    picture or a thin banner a few rows tall, the old size stays until the new
    one shows. The status row shows the zoom (`· 150% ·`) only when not at the
    start. Then `few drawing.svg` (any SVG) and `+` until it stops: in Rex,
    Ghostty and kitty it stops with `Can't zoom in further`, the picture
    still showing, never a black screen.
13. Tables, with the samples in
    `crates/formats/few-fmt-csv/tests/fixtures/`:
    - `few simple.csv`: the cells in columns, a dim `│` between them, the
      header bold over a dim rule, the number columns aligned right, the
      status row saying `rows 1–6/6`.
    - `few wide.csv` in a window narrower than its 40 columns: the columns
      that fit, the right edge fading where more go on; `→` shows the columns
      from the next one on, `←` brings it back, a whole column at a time, the
      leftmost one always whole, the header staying on top.
    - `few quoted.csv` in a window 24 rows tall: the kettle's row three
      lines tall, one for each line of its note, its other cells blank below
      their text; the quotes around a cell don't show, while a comma and a `"`
      inside one do.
    - `few long-cells.csv`: the titles and links cut with `…` at two fifths
      of the window's width; `w` says `Wrapping cells on` and wraps them
      inside their columns, a row at most a fifth of the window tall; `w`
      again cuts them. The links are underlined in blue, their `…` too, and a
      click on any part of one, cut or wrapped, opens its whole address, as in
      step 11.
    - `scripts/gen-big-csv.sh 1G big.csv`, then `few big.csv`: the table at
      once; `50%` lands in the middle at once; within a few seconds the status
      row counts the rows (`rows A–B/N`) and every row on screen is a whole
      record under the header. Then `v`: the file's text from the first line
      of the record on top, coloured by its separator, the keys line saying `v
      preview`; `3j`, then `v`: the table from the record holding the line on
      top.
    - `cat simple.csv | few`: the table, with `stdin` in the status row; `v`
      says `This file has no other view`.
    - `e` in `few simple.csv`, with `EDITOR=vi` (or nano): the editor opens
      on line 2, the record on top; when it closes, the table shows the file
      as saved.
14. PDFs, a paper of a few pages of text and a scanned one:
    - `few paper.pdf`: its pages one under another, a blank row between them
      and a margin of two columns each side, the status row saying `page
      1–2/N`. With `--page-margin-rows 0 --page-margin-cols 0` the pages touch
      and reach the window's sides.
    - `+` twice, `→`, `-`, `0`: every page grows, with nothing of either size
      left around them, and the page in the middle staying in the middle; `→`
      shows their right part; `0` brings back the fit. In Ghostty and kitty
      `+` resizes the pages at once, a little soft, and they sharpen together
      a moment later; elsewhere, and when a zoom out brings in pages not drawn
      yet, the pages shown stay until those at the new size are drawn. The
      status row shows the zoom (`· 150% ·`) only when not at the fit.
    - `v`: the text under `── page N ──` rules, from the line at the height
      you were reading; `v` again: the pages, at that line's height.
    - `few crates/formats/few-fmt-pdf/tests/fixtures/latex.pdf`, then `v`:
      the front page's rule says `── page i ──`; headings start with `#` or
      `##`, in bold, each over a rule (`═` under `#`, `─` under `##`); the
      bullets `•` and `◦` and the numbers `1.` and `2.` stand before their
      items, an item's second row starting under its text; the code shows in
      the theme's code colour with its spacing; `https://example.com/project`
      and `the manual` open their pages on Cmd+click or Ctrl+click; no running
      head (`1 LOOKS OF THE WORDS`) or page number shows. In a window narrower
      than a code line the line goes on in the next row, cut anywhere.
    - `/` and a word from a later page: few lands on that page with the word
      drawn inverted on it; `n` goes on to the next; `Alt+u` clears them.
    - `few scan.pdf`: its pages; `v` and `/` say it has no text. `+` twice:
      the second step shows the sharp page much sooner than the first.
    - Where the checklist says `no graphics`: `few paper.pdf` opens in its
      text, as soon as the terminal answers; `v` shows its pages, each with
      the note in its place.
15. Pictures through files, on this machine (not over SSH), with a large
    camera photo and a text file: `few big.jpg notes.txt`, then `+` three
    times, `0`, `:n`, `:p`, `Ctrl+Z` and `fg`, and `q`. The picture shows at
    each step, larger, back at its size, back after the text and back after
    `fg`. Then `ls $TMPDIR | grep tty-graphics-protocol-few` prints nothing:
    few leaves no picture file behind. Do it again with `few paper.pdf`
    and `+`, `:n` past it and back.
16. The bottom lines, in a window 24 rows tall: `few notes.txt` shows the
    status line and, under it, the keys line `/ find · e edit · w wrap · ?
    help · q quit`, its keys bold, ending one column short of the right edge.
    `/` opens the find prompt on the keys line while the status line stays
    where it was; `Esc` brings the keys back. Narrow the window: the keys go
    from the right, `? help · q quit` last. Make it shorter than 12 rows: one
    bottom row, the keys at the right of the status line. `few --preset less
    notes.txt`: one bottom row.
17. Web pages, with `crates/formats/few-fmt-html/tests/fixtures/doc.html`
    and a page a browser saved with its pictures ("Web Page, Complete":
    `page.html` and `page_files/`):
    - `few doc.html`: `# Doc` and its rule on top, lists hanging under
      their bullets, code highlighted, tables framed, nothing reaching past
      the window's right edge.
    - `/Latin-1`, then `v`: its source, highlighted, from the line the page
      showed; `v` again: the page there.
    - In a table wider than the window (narrow the window): `w` shows the
      tables at their widest, `→` and `←` move a column at a time, the edges
      fading where columns go on; `w` again fits them.
    - `few page.html`: its pictures drawn among the lines, scrolling with
      the text; `a` shows its article alone, `a` again the full page, each
      where it was.
    - `few --images off page.html`: each picture a line saying what it
      shows, the text around it as before.
    - `cat page.html | few`: a blank page while it comes, then the page.
18. Markdown, with `crates/formats/few-fmt-md/tests/fixtures/doc.md` and
    a `notes.md` of your own holding a callout (`> [!WARNING]` and a line
    under it), a task list, front matter (`---`, `title: Notes`, `tags: [a,
    b]`, `---` at the top), two headings (`## First` and `## Second`, a screen
    of text under each) and a picture beside it
    (`![quadrants](quadrants.png)`, the PNG from few-fmt-image's fixtures):
    - `few doc.md`: `# Doc` and its `═` rule on top, the keys line
      naming `v source`, lists hanging under their bullets, code highlighted,
      tables framed, nothing reaching past the window's right edge.
    - `/quiet`, then `v`: the file as written, highlighted, the table's
      `--quiet` line on top; `v` again: the framed table there.
    - `few notes.md`: the front matter as a table, `title` and `tags` across
      its top; the callout a coloured bar and the label `Warning` in the same
      colour; `[x]` and `[ ]` in place of the bullets; the picture drawn among
      the lines, scrolling with the text.
    - `few --markdown-opens=source notes.md`: the file as written, the keys
      line naming `v preview`; `v`: the preview at the same place.
    - `few notes.md`: the tab or window title reads `Notes - …`, not the
      file's name; the keys line names `[ ] c headings`; `]` puts `## First`
      on top, `]` again `## Second`, `[` back, and `c` lists both, `Enter`
      going to the one picked.
19. Books, with `crates/formats/few-fmt-book/tests/fixtures/guide.epub` (a
    made-up guide to twenty lighthouses) and `small3.epub` beside it:
    - `few guide.epub`: its cover, a red picture, fills the first screen's
      text rows, centred; the status row says `part 1–1/21`; the tab or window
      title reads `A Guide to Twenty Lighthouses - 0%`.
    - `+` twice, `→`, `-`, `0`: the cover grows, the part showing staying in
      the middle and the status row showing the zoom (`· 400%`); `→` shows its
      right part once it is wider than the window; `0` brings back the cover
      filling the screen. The cover drawn before stays until the one at the
      new size is drawn.
    - `j` past the cover: the title, then each part under its rule (`── Harrow
      Point ──`), a part not read yet a `…` for a moment.
    - `c`: the book's contents; `Enter` on `The Last Light` goes there. `/`
      and a word from an early part: found, the parts between read as few
      goes.
    - `v` does nothing; `e` says the book can't be edited; `=` shows `Format
      EPUB 3.0` and `Parts 21`.
    - Resize the window: the cover fits the new screen.
    - `few fb2/small.fb2`, then `fb2/small.fbz`: the same as an EPUB, `=`
      showing `Format FB2`.
    - `few mobi/small.azw3`, then `mobi/small.mobi`: the same as
      `small3.epub`, `=` showing `Format AZW3` for both.
20. DjVu files, with `crates/formats/few-fmt-djvu/tests/fixtures/made.djvu`
    (four made-up pages, the last turned on its side), `alice.djvu` and
    `scan.djvu` beside it:
    - `few made.djvu`: its pages one under another, as a PDF's, the status
      row saying `page 1–1/4`; the tab or window title reads `A Small Book -
      0%`; `=` shows `Format DjVu`, `Title A Small Book`, `Author Ann Example`
      and `Pages 4`.
    - `+` twice, `→`, `-`, `0`: every page grows, the page in the middle
      staying in the middle; `→` shows their right part; `0` brings back the
      fit.
    - `v`: the text under `── page N ──` rules, `# Chapter I. Into the Woods`
      a heading on page 1, the paragraphs wrapped between words; `v` again:
      the pages, at that line's height.
    - `/Woods`: few lands on page 1 with the word drawn inverted on it;
      `Alt+u` clears it.
    - `gg`, then `]`: page 4 on top; `c` lists `Chapter I. Into the Woods`, `A
      Section` set in under it, and `Turned`, `Enter` going to the one picked.
    - `few alice.djvu`, then `v`: a scanned book's pages and the text hidden
      behind them, a word broken at a line's end (`sooth-`, `ing`) joined.
    - `few scan.djvu`: its page; `v` and `/` say it has no text.
21. Comics, with
    `crates/formats/few-fmt-book/tests/fixtures/comic/small.cbz` (ten
    made-up pages of solid colours, the sixth a double page) and `small.cb7`,
    `small.cbt` and `real.cbr` beside it:
    - `few small.cbz`: the cover, a red page, alone and whole on the first
      screen, centred; the status row says `page 1–1/10`; the tab or window
      title reads `The Lighthouse Keeper - 0%`.
    - `Space`: pages 2 and 3 side by side, the blue page 3 on the left (manga,
      read right to left), the status row saying `page 2–3/10`; `Space` again:
      a spread at a time, the cyan double page alone; `b` back a spread.
    - `o`: `Reading left to right`, the green page 2 moving to the left once
      the spread is drawn anew, the old drawing showing until then; `o` again:
      `Reading right to left`, and back.
    - `+` twice, `→`, `0`: the spread grows, the middle staying in the middle;
      `→` shows its right part; `0` brings back the spread whole on the
      screen.
    - `c` lists `Chapter 2`; `Enter` goes to pages 7 and 8. `=` shows `Format
      CBZ`, `Title The Lighthouse Keeper`, `Series Small Comics, 3`, `Reading
      right to left` and `Pages 10`; `/` says the comic has no text to search;
      `e` says it can't be edited.
    - Make the window narrow, so a spread is shorter than the screen: `Space`
      still turns a whole spread, its top at the top.
    - `few small.cb7`, then `few small.cbt`: the same pages and spreads.
    - `few real.cbr`: few says it can't read RAR archives; with `LESSOPEN`
      set to lesspipe, its listing shows instead.

Every terminal is asked, unless `--images` says how to draw: its name, then
whether it shows kitty graphics, then the size of its cells in pixels (only
when the window doesn't tell it), then, on this machine, whether it reads a
picture from a file, then its device attributes. What it says it can do
decides, never what its environment calls it. A terminal that says yes to
kitty's query is taken to draw the picture's placeholder cells (kitty's
protocol has no question for them), except the terminals known to say yes
without drawing them, the only ones told by name: Konsole and zellij, whose
yes counts for nothing, and WezTerm, which gets inline images. Any other
terminal whose device attributes list sixel gets sixel.

## Checklist

- Ghostty
  - How few knows: asked: it says yes to kitty's query
  - Expected: the picture as soon as it answers; `kitty`; links: Cmd+click
    (Ctrl+click on Linux) opens each; 12 as written
  - Result:
- Rex (built on libghostty)
  - How few knows: asked: it says yes to kitty's query and lists no sixel
  - Expected: the picture as soon as it answers; `kitty`; 12 as written
  - Result:
- kitty
  - How few knows: asked: it says yes to kitty's query
  - Expected: the picture as soon as it answers; `kitty`; links: a click
    opens each; 12 as written
  - Result:
- iTerm2 3.7 or later
  - How few knows: asked: it says yes to kitty's query
  - Expected: the picture as soon as it answers; `kitty`; scrolling as smooth
    as in Ghostty; "Allow Terminal-Initiated Display?" asked at most once;
    links: Cmd+click opens each; 12 as written, few placing the picture
    anew as in Ghostty: write whether it resizes at once or blanks until it
    sharpens
  - Result:
- iTerm2 before 3.7
  - How few knows: asked: no kitty answer, its device attributes decide
  - Expected: `sixel` when they list it, else the note: write which
  - Result:
- iTerm2 before 3.7 with `--images iterm2`
  - How few knows: told
  - Expected: the picture at once; `iTerm2`; moves land at once, without
    gliding; "Allow Terminal-Initiated Display?" asked once at most when
    "remember my choice" is ticked; links: Cmd+click opens each; 12 as written
  - Result:
- iTerm2 before 3.7 with `--images iterm2`, holding `j` in a tall picture
  - How few knows: told
  - Expected: iTerm2's memory in Activity Monitor stays level: pictures drawn
    over others don't pile up until the screen is cleared
  - Result:
- `--images kitty` in iTerm2 3.7
  - How few knows: told
  - Expected: the picture drawn with kitty's placeholder cells, and scrolling
  - Result:
- WezTerm
  - How few knows: asked: it names itself `WezTerm`, one of the terminals
    known to say yes to kitty's query without drawing its cells
  - Expected: the picture as soon as it answers; `iTerm2`; moves land at
    once; links: a click opens each; 12 as written
  - Result:
- WezTerm, a PNG with transparency
  - How few knows: as above
  - Expected: `=`, then `Esc`: nothing of the box shows through the picture
  - Result:
- WezTerm, or iTerm2 before 3.7 with `--images iterm2`: `--no-status-line`,
  a tall picture
  - How few knows: as above
  - Expected: the picture reaches the bottom row, and the screen never jumps
    up a line
  - Result:
- WezTerm, or iTerm2 before 3.7 with `--images iterm2`: `--preset less -X`
  - How few knows: as above
  - Expected: `q` leaves the last page on the screen, picture and all
  - Result:
- SSH from iTerm2 or WezTerm
  - How few knows: asked, as at home
  - Expected: what it shows at home: `kitty` from iTerm2 3.7 on, `iTerm2` in
    WezTerm; links:
    the address opens as on this machine; the file's link names the machine
    few runs on: write what the terminal does with it; 12 as written
  - Result:
- foot
  - How few knows: asked: its device attributes list sixel
  - Expected: the picture as soon as it answers; `sixel`; moves land at once,
    and nothing of the rows shown before is left behind; links:
    `Ctrl+Shift+O`, then the letters shown on a link, opens it; 12, the
    picture larger only as far as few may draw it
  - Result:
- xterm started as `xterm -ti vt340 -xrm 'XTerm*numColorRegisters: 256' -xrm
  'XTerm*maxGraphicSize: 4096x4096'`
  - How few knows: asked: no kitty answer, the device attributes list sixel
  - Expected: the picture as soon as the terminal answers, in its own colours;
    `sixel`; links not supported: both stay text that nothing opens; 12, the
    picture larger only as far as few may draw it
  - Result:
- xterm as above, a PNG with transparency
  - How few knows: as above
  - Expected: `j` a few times, then `=` and `Esc`: nothing of the rows shown
    before, or of the box, shows through the picture's transparent parts
  - Result:
- xterm started as `xterm -ti vt340` alone
  - How few knows: as above
  - Expected: the picture, but its colours wrong (xterm keeps 16 colours
    unless told) and cut at 1000 px a side: start it as in the item above
  - Result:
- Konsole
  - How few knows: asked: it names itself `Konsole`, says yes to kitty's
    query, and lists sixel
  - Expected: the picture as soon as the terminal answers; `sixel`; `=` then
    `Esc`, and `?` then `q`: the picture is whole again; `=` open: the picture
    stays left and right of the box, both sides; links: with the profile's
    "Allow escape sequences for links" on, Ctrl+click opens each; off, links
    not supported; 12, the picture larger only as far as few may draw it
  - Result:
- Holding `j` in a tall picture, in xterm and in Konsole
  - How few knows: as above
  - Expected: the picture follows, a step at a time, with nothing of the rows
    shown before left behind and the status row never covered
  - Result:
- foot and Konsole on a scaled HiDPI display (125 %, 150 % or 200 %)
  - How few knows: as above
  - Expected: the picture fills its place exactly, neither smaller nor larger,
    and never reaches the status row: the cell size the terminal reports is
    the one it paints sixel pixels at
  - Result:
- iTerm2 with `--images sixel`
  - How few knows: told
  - Expected: the picture drawn as sixel; `sixel`; `j`, `k` and `Space` in a
    tall picture leave nothing behind
  - Result:
- WezTerm with `--images sixel`
  - How few knows: told
  - Expected: the picture drawn as sixel; `sixel`
  - Result:
- foot, xterm or iTerm2 with `--images sixel` and `--no-status-line`, a tall
  picture
  - How few knows: as above
  - Expected: the bottom row stays blank under the picture, also at its end
    (`G`), and the screen never jumps up a line
  - Result:
- A terminal that tells no cell size in pixels, with `--images sixel`
  - How few knows: asked the cell size alone
  - Expected: the picture as soon as the terminal answers; with no answer, a
    blank place for a tenth of a second, then the note `This terminal didn't
    tell its cell size, so few can't draw images.`; `no graphics`
  - Result:
- Apple Terminal
  - How few knows: asked: no kitty answer
  - Expected: the note as soon as the terminal answers; `no graphics`; links
    not supported
  - Result:
- tmux with `set -g allow-passthrough on`, in Ghostty or kitty
  - How few knows: asked through tmux: the terminal outside names itself and
    says yes
  - Expected: the picture; `kitty`; links: from tmux 3.4 with the `hyperlinks`
    terminal feature (`set -as terminal-features ',xterm-ghostty:hyperlinks'`,
    or the terminal's own `TERM`), as in the terminal outside; otherwise links
    not supported; 12 as written
  - Result:
- tmux without passthrough, in Ghostty or kitty
  - How few knows: asked through tmux: nothing comes back
  - Expected: a blank place for a tenth of a second, then the note `This
    terminal can't show images (in tmux: set allow-passthrough on).`; `no
    graphics`
  - Result:
- tmux with passthrough, in iTerm2 3.7 or later
  - How few knows: asked through tmux: the terminal outside names itself
  - Expected: the picture; `kitty`; 12 as written
  - Result:
- tmux with passthrough, in WezTerm or iTerm2 before 3.7
  - How few knows: asked through tmux: WezTerm names itself; iTerm2's device
    attributes decide
  - Expected: the note `This terminal can't show images inside tmux.` (in
    iTerm2 when its attributes list sixel, else `This terminal can't show
    images.`); `no graphics`
  - Result:
- tmux without passthrough, in WezTerm or iTerm2 before 3.7
  - How few knows: asked through tmux: nothing comes back
  - Expected: the note `This terminal can't show images (in tmux: set
    allow-passthrough on).`; `no graphics`
  - Result:
- zellij in foot, Konsole or another sixel terminal
  - How few knows: asked: zellij answers for itself and lists sixel
  - Expected: the picture as soon as it answers; `sixel`; links: write whether
    they open as in the terminal outside; 12, the picture larger only as far
    as few may draw it
  - Result:
- zellij in Ghostty or kitty
  - How few knows: asked: zellij lists no sixel there
  - Expected: the note as soon as it answers; `no graphics`; links: write
    whether they open as in the terminal outside
  - Result:
- tmux with passthrough, in foot or Konsole
  - How few knows: asked through tmux: the device attributes list sixel
  - Expected: the note `This terminal can't show images inside tmux.`; `no
    graphics`
  - Result:
- SSH from Ghostty or kitty
  - How few knows: asked, as at home
  - Expected: the picture; `kitty`; links: the address opens as on this
    machine; the file's link names the machine few runs on: write what the
    terminal does with it; 12 as written
  - Result:
- kitty, an animated GIF, WebP or APNG
  - How few knows: as above
  - Expected: it plays, as many times as a browser plays it (a GIF without a
    loop count once); `:n` then `:p`: it plays again; `q` with `--preset less
    -X` leaves it on its last frame; `+`: it plays on at its new size
  - Result:
- Rex, an animated GIF
  - How few knows: as above
  - Expected: it plays, as in kitty
  - Result:
- kitty, an animated GIF whose frames take more than 16 MiB as kitty's
  commands (a long photographic one)
  - How few knows: as above
  - Expected: its first frame at once; the status row says `… frames, shown
    still` within a second or two
  - Result:
- WezTerm, or iTerm2 before 3.7 with `--images iterm2`: an animated GIF
  larger than 12 MB
  - How few knows: as above
  - Expected: its first frame; the status row says `… frames, shown still`
  - Result:
- Ghostty 1.3.1 or older, an animated GIF
  - How few knows: as above
  - Expected: the frames are sent, and its first frame shows (it doesn't play
    kitty's animations)
  - Result:
- Ghostty built from its sources after 1.3.1 (`1.3.2-main+…`), an animated GIF
  - How few knows: as above
  - Expected: the frames are sent: write whether it plays them
  - Result:
- SSH from Ghostty, an animated GIF
  - How few knows: asked, as at home
  - Expected: as at home: it plays in builds after 1.3.1
  - Result:
- iTerm2 3.7 or later, an animated GIF
  - How few knows: as above
  - Expected: its first frame: the frames are sent, but iTerm2 takes kitty's
    animation commands without playing them; with `--images iterm2`, it plays
  - Result:
- iTerm2 before 3.7 with `--images iterm2`, an animated GIF, WebP or APNG
  - How few knows: as above
  - Expected: the GIF plays (an APNG or a WebP as macOS decodes it: write
    which play), inside its place; `=` then `Esc`: the first frame while the
    box shows, then it plays again; one taller than the window: its first
    frame, scrolling as a still picture; `q` with `--preset less -X`: it keeps
    playing in the scrollback; `+`: it plays at its new size while all of it
    fits the window, its first frame once it doesn't
  - Result:
- WezTerm, an animated GIF, WebP or APNG
  - How few knows: as above
  - Expected: each plays, exactly in its place (try one whose width is not a
    whole number of cells, e.g. 95 px wide): nothing of it below or right of
    the still first frame when `=` opens over it; one taller than the window:
    its first frame, scrolling as a still picture; `+`: it plays at its new
    size while all of it fits the window, its first frame once it doesn't
  - Result:
- foot, xterm or Konsole, an animated GIF
  - How few knows: as above
  - Expected: its first frame, as a still picture
  - Result:
- Ghostty and kitty on this machine, a large photo
  - How few knows: they read the test picture from a file, delete it and say
    so
  - Expected: 15 as written; each zoom's picture comes noticeably sooner than
    over SSH
  - Result:
- Ghostty or kitty with `TMPDIR` pointing outside the system's temporary
  directories
  - How few knows: kitty reads the test file but leaves it there
  - Expected: pictures as usual, through the terminal; 15 as written, nothing
    left in `TMPDIR`
  - Result:
- Each terminal of the list, a table
  - How few knows: nothing to know: a table is text
  - Expected: 13 as written, the same in each, the `│`, `─` and `┼` of the
    lines meeting without gaps
  - Result:
- Each terminal that draws the picture, a PDF
  - How few knows: as for a picture
  - Expected: 14 as written, its pages drawn as the picture is (`kitty`,
    `iTerm2` or `sixel` in the `=` box), moves landing at once where they do
    for a picture; with sixel, zoom only as far as few may draw a page
  - Result:
- Each terminal with `no graphics`, a PDF
  - How few knows: as for a picture
  - Expected: its text at once; `v` its pages, each with the note in its place
  - Result:
- Each terminal of the list, a web page
  - How few knows: as for a picture
  - Expected: 17 as written, its pictures drawn as a picture is (or each a
    line where the terminal draws none), the frames of its tables meeting
    without gaps
  - Result:
- Each terminal of the list, markdown
  - How few knows: as for a picture
  - Expected: 18 as written, the picture drawn as a picture is (or a line
    where the terminal draws none), the callout's colour the same on its bar
    and label
  - Result:
- Each terminal of the list, a book
  - How few knows: as for a picture
  - Expected: 19 as written, the cover drawn as a picture is (or `[image:
    Cover]` where the terminal draws none, and `+` doing nothing there)
  - Result:
- Each terminal that draws the picture, a DjVu
  - How few knows: as for a picture
  - Expected: 20 as written, its pages drawn as a PDF's are (`kitty`, `iTerm2`
    or `sixel` in the `=` box); with sixel, zoom only as far as few may draw
    a page
  - Result:
- Each terminal with `no graphics`, a DjVu
  - How few knows: as for a picture
  - Expected: its text at once; `v` its pages, each with the note in its place
  - Result:
- Each terminal that draws the picture, a comic
  - How few knows: as for a picture
  - Expected: 21 as written, its spreads drawn as a PDF's pages are (`kitty`,
    `iTerm2` or `sixel` in the `=` box), each spread whole on the screen; with
    sixel, zoom only as far as few may draw a spread
  - Result:
- Each terminal with `no graphics`, a comic
  - How few knows: as for a picture
  - Expected: each spread with the note in its place; `o` still says which way
    the pages read
  - Result:

`--images off` shows the plain note in every terminal, tmux too, `--images
kitty` draws without asking, and `--images iterm2` and `--images sixel` draw
inline images and sixel without asking (inside tmux, the note).

## Inside tmux

- tmux must know that the terminal outside shows true colour, as each
  picture's cells name it by a 24-bit colour: `set -as terminal-features
  ',xterm-ghostty:RGB,xterm-kitty:RGB'` (or the terminal's own `TERM`) in
  `~/.tmux.conf`. Without it the cells show the wrong picture or none.
- Right after `tmux new 'few photo.png'`, tmux may still be asking the
  terminal outside about itself, and its answers can reach few as keys.
  Start few from a shell inside tmux instead.
