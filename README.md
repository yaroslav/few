# few

**few—an omnivorous terminal reader and pager. Not less: fewer.**

**few** shows a file one screen at a time, like `less` and `more`: text and
logs, **source code highlighted**, **markdown** laid out as on GitHub, the
coloured output of git and other programs, man pages, **CSV and TSV files as
tables**, **pictures in more than twenty formats**, **PDFs** and DjVu files,
**EPUB, FB2, MOBI and AZW3 books**, comics and manga, and web pages. Files
compressed with gzip, xz, zstd and the like open as what they hold. It works
as a drop-in for `less`.

![few showing a markdown preview, a photo, a PDF page and a CSV table](https://raw.githubusercontent.com/yaroslav/few/main/assets/screenshots/1.png)

![few showing its list of formats, highlighted source code, an EPUB book and a man page with its headings](https://raw.githubusercontent.com/yaroslav/few/main/assets/screenshots/2.png)

- Beginner-friendly. Press `?` for help, `q` or `Esc` to quit. The mouse wheel
  scrolls.
- Compatible with `less`. It reads `$LESS`, takes the usual flags and start
  commands, and has a preset with the keys of `less`.
- Fast on huge files. A file opens at once, however big it is, and lines are
  counted in the background. Output piped in shows as it arrives.
- Clickable. Web addresses and the names of files that exist, in compiler
  errors and backtraces too, become links you open with Cmd+click or
  Ctrl+click, in terminals that support links. A file with a line number can
  open in your editor at that line.

How few compares with less, more and other tools: [few and other
tools](#few-and-other-tools).

## Contents

- [Platforms](#platforms)
- [Install](#install)
  - [With mise](#with-mise)
  - [From source](#from-source)
- [few and other tools](#few-and-other-tools)
  - [What a pager is](#what-a-pager-is)
  - [How few differs](#how-few-differs)
- [Usage](#usage)
- [Use few as your pager](#use-few-as-your-pager)
- [Keys](#keys)
  - [Default preset](#default-preset)
  - [The less preset](#the-less-preset)
- [The screen](#the-screen)
- [Files that change](#files-that-change)
- [Pipes and standard input](#pipes-and-standard-input)
- [Printing instead of paging](#printing-instead-of-paging)
- [Formats](#formats)
  - [Text](#text)
  - [Text in other encodings](#text-in-other-encodings)
  - [Syntax highlighting](#syntax-highlighting)
  - [Colours from other programs](#colours-from-other-programs)
  - [Man pages](#man-pages)
  - [Tables](#tables)
  - [Pictures](#pictures)
  - [Animated pictures](#animated-pictures)
  - [PDFs](#pdfs)
  - [DjVu files](#djvu-files)
  - [Books](#books)
  - [Comics](#comics)
  - [Web pages](#web-pages)
  - [Markdown](#markdown)
  - [Compressed files](#compressed-files)
  - [LESSOPEN](#lessopen)
- [Links](#links)
- [Terminals](#terminals)
  - [tmux](#tmux)
  - [zellij and SSH](#zellij-and-ssh)
  - [Sixel](#sixel)
- [Options](#options)
  - [Reading](#reading)
  - [Highlighting and colours](#highlighting-and-colours)
  - [Looks and terminal](#looks-and-terminal)
  - [Other](#other)
  - [Start commands](#start-commands)
- [Configuration](#configuration)
- [Development](#development)
- [Assisted by](#assisted-by)
- [License](#license)

## Platforms

macOS and Linux. few compiles on Windows but does not run there yet.

## Install

few runs in any terminal, but we recommend a modern terminal emulator that
can show pictures: Ghostty, Rex, kitty, iTerm2, WezTerm, foot or Konsole.
There few shows pictures, PDF pages, book covers and comics too; see
[Terminals](#terminals) for what each one draws.

On a Mac with Apple silicon, the best way to install few is
[Homebrew](https://brew.sh). It installs the manual too, and `brew upgrade`
brings each new release:

```sh
brew install yaroslav/tap/few
```

Homebrew on Linux installs it the same way.

Or download few for your system from the
[Releases page](../../releases/latest).
Each Linux file comes for Intel and AMD processors (`x86_64` or `amd64` in its
name) and for ARM (`aarch64` or `arm64`):

- Debian and Ubuntu: the `.deb`, then `sudo apt install ./few_*.deb`
- Fedora and RHEL: the `.rpm`, then `sudo dnf install ./few-*.rpm`
- Alpine: the `.apk`, then, as root, `apk add --allow-untrusted ./few_*.apk`
- Arch Linux: the `.pkg.tar.zst`, then `sudo pacman -U ./few-*.pkg.tar.zst`
- Any other Linux: the `linux-musl.tar.gz` archive, which runs on any
  distribution. Unpack it and put `few` in a folder on your `PATH`, such as
  `~/.local/bin`.
- macOS: the `apple-darwin.tar.gz` archive, for Macs with Apple silicon,
  unpacked the same way. On an Intel Mac, build few
  [from source](#from-source).

The packages install the manual, so `man few` works. An archive holds it as
`few.1` beside `few`: copy that to `~/.local/share/man/man1/`.

few for macOS isn't notarized by Apple, so macOS stops a copy downloaded in a
browser the first time it runs. This lets it run:

```sh
xattr -d com.apple.quarantine few
```

### With mise

[mise](https://mise.jdx.dev) installs few from the Releases page, picking the
archive for your system, and `mise upgrade` brings the next release:

```sh
mise use -g github:yaroslav/few
```

On Linux it takes the archive built for glibc 2.35 or later (Ubuntu 22.04,
Debian 12, Fedora 36 and later), or the musl one on Alpine. On an older
system install a package from the list above instead.

### From source

`rustup` picks the Rust toolchain pinned in `rust-toolchain.toml`:

```sh
git clone <this repository> few
cd few
cargo build --release
cp target/release/few ~/.local/bin/      # or anywhere else on your PATH
mkdir -p ~/.local/share/man/man1
cp doc/few.1 ~/.local/share/man/man1/    # the manual
```

With `~/.local/bin` on your `PATH`, `man few` finds the manual there.

HEIC pictures (the photos iPhones take) show on macOS through the system's own
decoder. Elsewhere, build with `cargo build --release --features heic`. That
is off by default: HEVC, the coding HEIC uses, is covered by patents that may
apply where you live, and the decoder few uses there is young. A build
without it says `[image: NAME — this build can't read HEIC]` in the picture's
place.

## few and other tools

### What a pager is

A pager shows text one screen at a time and lets you move around in it. more
and less are pagers, and so is few; programs such as `git` and `man` hand
their long output to one.

Other tools print text and exit: cat prints files as they are, bat prints them
highlighted and hands long output to a pager (less by default), and glow and
mdcat render markdown (`glow -p` and `mdless` page the result). few
highlights a file by itself, so `few main.rs` needs nothing in front of it,
and it lays markdown out itself, pictures included, with its source a key
away. bat or glow can hand their output to few, as to any pager.

### How few differs

**more** is the simplest. The Linux `more` calls itself "especially
primitive", goes back only in files, not in pipes, and unpacks no compressed
file; on macOS, `more` is less acting like more. few is far closer to less.

**less** is the standard pager on Unix-like systems, and few follows it
closely: it reads `$LESS`, takes the flags and start commands of less, and
`--preset less` gives it the keys of less. Where few differs:

- It highlights code itself, in 191 languages, with a choice of themes; less
  needs a `LESSOPEN` preprocessor for that. Both show the colours of git, grep
  or `ls --color` (less with `-R`) and a man page's bold and underlined words,
  in the looks `LESS_TERMCAP_md` and `LESS_TERMCAP_us` give them too; few
  also colours a man page's headings, options and references.
- It shows pictures itself, in more than twenty formats, camera RAW previews
  and iPhone photos among them, in Ghostty, kitty, iTerm2, WezTerm and sixel
  terminals, from a file or a pipe, zoomed with `+` and `-` (in Ghostty and
  kitty at once, sharpening a moment later) and scrolled sideways when wider
  than the window, and animated ones play in kitty, WezTerm and iTerm2 before
  3.7. An SVG shows as a preview, its picture, and `v` flips to its source,
  highlighted, and back. less shows a picture's bytes, or what a `LESSOPEN`
  preprocessor makes of it, and an SVG's text only.
- It shows CSV and TSV files as tables, from a file or a pipe: the header
  stays on top as you scroll, the columns line up, numbers to the right,
  numbers and dates in colour, empty and missing values quiet, and long cells
  are cut or wrapped within their column, their addresses and file names
  links. `Left` and `Right` move a whole column at a time, and a search
  scrolls to the column it finds. `v` flips to the file's text at the row
  you're on and back, `e` opens your editor at that row, and `-F` prints a
  short one as a table. less shows their text.
- It reads text in the Windows, KOI8, Japanese, Chinese and Korean encodings
  and in UTF-16 by itself, tells which from the text and says so on the status
  line, and a huge such file opens at once. less passes such bytes to the
  terminal as they are (`LESSCHARSET` only says which ones print), so they
  show as their text only through a converter such as `iconv`.
- It opens files compressed with gzip, bzip2, xz, lzma, zstd or lz4 itself, as
  what they hold (a gzipped CSV file is a table, `notes.md.xz` markdown laid
  out), from a file or a pipe, unpacked only as far as you read. less unpacks
  them only through a `LESSOPEN` preprocessor such as lesspipe, which then
  decides how each looks.
- It shows PDFs itself, without lesspipe: their pages drawn in the terminal
  and zoomed with `+` and `-`, their text searched with each hit marked on its
  page, and with `v` their text from the line you were reading, and back: its
  headings marked, its lists and code set out, its paragraphs reflowed, bold
  and italic shown, its links clickable and its running headers and page
  numbers dimmed. less needs a `LESSOPEN` preprocessor (lesspipe with
  pdftotext) for a PDF, and then shows its text only, flat: the lines as the
  page breaks them, the headers and page numbers among them.
- It shows DjVu files itself, scanned books among them: their pages drawn and
  zoomed as a PDF's, their hidden text a `v` away, searched with each hit
  marked on its page, and their outline on `c`. less needs a `LESSOPEN`
  preprocessor (lesspipe with djvutxt) for a DjVu, and then shows its text
  only.
- It shows EPUB, FB2, MOBI and AZW3 books itself, from a file or a pipe: from
  their cover, as one text with each part under a rule the book's contents
  name, the contents a key away, pictures drawn, notes gathered after their
  chapter or at the end, poems in their lines and a search through the whole
  book. less needs a `LESSOPEN` preprocessor (lesspipe with a converter) for a
  book, and then shows its text only.
- It shows comics and manga itself (CBZ, CB7, CBT, and EPUBs and AZW3s of
  pictures laid out page by page): two pages side by side as the book is
  printed, each spread whole on one screen, manga right to left, `o` to flip
  the way they read, and a large one opening at once. less shows a comic only
  as lesspipe's listing of the files in its archive.
- It shows web pages itself, from a file or a pipe: headings, lists and code
  laid out, tables framed and pictures drawn, opening where the main content
  starts; `v` flips to the page's source at the line you were reading and
  back, and `a` shows the article alone, as a browser's reader view does. less
  needs a `LESSOPEN` preprocessor (lesspipe with w3m, lynx or elinks) for a
  page, and then shows no pictures.
- It shows markdown laid out itself, as GitHub shows it: headings, lists and
  task lists, notes and warnings in colour, code highlighted, tables framed,
  pictures drawn and front matter as a table; `v` flips to the file as written
  at the line you were reading and back. less shows markdown as text, or laid
  out through a `LESSOPEN` preprocessor and an outside renderer, and then
  shows no pictures.
- In a web page, markdown, a man page, a PDF, a DjVu, a book or a comic, `]`
  and `[` go to the next and previous heading and `c` lists the headings to
  pick one (a man page's are its sections), and the terminal's title shows the
  document's own title where it has one. less knows no headings: it finds them
  only as a search for their text.
- Its marks work in pictures and PDFs too: in a picture, `'` brings back the
  zoom and the part of the picture you marked, and a PDF's pages and its text
  share their marks. less marks lines of text only, and more shows no
  pictures or pages to mark.
- It turns web addresses and the names of files that exist in any text,
  compiler errors and backtraces included, into links you can Cmd+click or
  Ctrl+click, a file's line in your editor too. less finds neither in the
  text; with `-R` it passes the links programs write, as few does, and its
  `^O` keys step through them and open one.
- It is set up for beginners: `q` or `Esc` quits, `?` shows help, a line at
  the bottom shows the keys for what is on screen, and the mouse wheel
  scrolls. less turns the wheel on with `--mouse`, its help key is `h`, and
  its bottom line names no keys.
- Searches ignore case unless the pattern has a capital, and wrap around the
  end of the file. less does both when asked: `-i`, and `^W` or
  `--search-options=W`.
- Scrolling glides instead of jumping. The terminal's title and progress bar
  follow your position.
- A file that changes on disk is reloaded at the next key press, keeping your
  place, and lines added to a log you are reading come in quietly. less
  reloads when you press `R`.
- `e` opens your editor at the line you are reading, telling VS Code, Helix,
  Sublime Text and Zed the line in their own form; less's `v` gives every
  editor `+N` unless `LESSEDIT` says otherwise.
- Output piped in shows as it arrives, and `G` stays at the end as more comes;
  in less, `G` waits until the program has written everything. A pipe given by
  its path (`few <(git diff)`) shows as it arrives too; less needs `-f` to
  open one.
- It runs your `LESSOPEN` preprocessor (lesspipe) only for files it can't show
  itself, such as archives; less runs it for every file, so there lesspipe
  decides how source code, tables, pictures and man pages look.

Where less is stronger: it has four decades of features that few lacks, such
as tags, showing only the lines that match (`&`) and your own key bindings
(`lesskey`). And it runs on Windows.

**bat** prints and leaves moving through the text to its pager. It shows git
changes in a column beside the text and can mark non-printable characters
(`-A`), and it declines to print pictures. few is one program that moves,
highlights, searches, follows a growing file, reloads a changed one and shows
pictures, tables, PDFs, DjVu files, books, comics, web pages and markdown laid
out. bat colours a man page once `col -bx` has taken its bold and underline
away; few colours it and keeps them.

## Usage

```sh
few notes.txt                  # read a file
few a.log b.log                # read several files; :n and :p switch
                               # between them
few +120 notes.txt             # start at line 120
few +/error app.log            # start at the first match of "error"
few +G app.log                 # start at the end
few +F app.log                 # start at the end and follow the file as
                               # it grows
few -N -S server.log           # line numbers, long lines cut instead of
                               # wrapped
few sales.csv                  # a table, its header pinned above the rows
few README.md                  # markdown laid out, its tables and
                               # pictures drawn
few app.log.gz                 # a compressed file, unpacked as you read
few --preset less notes.txt    # the keys and looks of less
git log | few                  # read what a program prints, as it prints it
git log -p --color | few       # in the colours it prints
few - notes.txt                # standard input, then a file
few <(git diff)                # a pipe given by its path, read as it arrives
MANPAGER=few man ls            # a man page, coloured, its bold and
                               # underlined words too
few photo.jpg                  # see a picture (in Ghostty, kitty,
                               # iTerm2, WezTerm, foot, …)
curl -s URL | few              # see a picture that comes through a pipe
few page.html                  # a web page, its tables and pictures drawn
few --article news.html        # only a page's article, without its
                               # menus and sidebars
```

## Use few as your pager

Programs that page their output (`git`, `man`, `psql`, `journalctl` and many
more) run whatever `$PAGER` names. Set it once in your shell's startup file:

- bash, `~/.bashrc` (on macOS also `~/.bash_profile`): `export PAGER=few`
- zsh, `~/.zshrc`: `export PAGER=few`
- sh, ksh, dash, `~/.profile`: `export PAGER=few`
- fish, run once (it's remembered): `set -Ux PAGER few`
- nushell, `env.nu` (`$nu.env-path`): `$env.PAGER = "few"`
- PowerShell, `$PROFILE`: `$env:PAGER = "few"`

Open a new terminal (or `source` the file) for it to take effect. man reads
`$PAGER` too unless `MANPAGER` is set. Some programs have a setting of their
own:

```sh
git config --global core.pager few       # git (or set GIT_PAGER)
export PSQL_PAGER=few                    # psql
export SYSTEMD_PAGER=few                 # systemctl, journalctl
export MANPAGER=few                      # man alone
```

These programs pipe their output to few, which shows it as it arrives and in
their colours. git starts its pager with `LESS=FRX`, and few understands it:
short output is printed and few exits, longer output is paged, and lines
show as they arrive, so a slow `git log -S` never looks stuck (see [Printing
instead of paging](#printing-instead-of-paging)). To have git page short
output too, set `quit-if-one-screen = false` in `few.toml`, or use `git
config --global core.pager 'few -+F'`.

To try few for one command without setting anything, put the variable in
front of it: `PAGER=few git log`, `MANPAGER=few man ls`.

## Keys

Press `?` in few to see the keys. A number before a key repeats or targets
it: `120g` goes to line 120, `50%` to the middle of the file. In a picture,
and in a book while its cover shows, a lone `0` is the zoom key; after another
digit it is part of the number, so `10G` and `10+` still count ten.

### Default preset

- `Down`, `j`, `Enter`, `Ctrl+N`, `Ctrl+E`: One line down
- `Up`, `k`, `Ctrl+P`, `y`, `Ctrl+Y`: One line up
- `Space`, `PageDown`, `f`, `Ctrl+V`: One page down
- `Shift+Space`, `PageUp`, `b`, `Ctrl+B`: One page up
- `d`, `Ctrl+D` / `u`, `Ctrl+U`: Half a screen down / up
- `Home`, `g`, `<`: Top (`<n>g`: line n)
- `End`, `G`, `>`: Bottom (`<n>G`: line n)
- `<n>%`: Go to n percent of the file
- `:<n>` then `Enter`: Go to line n, as in vim (`:$` then `Enter`: the last
  line)
- `Left`, `h` / `Right`, `l` (or `Alt+(` / `Alt+)`): Scroll sideways (when
  long lines are cut, a whole column at a time in a table or a web page's
  tables, and in a picture wider than the window); a number before the key is
  the columns
- `/`, `Ctrl+F`: Search forward
- `n` / `N`: Next / previous match
- `Alt+u`: Clear the search highlight
- `w`: Toggle line wrapping (in a table: wrapping long cells; in a web page:
  its tables at their widest or fitted to the window)
- `#`: Toggle line numbers
- `-` then `S`, `N` or `i`: Toggle cutting long lines, line numbers or
  ignoring case, as in less (in a picture, and in a book while its cover
  shows, `-` zooms out)
- `+` / `-`: In a picture, or in a book while its cover shows: zoom in / out
- `0`: In a picture, or in a book while its cover shows: back to the size it
  opened at
- `o`: In a comic: read its pages right to left or left to right
- `m` then a character: Set a mark; marked lines show a flag in the margin
- `'` then a character: Jump to that mark (in a picture, at the zoom it was
  set at)
- `''`: Jump back to the previous position
- `]` / `[`: In a web page, a markdown file, a man page, a PDF, a book or a
  comic: the next / previous heading (with a number, the nth)
- `c`: In a web page, a markdown file, a man page, a PDF, a book or a comic:
  the contents, a list of its headings to pick one from
- `:n` / `:p`: Next / previous file
- `v`: Switch between the preview and the source, in a file that has both (an
  SVG, a CSV or TSV table, a web page)
- `a`: In a web page: show its article alone, or the full page again
- `r`, `R`: Reload the file
- `e`: Open the file in your editor
- `F`: Follow the file as it grows
- `Ctrl+L`, `Ctrl+R`: Redraw the screen
- `=`, `Ctrl+G`: Show file information
- `?`: Help
- `Esc`, `Ctrl+C`: Cancel; quit when there is nothing to cancel
- `q`, `Q`, `ZZ`, `:q`: Quit
- `Ctrl+Z`: Suspend to the shell

`Esc` and `Ctrl+C` first close a prompt or the help, or stop a search, a wait
or following; only when there is nothing to cancel do they quit. `Ctrl+Z`
suspends few together with the program piping into it, and `fg` brings both
back (where no shell started few, it says it can't).

Searches ignore case unless the pattern has a capital letter, and wrap from
the end of the file to the top, saying so. To search backward, press `/` and
then `N`. With long lines cut (`-S`), a match off-screen sideways scrolls into
view; in a table, the column holding it does.

Marks work in pictures and PDFs too, and show their flag beside them. In a
picture, `'` brings back the zoom and the part of the picture that showed when
you set the mark, and `''` the view before a jump. A PDF's pages and its text
share their marks: a mark set in one shows and jumps in the other, and stays
on its page and at its height whatever the zoom.

`]` and `[` move between the headings of a web page, a markdown file (its
preview or its source), a man page (its sections), a PDF (its pages or its
text) and a book, and `c` lists them, indented by level, with the section you
are reading picked: `j` and `k` pick another, `Enter` goes there, `Esc` closes
the list. A PDF's headings are its bookmarks; one without bookmarks has the
headings found on the pages read so far, so more join as you read on. A book's
headings are its own contents; one without contents has the headings found in
the parts read so far, so more join as you read on. A man page coming through
a pipe has the sections that came so far. `''` comes back from where a heading
took you. Elsewhere these keys do nothing.

### The less preset

`--preset less` starts from the list above and changes these keys:

- `?`: Search backward
- `h`, `H`: Help
- `Ctrl+F`, `z`, `Alt+Space`: One page down
- `w`, `Alt+v`: One page up
- `e`, `J`: One line down
- `Ctrl+K`, `K`, `Y`: One line up
- `<n>p`: Go to n percent of the file, like `<n>%`
- `Alt+<` / `Alt+>`: Top / bottom (with a count: that line)
- `:f`: Show file information
- `:Q`: Quit
- `r`: Redraw the screen (`R` reloads)
- `v`: Open the file in your editor
- `s`: Switch between the preview and the source, in a file that has both (an
  SVG, a CSV or TSV table, a web page)
- `l`, `#`, `Shift+Space`: Not bound (`-S` toggles cutting long lines, `-N`
  line numbers)

The less preset also searches case-sensitively unless you give `-i` or `-I`,
does not wrap a search around the end of the file, does not fade the edges,
and keeps one bottom row, the keys at the right of the status line
(`--keys-line` adds the keys line). `Ctrl+C` quits only with `-K`. With `-X`
it pages on the terminal's main screen, as less does. The zoom keys in a
picture are the same in both presets.

## The screen

Scroll with the mouse wheel, as in any other window, or with the keys.
Selecting text with the mouse to copy it still works (inside tmux, hold
`Shift`).

The bottom of the screen is two lines, the status line and under it the keys
line:

```
README.md   lines   483–504/1203    40% ────────────────
                                    / find · e edit · w wrap · ? help · q quit
```

The status line shows the file, the lines on screen out of the total (`…`
while they are being counted; a table's rows, a PDF's pages, a book's parts),
and how far the top of the screen has come: `0%` at the start, `50%` after the
`50%` key, and `100%` in green whenever the end shows (`following` in follow
mode), with a thin rule that grows as you go. A long file name takes at most
half of the line and is shortened in the middle with `…`, so its start and its
extension both show.

The keys line shows the keys for what is on screen, then help, then quit: `+
zoom in · - zoom out` in a picture, which has nothing to find, and in a book
whose cover shows, `w wrap cells` in a table, `v` and the other view in a file
shown two ways, `e edit` in the text of a file you can open in your editor,
and `[ ] c headings` in a document with headings. While a PDF is still opening
only help and quit show, and a scanned PDF, which has no text, shows no `v` or
`/`. When the window is narrow the keys go from the right, one at a time, and
help and quit stay. Messages such as `No matches for "foo"` and the find
prompt show on the keys line, so the status line never moves; the keys come
back with the next key.

`--no-keys-line` keeps one bottom row, as the less preset does: the status
line with the keys at its right, where messages take the place of the name for
a moment. A window under 12 rows shows that one row too. `--no-hints` leaves
the keys out, and with them the keys line: one bottom row, the status line
alone (with `--keys-line` too, the keys line stays, blank, for messages and
prompts). `--no-status-line` gives every row to the text (messages and prompts
still show in the bottom row).

`=` shows the file's name, size, lines, language or format, and the config
file few read; for a table, its rows, columns, separator and whether it has
a header.

The terminal's title shows the file and your position (`README.md - 40%`)
until you quit; a web page, a markdown file, a PDF or a book with a title of
its own shows that title in place of the file's name (the status line keeps
the name). In Ghostty, WezTerm, iTerm2 and Windows Terminal the terminal's
progress bar follows your position too, except inside tmux; in terminals that
understand it, such as Ghostty, a tab can also show when piped output has
finished. Where the text goes on past an edge it fades a little. `--no-title`,
`--no-progress` and `--no-edge-fade` turn these off, and `--scrollbar` adds a
scrollbar.

## Files that change

When the file you are reading changes on disk, few notices at your next key
or turn of the wheel. Lines added at its end (a log, say) come in quietly,
keeping your place, marks and search. Any other change reads the file again,
keeps your place and says `The file changed on disk, reloaded`. `r` reloads by
hand.

`e` opens the file in your editor (the one `$VISUAL` or `$EDITOR` names, else
your system's default, nano or vi) at the line you are reading. When you close
the editor, few shows the file again with your changes, at the same place.
When few has just asked the terminal something (as it starts, or as a
picture first shows), `e` waits a moment for the answers, so they don't turn
up in your editor as typed text.

`F` (or `+F` at the start) follows the file: the view stays at the end and new
lines scroll in as they are written. `Esc` or `Ctrl+C` stops following without
quitting.

## Pipes and standard input

few reads standard input when it is given no file, or `-` among its files,
and reads a pipe given by its path (`few <(git diff)`, a named pipe,
`/dev/stdin`) the same way.

Output piped in shows as it arrives: the first screen comes at once, later
lines appear on their own, and `q` quits at once even while the program is
still writing. As in less, few reads only as far as you read, so a long `git
log -p` doesn't run on in the background.

While it arrives, the status row calls it `stdin` (or the pipe's path), with
no percentage yet. `G` and `F` stay at the end as more comes. A forward
search, `+/error`, `+120` and `120g` wait for their match or line to arrive,
and `50%` for the end; any key stops the wait. If reading stops early, few
says why and keeps what came. `r` can't reload standard input.

Output piped in has no file name, so few goes by what it holds: its first
line (a `#!` line, say) for the language, its start for colours, a man page or
a picture, and its first rows for a table. `-l` or `--format` names it
instead.

A picture can come through a pipe too (`curl -s URL | few`); the page stays
blank until all of it has come. A picture on standard input is held in memory,
so one over 256 MiB is refused, even from `few < big.png` (`few big.png`
shows it). TGA, XBM and SVGZ pictures are known only by their file name, so
from a pipe they open as text.

A web page can come through a pipe too (`curl -s URL | few`), told by how it
starts; it shows once all of it has come, its pictures looked for in the
folder few was started in. Markdown piped in has no name to tell it by, so
it shows as text: `-l markdown` highlights it, and `--format markdown` lays it
out once all of it has come.

## Printing instead of paging

**`-F`** (`--quit-if-one-screen`): when the only input fits on one screen,
few prints it and exits. Code and man pages are printed as few draws them,
web addresses as links; other text keeps other programs' colours and links, as
`less -R` prints it. A table that fits on one screen is printed as few shows
it, its header on top and its columns lined up, as less `-F` prints a short
file. A web page whose lines and tables all fit is printed as few draws it,
its tables framed, and with `--article` its article alone; so is a markdown
file, or its source with `--markdown-opens=source`. A short one still being
read is waited for, a long one paged at once; a compressed file is printed as
the file it holds would be, once all of it has come. Piped output is printed
once it has ended, or paged once it outgrows the screen. Several files, a
picture, a web page or markdown file with pictures and a page piped in are
always paged.

**`-X`** (`--no-init`): when you quit, few prints the page you were reading,
links and all, so it stays on the terminal (a picture's place stays blank).
With `--preset less`, `-X` pages on the main screen, as less does, and the
last page stays as it was, picture and all.

**`-F -X` together** (git's `LESS=FRX`): piped output is printed as it
arrives, as less prints it, and paged once it outgrows the screen; when you
quit, the last page follows the printed lines without repeating any. A man
page, a table, text in another encoding than UTF-8 or a compressed file waits
until all of it has come, and output that may still turn out to be a picture
waits until few can tell. With `--preset less`, few prints nothing before
it pages, as less does.

**Cat mode:** when few's own output is not a terminal (`few notes.txt |
grep todo`), it copies its input through byte for byte, as less does; a
compressed file is copied unpacked, as zcat does. A file it can't open, or can
read only in part, is named on stderr as `few: NAME: REASON`; one read only
in part makes few exit with status 1.

## Formats

few looks at what a file holds to decide how to show it, and at its name
where that helps.

### Text

- Plain text: As it is. Control characters show as `^A`, and bytes that are no
  text as `<E9>`, in reverse video, as in less
- Text in other encodings: As its text: Cyrillic, Japanese, Chinese, Korean,
  UTF-16 and more (see [Text in other encodings](#text-in-other-encodings))
- Source code: Highlighted, in 191 languages, known by the file's name or its
  first line (`#!/usr/bin/env python3`)
- Markdown: Laid out as on GitHub, its source a key away (see
  [Markdown](#markdown))
- Coloured output of other programs: In its colours (git, grep, ls,
  journalctl, …)
- Man pages: Bold and underlined words as the page has them; headings, options
  and references coloured
- CSV and TSV: As a table: the header pinned on top, the columns lined up

### Text in other encodings

few reads UTF-8, UTF-16, the Windows code pages, ISO 8859, KOI8-R, KOI8-U,
Shift_JIS, EUC-JP, ISO-2022-JP, GBK, GB18030, Big5 and EUC-KR, and the Mac
encodings when you name them.

Text in any of them shows as its text. few tells the encoding from the start
of the file: a byte-order mark, text that reads as UTF-8, or else a guess from
what the bytes look like. A file that grows is told again once there is more
of it to go by. The Mac encodings are never guessed (they look like the
Windows ones), and when a guess is wrong, or a file starts in plain English
and changes much later, name the encoding: `--encoding windows-1251`,
`--encoding shift_jis`, `--encoding x-mac-cyrillic` (any name a web browser
knows works).

The status line names the encoding after the file's name when it isn't UTF-8
(`notes.txt · windows-1251`), and `=` says which it is and whether it was
guessed. A search finds the text, a huge file opens at once and jumps anywhere
as a UTF-8 one does, code is highlighted, man pages and coloured output keep
their looks, CSV files are tables (UTF-16 ones show as text) and markdown is
laid out. Piped in, text is told again once more of it has come. `-F` prints
text that fits as its text; cat mode copies the bytes as they are. Web pages,
books and PDFs say their own encoding.

### Syntax highlighting

Source code, and markdown as written, are highlighted with nothing to set up.
The default colours, `ansi`, are your terminal's own 16, so they follow your
terminal's theme; `--syntax-theme NAME` picks a full-colour theme instead
(`few --list-syntax-themes` lists them). `-l LANG` shows a file as that
language, for a file whose name says nothing (`few -l json response`; `few
--list-languages` lists them), and `--format text` turns highlighting off.
Names ignore case, and `=` shows the language.

few colours the file in the background while you read. After a jump far into
a big file, lines may show guessed colours until that colouring gets there,
and far into a very large file each line is coloured on its own. Lines slow to
colour (long lines of YAML data, say) show plain at first and are coloured
right after; very long lines stay plain. If highlighting stops, few says
why, and `=` says, for example, `Rust (stopped)`.

### Colours from other programs

Output coloured for a terminal (`git log -p`, `git diff`, `grep
--color=always`, journalctl, …) shows in its colours, from a file or piped in.
A search finds the text, never the codes, a link the program wrote (`ls
--hyperlink`) stays a link (see [Links](#links)), and a colour stays on across
the end of a line, as in a terminal (less `-R` starts each line without one).
`=` says `ANSI colours` on its `Format` row.

Many programs drop their colours when they write to a pipe. git keeps them
when few is its pager; otherwise ask for them: `--color=always` for git, GNU
`ls` and `grep`, or `CLICOLOR_FORCE=1 ls -G` on macOS. `-r` shows the codes
themselves (`^[[33m`), `-R` is accepted, and `--format ansi` shows any file as
coloured text.

### Man pages

`MANPAGER=few man ls` (or just `PAGER=few`) shows a man page with its bold
and underlined words, and colours its headings, options and references such as
`ls(1)` in the syntax theme (a colour the page sets wins). A search finds the
words. As in less, `LESS_TERMCAP_md` and `LESS_TERMCAP_us` set how bold and
underlined words look (`export LESS_TERMCAP_md=$'\e[1;31m'` for bold red), as
fish plugins such as fish-colored-man do. `]` and `[` go to the next and
previous section (NAME, SYNOPSIS, DESCRIPTION and so on, and their
subsections) and `c` lists them, while the page is still coming from `man`
too. `--format man` shows any file as a man page, and `--format text` shows a
page as plain text.

### Tables

A CSV or TSV file opens as a table, known by its name (`.csv`, `.tsv`, `.tab`)
or, when its name says nothing, by its rows. Comma-separated text without a
`.csv` name has to have at least three columns to count, so logs, JSON and
code with a few commas stay text; `--format csv` shows anything as a table.
The row that names the columns stays pinned on top as you scroll, in bold with
a line under it.

Each column is as wide as its cells need, up to a share of the window's width
(`--table-column-width`, 40% by default); a wider cell coming into view widens
its column for every row, and a column never gets narrower. Each row is as
tall as its tallest cell, up to a share of the window's height
(`--table-row-height`, 20% by default). Long cells are cut with `…`; `w` wraps
them within their columns, and pressed again cuts them (`-` then `S` does the
same, also in `--preset less`); text files keep their own wrapping. Columns of
numbers line up on the right.

Once a row on screen takes more than one line, a faint dotted line runs
between the rows, so each row stands apart; a table whose rows all take one
line looks as it did. An empty cell shows a faint dot, and a cell that only
says its value is missing (`NULL`, `NA`, `N/A`, `-` and the like) is dimmed.
Numbers take the colour your syntax theme gives numbers, and dates, times,
`true` and `false` the one it gives constants; the row naming the columns
keeps its own look. `--table-stripes` puts every other row on a faint
background, a shade of the terminal's own: few asks the terminal for its
colours, and a terminal that doesn't tell them gets no stripes.

Web addresses and the names of files in a cell are links you can click, as in
text (see [Links](#links)), the header's too. A link never runs from one cell
into the next, and a cell cut with `…` still leads to the whole address.

`Left` and `Right` (`h` and `l` in the default preset) move a whole column at
a time, whether long cells are cut or wrapped, so the column on the left
always shows whole; a number before the key moves that many columns. The edges
fade where more columns go on.

The status row counts the rows (`rows 1–40/5000`), `-N` numbers them, a search
finds the text in the cells and scrolls to the column it is in, and `=` tells
the separator, the number of columns and whether there is a header.
`--csv-separator` and `--csv-header` say what few can't tell from the file,
`--format csv` shows any file as a table, and `--format text` shows a table's
file as its text.

`v` (`s` in the less preset) shows the file's text instead, keeping the row
you're on: the text starts at that row's line, its columns coloured by the
separator between them, and `v` again brings the table back at the row the
text then has on top. Each keeps its own marks. `e` opens your editor at the
line of the row on top.

Following (`F`) and reloading work on a table as on any file: rows added at
its end come in, the columns keeping their widths, and a file written anew
shows as the table it is now. A table piped in shows as one once few sees
that it is one, and has no text view to switch to.

### Pictures

A picture file shows as the picture itself in terminals that draw pictures
(see [Terminals](#terminals)), whatever it is called, unless the list says it
needs its name:

- PNG, APNG: An animated PNG moves (see [Animated
  pictures](#animated-pictures))
- JPEG: Turned the way the camera recorded
- GIF, WebP: An animated one moves
- BMP, QOI, farbfeld
- ICO: Its largest picture
- TIFF: Its first page
- PNM: PBM, PGM, PPM and PAM
- OpenEXR, Radiance HDR: Brighter than white shows as white
- TGA: Needs its `.tga` name
- DDS: The DXT1, DXT3 and DXT5 kinds
- SVG, SVGZ: Sharp at any size, its text in your system's fonts; nothing
  outside the file is loaded; an SVGZ needs its `.svgz` name
- AVIF: With transparency, turned as the file says; an animated one shows a
  still picture; a picture stored in tiles can't be shown
- JPEG XL: Lossy or lossless, with transparency; an animated one shows its
  first frame; CMYK can't be shown
- JPEG 2000: JP2, JPX, JPM and bare codestreams, with transparency and
  palettes; some colour spaces, CMYK among them, can't be shown
- PSD, PSB: The merged picture Photoshop saves with "maximize compatibility",
  without layers
- PCX
- XPM: XPM 3 and XPM2
- XBM: Black on a transparent background; needs its `.xbm` name
- Camera RAW: DNG, CR2, NEF, ARW, ORF, RW2, RAF, PEF, SRW: The largest JPEG
  preview the camera stored (`NEF preview` on the status row), else its
  thumbnail; never the sensor's own data
- HEIC: iPhone and Mac photos, with transparency, cut and turned as the file
  says. On macOS by default, elsewhere with `--features heic` (see
  [Install](#install))

Pictures show at the size a browser would show them, shrunk to the window's
width, so a tall one scrolls like text. On a high-resolution display a
picture's pixels count as points, as in a browser; if few gets the scale
wrong, `--image-scale 1`, `2` or `3` sets it. The status row gives the format,
the size and how the picture is drawn, and `=` shows the same:

```
photo.jpg   JPEG · 4032×3024 px · kitty   100% ──── +/- zoom · ? help · q quit
```

Very large pictures are shown smaller or refused ("too large to show"), and a
damaged file says what is wrong. A picture that takes too long to draw says
so, and few does not try it again at that size or larger. An SVG that would
take too long to draw (many large shapes, blurs, shadows and the like), or
more memory than a picture may take, is refused before it is drawn. `--format
text` shows a picture file's bytes as text, and `-F` never prints a picture.

#### Preview and source

An SVG shows as its preview, the picture it draws, and `v` (`s` in the less
preset) shows its source instead, highlighted as XML; `v` again brings the
preview back. Each keeps its own place and its own marks: the preview its zoom
and where it was scrolled to, the source its line. A search looks through the
one shown. The keys line says what `v` shows, in the preview and in the
source:

```
                           + zoom in · - zoom out · v source · ? help · q quit
                        / find · e edit · w wrap · v preview · ? help · q quit
```

If the file changed while one showed, the other is read again when you switch
to it, keeping its place, as when you go back to another file. If the file is
no longer an SVG, it shows as what it is now. An SVG piped in, a compressed
SVGZ and any other file say `This file has no other view`, and their help
leaves the key out.

#### Zoom

`+` zooms a picture in and `-` zooms it out, in the steps a browser takes,
from 10% to 800%, where 100% is the size a browser shows the picture at. `0`
goes back to the size it opened at, which sits among the steps where its size
falls. A number before the key takes that many steps (`3+`). The status line
shows the zoom while it isn't the starting size, and `=` shows it always
(`42%`, or `150% (0: back to 42%)` when zoomed):

```
photo.jpg   JPEG · 4032×3024 px · 150% · kitty   35% ──────────
```

Each zoom draws the picture again in the background. In kitty and Ghostty the
picture changes size at once, a little soft, and sharpens a moment later, once
the new size is drawn. Elsewhere, and for an animated picture or one too large
or too thin for that, the old size stays on screen until the new size takes
its place. Zooming is quick in every terminal: while its file shows, a picture
is read once and each zoom only draws it at its new size (a very large one is
read again each time). Pressing a key several times quickly draws only the
last size. When a size can't be drawn, the old one stays and few says why
(`Can't zoom to 400%: …`); a picture that already changed size stays as it is,
soft, and few says why (`Can't draw a sharper picture at 400%: …`), until
you leave it: back, it shows at the last size that was drawn. An animated
picture plays at its new size wherever it played before; in WezTerm and iTerm2
before 3.7 only while all of it fits in the window.

Zooming keeps the middle of what shows where it is. A picture wider than the
window scrolls sideways with `Left` and `Right` (`h` and `l` in the default
preset, or `Alt+(` and `Alt+)`), whether long lines are cut or not, in small
steps that go as far as a step up or down; a taller one scrolls up and down as
text does.

`-` always takes back a `+`. Below the size it opened at, a picture can't be
made smaller than one character cell, and it can't be made larger than few
can draw it: few says `Can't zoom out further` or `Can't zoom in further`.
In kitty, Ghostty and the other terminals that keep pictures the way kitty
does, a picture or a document's pages zoom in as far as the terminal has room
for them, then few says it can't zoom in further. If a resize leaves no room
for one, its place says so, and `-` or `0` brings it back. A picture or page
the terminal refuses all the same says so in its place.
Each file keeps its own zoom, and reloading a file keeps it when the picture
is the same size. An SVG is drawn from its vectors at every size, sharp. Other
pictures are enlarged by the terminal itself in kitty, Ghostty, iTerm2 and
WezTerm, and by few for sixel, keeping each pixel a square when it is
enlarged far.

### Animated pictures

Animated GIF, WebP and PNG pictures play where the terminal can play them (see
[Terminals](#terminals)), at their own pace and as many times as a browser
plays them; elsewhere they show their first frame. The status row counts the
frames (`12 frames`). A long or large animation stays still, and the status
row says `shown still`. `--no-animation` shows the first frame everywhere.

### PDFs

A PDF shows its pages, drawn one under another with a blank row between them,
as wide as the window less a margin each side (`--page-margin-rows` and
`--page-margin-cols` set the margins). A PDF of any size opens at once: while
a very large one's pages are being listed, its page area stays blank and the
status row says it is opening. Each page is drawn as it comes into view; one
that can't be drawn says why in its place. `v` (`s` in the less preset) shows
the text read from the pages instead: its headings marked by level (taken from
the PDF's bookmarks, or from text set larger than the rest; a bookmark whose
title the page doesn't say shows where it leads), its paragraphs wrapped
between words with a blank line between them, its lists with their bullets and
numbers before their text, its code lines with their spacing (and their
numbers, where the PDF numbers them) in the colour your syntax theme gives
code, words set in bold or italic shown so, and its web links clickable;
headers, footers and page numbers repeated from page to page (a word
processor's `Page 3 of 10` too) show dimmed, where they are on the page. Each
page sits under a `── page N ──` rule (in the PDF's own numbering where it has
one, `── page iv ──`) set apart by an empty line either side, and the text
shows from the line at the height of the page you were reading; `v` again goes
back to the pages, at that line's height, and back to the text without moving
keeps the line you were on. A scanned PDF has no text, and `v` says so. Where
the terminal can't draw pictures, a PDF opens in its text, piped in too.

`+` and `-` zoom all the pages at once, as they zoom a picture, and `0` goes
back to their fit; the page in the middle of the screen sets the steps and
stays in the middle. In kitty and Ghostty the pages change size at once and
sharpen together a moment later; elsewhere, and when a page the new size shows
isn't drawn yet or is too large or too thin for that, the pages on screen stay
until the pages at the new size are drawn. A page that can't be drawn that
large says so in its place, and pages wider than the window scroll sideways
together while narrower ones stay centred. A scanned page you have zoomed once
is read in full, so its later zooms are quick. The status row and `=` say the
zoom.

`/` searches the pages through their text, from the height of the page on
screen: a hit lands at its height on its page, and its words are drawn
inverted on the page until `Alt+u` clears the search's highlight; on a zoomed
page, a hit off to the side scrolls into view. In the text view, search works
as in any text. A scanned PDF has no text to search, and `/` says so.

A PDF rewritten while it shows, as by a LaTeX run, is read again at the next
key, at the same page and zoom (its fit when its pages changed size); a very
large one keeps showing as it was until it is read. One still being written
keeps showing as it was, and few says once that it can't read the new one
yet. Writing the file never changes the pages on screen, except for a very
large PDF on a disk that can't copy it at once; `=` says when that is so.

The status row counts pages (`page 3–4/120`) in both views, `=` tells the
PDF's version, title, author and number of pages, and `e` opens the file in
your editor. A PDF piped in shows once all of it came. A PDF few can't read,
such as one locked with a password, goes through `LESSOPEN` when it is set
(lesspipe turns it into text), and otherwise few says why. `--format text`
shows a PDF's bytes as text, and `-F` never prints one.

### DjVu files

A DjVu file, as scanned books and papers often come, opens as its pages, as a
PDF does: drawn one under another as they come into view, zoomed together with
`+`, `-` and `0`, and a large one opening at once. One kept as many files, a
page each, opens from the file that lists them. `v` (`s` in the less preset)
shows the text hidden behind the scan, page by page under its `── page N ──`
rule, its paragraphs wrapped between words and the chapters its outline names
marked as headings; `v` again goes back to the pages at the height you were
reading. `/` searches that text, and in the pages view a hit's words are drawn
inverted on its page. `]`, `[` and `c` go through the file's outline. A scan
with no hidden text says so when you press `v` or `/`. Where the terminal
can't draw pictures, a DjVu opens in its text.

The status row counts pages, `=` tells the file's title, author and number of
pages, and `e` opens it in your editor. A DjVu piped in shows once all of it
came. One that few can't read, such as one cut short, goes through `LESSOPEN`
when it is set, and otherwise few says why. `-F` never prints one.

### Books

An EPUB book (EPUB 2 or 3) opens as one text, from its cover to its last part.
The cover fills the first screen, centred, and while it shows it zooms with
`+`, `-` and `0` as a picture does; the title and authors follow, then each
part of the book under a rule named by the book's contents (`── Chapter I.
Into the Woods ──`), or a plain rule where the contents don't name it. Parts
are read as you come near them, so a long book opens at once. Headings, lists
and quotes are laid out as in a web page, pictures drawn where they stand,
tables framed, and footnotes gathered at the end of their chapter, each marked
as in the text (`[1]`).

`]`, `[` and `c` go through the book's contents, a search goes through the
whole book, and the status line counts parts (`part 3–4/12`; a book of one
part names none). `=` tells the book's title, authors, language, publisher,
series and number of parts, and the terminal's title is the book's. A book
piped in shows once all of it came. A book a store locked (DRM) isn't shown:
it goes through `LESSOPEN` when that is set, and otherwise few says why. A
book laid out page by page (a fixed layout) opens as a comic when its pages
are pictures, and as its text otherwise. A book has no editor to open (`e`
says so), and `-F` never prints one. A book written anew on disk opens again
at the line you were reading.

An FB2 book (FictionBook, zipped too as `.fb2.zip` or `.fbz`) opens the same
way: its cover, title and authors, then each chapter under a rule with its
title, and its notes as a part of their own at the end. Poems keep their
lines: each verse on a line of its own, a long one going on a little further
in. One that doesn't say how its text is written, and isn't UTF-8, is read as
Russian books mostly are (Windows Cyrillic). A damaged one goes through
`LESSOPEN` as a locked EPUB does.

A MOBI or AZW3 book (Kindle's) opens the same way too: its cover, title and
authors, then each part under its rule, the book's contents on `c`. `=` says
`MOBI` or `AZW3` by the text few reads; a file that holds both is read as
AZW3, the newer. One a store locked (DRM) goes through `LESSOPEN` as a locked
EPUB does. An AZW3 laid out page by page (a fixed layout) opens as a comic
when its pages are pictures, as Kindle comics are, and as its text otherwise.

### Comics

A comic book or manga (CBZ, CB7 or CBT: a zip, 7z or tar of pictures) opens as
its pages, two at a time side by side as the book is printed: the cover alone,
then the pages in pairs, each spread whole on one screen, and `Space` turns to
the next spread (`50%` and `0` land on a spread whole too). A double-page
scan, a long strip and the pages its `ComicInfo.xml` marks as covers or double
pages stand alone; a strip taller than the screen, as webtoons are drawn,
fills the width and `Space` reads it a screen at a time before turning to the
next. Manga that says so reads right to left, the earlier page on the right;
`o` flips the way the pages read, and the way you chose stays when the file is
reloaded. A comic opens at once however large: its pages are read as you come
to them, and one packed as a single 7z block is unpacked only as far as you
read. A page that can't be shown says why in its half of the spread. `+`, `-`
and `0` zoom the pages as a PDF's.

The status row counts pages (`page 2–3/24`), `=` tells the title, series,
writers and language its `ComicInfo.xml` gives, its bookmarks (or else its
folders) are its contents for `]`, `[` and `c`, and the terminal's title is
its own. An EPUB laid out page by page whose pages are all pictures, as comic
converters and Japanese publishers make them, opens the same way, its pages
paired as the book says they sit; so does such an AZW3, its pages paired by
their shapes and read right to left when it says so. A plain `.zip`, `.7z` or
`.tar` of pictures opens as a comic with `--format comic`. A comic piped in
shows once all of it came (named, as a `.cbz.gz` unpacks, or with `--format
comic`). A `.cbr` packed with RAR goes through `LESSOPEN` when it is set, and
otherwise few says it can't read RAR. A comic has no editor to open, and
`-F` never prints one.

### Web pages

An HTML or XHTML page shows as a page: headings marked with `#`, paragraphs
wrapped between words, lists with their bullets and numbers, quotes with a bar
beside them, code highlighted, tables framed, and pictures drawn among the
lines where the terminal draws pictures (elsewhere each says what it shows in
a line of its own, or why it can't be shown). Its links are links, and a page
a browser saved shows the pictures saved beside it. It opens where its main
content starts, with what comes before it a key away (`g`). A page of any size
opens at once: while a very large one is read, its text area stays blank and
the status row says it is opening. One too large to show as a page shows its
source instead, and few says so.

Tables are fitted to the window, their long cells wrapped; `w` shows them at
their widest instead, each line of a cell whole, and `Left` and `Right` scroll
the tables on screen a column at a time, through a column wider than the
window half a screen at a time, as far as the table's right edge. A search
scrolls a table to the column it finds, and in a column wider than the window
to the match itself.

`v` (`s` in the less preset) shows the page's source, highlighted, from the
line you were reading, and `v` again goes back to the page there; `e` opens
your editor at that line. `a` shows the page's article alone, as a browser's
reader view finds it, its menus, sidebars, banners and footers left out and
its title on top; `a` again shows the full page, each where you left it. A
page with no article to find says so and stays as it is. `--article`
(`article = true` in `few.toml`) opens pages as their article. A page
rewritten while it shows is read again at the next key, at the same place. A
page piped in, or compressed (`page.html.gz`), shows once all of it has come,
with `v` for its source and `a` for its article too.

Not yet: a page's styles (CSS), MHTML archives, and following its links inside
few.

### Markdown

A markdown file (`README.md`, `notes.markdown`) shows laid out as GitHub shows
it: headings marked with `#`, paragraphs wrapped between words, lists with
their bullets and numbers, task lists with `[x]` and `[ ]` in place of the
bullets, quotes with a bar beside them, GitHub's notes and warnings (`>
[!NOTE]`, `> [!WARNING]`) as quotes labelled in colour, code highlighted,
tables framed, footnotes numbered with their notes at the end, and `:tada:` as
🎉. Pictures beside the file are drawn among the lines where the terminal draws
pictures, as in a web page. Front matter, the settings some sites put at the
top in YAML or TOML, shows as a table with its keys across the top, as on
GitHub (empty, it shows nothing; too large for a table, as its text). Math
shows as its formula in the code look (a formula on lines of its own
highlighted as LaTeX), and diagrams such as mermaid as their code. Links are
links, and web addresses in the text become links as GitHub makes them, unless
`--no-links`; few doesn't follow links itself.

`v` (`s` in the less preset) shows the file as written, highlighted, from the
line you were reading, and `v` again goes back to the preview there; `e` opens
your editor at that line. A file rewritten while it shows is read again at the
next key, at the same place. `--markdown-opens=source` (`markdown-opens =
"source"` in `few.toml`) opens markdown files as written, with `v` for the
preview. A file too large to show as a preview shows as written instead, and
few says so, again at each `v`. `-l markdown` and `--format text` show
markdown as written, with no preview, and `--format markdown` shows any file
as markdown laid out. A compressed markdown file (`notes.md.gz`) is laid out
once all of it has come; with `--markdown-opens=source` it shows as written as
it comes, its preview a `v` away once all of it has come.

### Compressed files

A file compressed with gzip, bzip2, xz, lzma, zstd or lz4 opens as what it
holds, with nothing to set up: `few notes.md.gz` shows markdown laid out,
`few sales.csv.zst` a table and `few photo.png.xz` a picture. Its name
without the last suffix tells what it holds, as a file's name does. Output
piped in that comes compressed (`curl -s URL | few`, `few < app.log.gz`)
is unpacked as it arrives, and goes by what it holds.

A compressed file of any size shows its first screen at once: few unpacks
only a little past what you read, and `G` or a search unpacks on as far as it
needs. When you name several, only the one you are reading is unpacked: coming
back to one unpacks it again, as you left it, at the same line, with its
marks, zoom and columns (a mark further on is unpacked up to when you go to
it). `=` says how it was compressed and how large the compressed file is, and
`e` says it can't edit a compressed file. When the data is damaged or cut
short, few keeps what it unpacked and says why; anything after the end that
is not more compressed data is left out, as gzip leaves it. A compressed file
that changes on disk, or that you reload with `r`, is unpacked again from its
start, at the same line, and one that changed while you read another says so
when you come back.

An SVGZ is a picture of its own. A compressed archive (a `.tar.gz`) goes
through `LESSOPEN` when it is set, as any archive does; otherwise few shows
what it holds as it is.

### LESSOPEN

If `LESSOPEN` names an input preprocessor (lesspipe sets one up), few runs
it for files it doesn't show itself, such as archives and office files, and
for folders (lesspipe lists them), and shows what it prints under the file's
name; `=` says `LESSOPEN output`, and `e` edits the file itself. Its own
pictures, tables, highlighting, man pages and colours stay as they are: those
files never go through the preprocessor. A slow preprocessor's first lines
show as soon as it prints them, and `LESSCLOSE` runs when you quit. When you
name several files, each goes through the preprocessor when you first come to
it; until it answers you see the file as it is, and the bottom row says
`Running LESSOPEN…`. When the file changes on disk, or you press `r`, few
runs the preprocessor again and shows what it prints now, at the same line;
you can keep reading meanwhile. The conversion it replaces is cleaned up at
once: whatever still runs for it is stopped, and `LESSCLOSE` runs for it. A
file the preprocessor leaves as it is behaves as any file: lines added at its
end come in quietly.

When few's output is not a terminal (`few report.docx | grep todo`), it
copies what the preprocessor prints. Standard input goes through it only when
`LESSOPEN` asks for that with a `-`, as in less (`|-lesspipe %s`); a file
redirected in (`few < report.docx`) goes through it only when few wouldn't
show it itself.

If the preprocessor fails, few shows the file as it is and says why. `-L`
(`--no-lessopen`, or `lessopen = false` in `few.toml`) turns it off, and so
does setting `LESSSECURE`.

## Links

Web addresses in any text (`https://`, `http://`, `ftp://`, `mailto:` and
`www.` addresses) are underlined in blue, and Cmd+click (macOS) or Ctrl+click
opens them in terminals that support hyperlinks.

So are the names of files that exist: absolute paths, paths starting with
`./`, `../` or `~/`, and other paths with a `/` or a file extension, with the
`:LINE` or `:LINE:COLUMN` after them; the files compiler errors and backtraces
name (`src/main.rs:10:5`, `File "x.py", line 12`, `at x.js:12:5`,
`(Foo.java:42)`, `x.go:12`, `x.c(12)`); and `file:` URLs naming this machine.
A name becomes a link once few has found the file, next to the file you are
reading or in the folder few started in (for piped text, only there); a
folder is no link. A click opens the file the way your terminal opens files.
When `VISUAL` or `EDITOR` (the editor `e` opens) names VS Code, VS Code
Insiders, VSCodium, Cursor, Zed, TextMate or MacVim, a name with a line
number opens that editor at the line, and at the column when there is one.
Over SSH, VS Code and its kin open the file on the machine few runs on, by
that machine's name, so your own machine has to reach it by that name (an
ssh alias or Tailscale does). With Zed, TextMate and MacVim over SSH, and
with any other editor, a click works as before.
A name whose file turns up later becomes a link when you come back to few from
the editor (`e`) or the shell (`Ctrl+Z`), or reload the file with `r`. A
`file:` URL naming another machine is a link as written, without looking for
the file.

Links that programs put in their output keep their colours, get an underline
and stay clickable. `--no-links` (or `links = false` in the config file)
leaves addresses and file names as plain text; links from programs stay links.

## Terminals

few draws a picture in one of three ways, whichever the terminal knows:

- kitty: kitty's graphics protocol. Animated pictures: Play
- Ghostty: kitty's graphics protocol. Animated pictures: Play in builds after
  1.3.1; earlier ones show the first frame
- Rex (built on libghostty): kitty's graphics protocol. Animated pictures:
  Play
- iTerm2 3.7 or later: kitty's graphics protocol. Animated pictures: First
  frame (they play with `--images iterm2`)
- Other terminals that say they speak kitty's graphics protocol: kitty's
  graphics protocol. Animated pictures: Play
- WezTerm: iTerm2's inline images. Animated pictures: Play
- iTerm2 before 3.7: sixel when it says it draws sixel; with `--images
  iterm2`, its inline images. Animated pictures: Play with `--images iterm2`
  (a GIF; an APNG or a WebP as macOS decodes it)
- foot: sixel. Animated pictures: First frame
- xterm, started as a VT340: sixel. Animated pictures: First frame
- Konsole: sixel. Animated pictures: First frame
- zellij: sixel, when the terminal it runs in draws sixel. Animated pictures:
  First frame
- Other terminals that say they draw sixel: sixel. Animated pictures: First
  frame
- tmux: kitty's protocol, in kitty, Ghostty or iTerm2 3.7 or later, with
  passthrough on (see [tmux](#tmux))
- Apple Terminal and others: Nothing: the picture's place says what it is

With kitty's protocol a picture scrolls and glides like text. On your own
machine, kitty and Ghostty get pictures faster: few leaves each one in a
file for the terminal to read, instead of sending it through the terminal, and
the terminal deletes the file once read. few first checks that the terminal
can read such a file, and never leaves one behind; over SSH, and where the
terminal can't, pictures go through the terminal. Inline images and sixel are
drawn on top of the screen, so moves through a picture land at once instead of
gliding; sixel shows at most 256 colours, dithered so a smooth sky shows no
bands. Where a picture can't be drawn, its place says `This terminal can't
show images.` with its name, format and size, on one screen with nothing to
scroll.

few asks the terminal what it can draw when the first picture shows, and
goes by what it answers, not by what it is called; the picture's place stays
blank for a moment until it answers. Only Konsole, zellij and WezTerm, which
say they speak kitty's protocol but don't draw few's pictures with it, are
told by name. `--images kitty`, `iterm2` or `sixel` chooses without asking,
and `--images off` never draws a picture.

iTerm2 may ask "Allow Terminal-Initiated Display?" when few draws a picture:
choose Yes and tick "remember my choice".

### tmux

Inside tmux, pictures show only with kitty's protocol, so in tmux running in
kitty, Ghostty or iTerm2 3.7 or later, and only with these lines in
`~/.tmux.conf` (with your terminal's own `TERM`):

```
set -g allow-passthrough on
set -as terminal-features ',xterm-ghostty:RGB,xterm-kitty:RGB'
```

Without passthrough the note says `This terminal can't show images (in tmux:
set allow-passthrough on).` Older iTerm2, WezTerm and sixel terminals can't
show pictures inside tmux.

### zellij and SSH

zellij draws sixel when the terminal it runs in does; inside Ghostty or kitty,
pictures don't show in it. Over SSH, the terminal is asked as at home; the
display's scale is guessed (`--image-scale` sets it), and glides are kept
short.

### Sixel

few needs the terminal to tell its cell size in pixels, as most do;
otherwise the picture's place says so. A sixel picture never reaches the
window's bottom row (with `--no-status-line` that row stays blank under it)
and may lose a few pixels at its bottom edge; a box opened over it may leave
thin seams until it closes. xterm draws sixel only when started as a VT340,
best with more colours and a larger size than its defaults:

```sh
xterm -ti vt340 -xrm 'XTerm*numColorRegisters: 256' \
  -xrm 'XTerm*maxGraphicSize: 4096x4096'
```

## Options

Run `few --help` for the same list. Most of them are also settings in
[`few.toml`](#configuration).

The help also lists the formats few reads, and whether this build can decode
HEIC (HEVC) pictures. The help and few's own messages are coloured when they
go to a terminal; set `NO_COLOR` to turn that off. Piped or redirected, they
are plain text.

### Reading

- `-F`, `--quit-if-one-screen`: Print what fits on one screen and exit (see
  [Printing instead of paging](#printing-instead-of-paging))
- `-X`, `--no-init`: Leave the last screen on the terminal at exit
- `-S`, `--chop-long-lines`: Cut long lines instead of wrapping them
- `--wordwrap`: Wrap long lines between words
- `-N`, `--LINE-NUMBERS`, `--number`: Show line numbers
- `-x N`, `--tabs N`: Tab stops every N columns (default 8)
- `--match-shift=N`: Where a search match lands when long lines are cut: N
  columns from the left, or `.N` a fraction of the width (`.5` is half);
  default `.33`
- `-i`, `--ignore-case`: Ignore case unless the pattern has capitals
- `-I`, `--IGNORE-CASE`: Always ignore case
- `-K`, `--quit-on-intr`: `Ctrl+C` quits, also with `--preset less`
- `-p PATTERN`: Start at the first match of PATTERN
- `--preset default|less`: The keys and looks of few, or of less
- `-L`, `--no-lessopen`: Don't run the `LESSOPEN` preprocessor (see
  [LESSOPEN](#lessopen))
- `--encoding NAME`: Text's encoding: `auto` (the default) tells it from the
  text, or a name such as `windows-1251` or `shift_jis` (see [Text in other
  encodings](#text-in-other-encodings))
- `--article`: Show a web page as its article alone (see [Web
  pages](#web-pages))
- `--markdown-opens=preview|source`: Open markdown files laid out (the
  default) or as written (see [Markdown](#markdown))

### Highlighting and colours

- `-l LANG`, `--language LANG`: Show every file as the language LANG
- `--syntax-theme NAME`: Colour theme for highlighting and man pages (default
  `ansi`, your terminal's colours)
- `--format
  text|syntax|ansi|man|csv|pdf|djvu|comic|html|markdown|epub|fb2|mobi`: `text`
  shows every file as plain text; `syntax` (the default) highlights code,
  shows other programs' colours, tables, pictures, PDFs, DjVu files, books,
  comics, web pages and markdown laid out; `ansi`, `man`, `csv`, `pdf`,
  `djvu`, `comic`, `html`, `markdown`, `epub`, `fb2` and `mobi` show every
  file as coloured text, as a man page, as a table, as a PDF's, a DjVu's or a
  comic's pages (any zip, 7z or tar of pictures, for `comic`), as a web page,
  as markdown laid out or as a book
- `-r`, `--raw-control-chars`: Show other programs' colour codes and a man
  page's backspaces as codes (`^[[33m`, `N^HN`)
- `-R`, `--RAW-CONTROL-CHARS`: Show the colours, the default (undoes an `-r`
  before it)
- `--list-languages`: List the languages for `-l` and exit
- `--list-syntax-themes`: List the themes for `--syntax-theme` and exit

### Looks and terminal

- `--no-animation`: Move at once, without gliding; animated pictures show
  their first frame
- `--no-mouse`: Leave the mouse wheel to the terminal
- `--no-hints`: No keys at the bottom of the screen
- `--no-progress`: No progress bar in the terminal's window
- `--no-title`: Leave the terminal's title alone
- `--no-edge-fade`: No fading where the text goes on
- `--no-status-line`: No status line or keys line: the text fills the window
- `--no-keys-line`, `--keys-line`: One bottom row, the keys at the right of
  the status line (as in the less preset), or the keys line under the status
  line (also in the less preset)
- `--no-links`: Leave web addresses and file names as plain text; links from
  other programs stay links (see [Links](#links))
- `--scrollbar`: Show a scrollbar for long files
- `--images auto|kitty|iterm2|sixel|off`: How to show pictures: `auto` (the
  default) finds out what the terminal can do, `kitty`, `iterm2` and `sixel`
  draw that way without asking, `off` never shows them (see
  [Terminals](#terminals))
- `--image-scale auto|1|2|3`: How many screen pixels one picture pixel takes;
  `auto` (the default) asks the display, or guesses
- `--csv-separator auto|tab|CHAR`: For tables: the character between fields;
  `auto` (the default) finds it, or give `tab` or one character such as `;`
  (not a quote)
- `--csv-header auto|yes|no`: For tables: whether the first row names the
  columns; `auto` (the default) decides from the rows
- `--table-column-width N`: For tables: the widest a column grows, as a
  percentage of the width, 1 to 100 (default 40)
- `--table-row-height N`: For tables: the tallest a row grows, as a percentage
  of the height, 1 to 100 (default 20)
- `--table-stripes`: For tables: every other row on a faint background, a
  shade of the terminal's own
- `--page-margin-rows N`: For PDFs: the blank rows above and below each page,
  0 to 10 (default 1)
- `--page-margin-cols N`: For PDFs: the blank columns either side of each
  page, 0 to 20 (default 2)

### Other

- `--config-file`: Show where the config file is and exit
- `--generate-config-file`: Write a commented config file there and exit; asks
  before replacing one
- `-?`, `--help`: Show the help
- `-V`, `--version`: Show the version

### Start commands

| Command | Meaning |
|---|---|
| `+N` | Start at line N |
| `+/PATTERN` | Start at the first match of PATTERN |
| `+G` | Start at the end |
| `+F` | Start following the file as it grows |

Flags of `less` that few does not know are ignored, so programs that call a
pager with their own flags keep working; less's long options may be shortened
as in less (`--chop`). A long option that is neither few's nor less's is an
error. `-+X` puts a flag back to its default, so with git's `LESS=FRX`, `few
-+F` turns `-F` off again.

## Configuration

`few --generate-config-file` writes a commented file with every setting to
`~/.config/few/few.toml` on every system
(`$XDG_CONFIG_HOME/few/few.toml` when that variable holds an absolute
path), and asks before replacing one. Uncomment what you want to change; each
setting mirrors a flag, so `status-line = false` is `--no-status-line`. The
template is also in [crates/few-opts/few.example.toml]. `few
--config-file` prints the path, and `=` shows the file few read.

[crates/few-opts/few.example.toml]: crates/few-opts/few.example.toml

Settings are read in this order, and later ones win:

1. few's own defaults
2. `$LESS`: flags shared with `less`, such as git's `LESS=FRX`
3. `few.toml`: only the keys you set
4. `$FEW`: flags just for few, such as `export FEW=-N` (`set -Ux FEW
   -N` in fish)
5. the command line

A mistake in the file never stops few: it says which line and key on stderr
and on the status row, skips that setting and uses the rest. `$LESS` and
`$FEW` are read as less reads them, so the prompt `man` puts in `$LESS` does
no harm.

## Development

```sh
cargo nextest run --workspace
cargo test --doc --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo bench --workspace
```

Add `--features few/heic` to the tests and clippy to cover the HEIC decoder
used outside macOS. `few --debug-stats` draws what each frame cost over the
top row.

Every line in the repository is at most 78 characters long, and CI checks
it: `cargo fmt` keeps the code so (`rustfmt.toml`), and comments, docs and
the other files are wrapped to fit. Fixtures, `Cargo.lock` and proptest's
regression files are left as they are.

## Assisted by

Claude Opus 5.5+

## License

MIT — see [LICENSE](LICENSE).
