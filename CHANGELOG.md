# Changelog

## [0.1.2] - 2026-12-31

### Added

- Clicking a file name with a line number, such as `src/main.rs:12:5`,
  opens VS Code, Cursor, VSCodium, Zed, TextMate or MacVim at that line
  when `VISUAL` or `EDITOR` names it. Over SSH only VS Code and its kin
  do, opening the file on the machine few runs on; with Zed, TextMate and
  MacVim a click there opens the file as before.
- Installing with Homebrew, from its own tap:
  `brew install yaroslav/tap/few`.
- Installing with mise, from the Releases page:
  `mise use -g github:yaroslav/few`.

### Changed

- The article view of a very large or deeply nested web page takes less
  time and memory.
- SVG pictures with blurs, shadows and other filters draw many times
  faster, so they zoom in further.
- A DjVu page shown small keeps its colour background sharp where the
  file stores it at a lower resolution, and scans larger than 64
  megapixels show their text.
- Built with `--features heic`, few shows HEIC photos coded in 4:2:2 and
  4:4:4, as some cameras write them, and a tiled photo in the colours
  only its tiles describe.

### Fixed

- Zooming far into a picture or a document's pages in kitty, Ghostty and
  other kitty terminals showed a black screen; the zoom now stops where the
  terminal runs out of room, saying it can't zoom in further. A picture or
  page the terminal refuses anyway says so in its place.

## [0.1.1] - 2026-12-08

### Added

- Arch Linux packages, for x86_64 and aarch64: download the `.pkg.tar.zst`
  and install it with `sudo pacman -U`.

### Changed

- The macOS archive is for Macs with Apple silicon only; on an Intel Mac,
  build few from source.

## [0.1.0] - 2026-12-08

The first public release.

### Added

- A pager for the terminal that works as a drop-in for less: it reads
  `$LESS`, takes the flags and start commands of less, and has a preset with
  its keys. `?` shows the keys, `q` or `Esc` quits, the mouse wheel scrolls.
- Text and logs of any size, opened at once with the lines counted in the
  background; text in other encodings; output piped in, shown as it arrives.
- Source code highlighted in 191 languages, with a choice of themes; the
  colours of git and other programs; man pages coloured, their bold and
  underlined words kept.
- CSV and TSV files as tables, the header pinned and the columns lined up.
- Pictures in more than twenty formats in Ghostty, kitty, iTerm2, WezTerm
  and sixel terminals, zoomed and scrolled sideways; animated GIF, WebP and
  PNG pictures play.
- PDFs and DjVu files as their pages or as their text; EPUB, FB2, MOBI and
  AZW3 books; comics (CBZ, CB7, CBT).
- Web pages and markdown laid out, with their source a key away, and a
  page's article on its own.
- Files compressed with gzip, bzip2, xz, lzma, zstd or lz4 open as what they
  hold; a `LESSOPEN` preprocessor shows what few doesn't.
- Search, marks, headings to jump between and a box of contents; following a
  file as it grows, reloading one that changed, and opening the editor at
  the line on screen.
- Web addresses and the names of files that exist become links to click.
- `-F` prints what fits on one screen; without a terminal, few copies its
  input as cat does.
- A configuration file, `few.toml`, and a manual, `few(1)`.
- Archives for macOS and Linux, and .deb, .rpm and .apk packages that
  install on any distribution.
