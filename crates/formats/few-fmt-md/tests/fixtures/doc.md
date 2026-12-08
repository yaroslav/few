# Doc

A small document made for tests, shaped like a project's README. *tally* counts the words in
the files it is given and prints the counts as a table, a row for each file and the totals at
the end. It reads a file of any size in one pass, so a large log is counted as **fast** as the
disk can read it. Run `tally --help` for its options, or read the
[guide](https://example.com/tally/guide) first, which walks through a first count.

## Install

Build it from source with Cargo. The build needs a recent stable toolchain and takes about a
minute; the binary it makes needs nothing else, and can be copied to any machine of its kind.

```sh
git clone https://example.com/tally.git
cd tally
cargo build --release
```

### On other systems

1. Install a Rust toolchain, from the system's own packages or with the installer the Rust
   project offers for every system it supports.
2. Build tally as above, choosing what it prints with the features named on the command line:
   - with the default features, a table of plain text that lines up in any terminal;
   - with `--features json`, JSON that other programs read, an object for each file.
3. Put the binary in a folder on your `PATH`, so that the shell finds it by its name alone.

## Usage

Give tally the files to count, or nothing to count what comes on its standard input. Each file
is counted on its own and named in the first column; a file that can't be read is named with
the reason, and the others are counted all the same, so one missing file never hides the rest.
Folders are counted file by file when `--recursive` is given, in the order the system lists
them, and passed over with a note otherwise.

The counts are words and lines unless an option asks for one of them alone. A word is what a
reader would call one: `don't` and `well-known` count once each, and a number counts as a word
only where it stands alone. Lines are counted by their ends, so a last line without one still
counts, as every editor shows it, and a file of one long line counts as one.

Text in other encodings is read as UTF-8 where it can be, and as Latin-1 where it can't, which
keeps the counts of most old files right without asking. Bytes that are no text at all, such as
a picture or an archive given by mistake, end the count of that file with a note saying so,
and the totals leave it out, so the table never mixes words with noise.

| Option | What it does |
|---|---|
| `-w`, `--words` | Counts words: runs of letters and digits, with the apostrophes and hyphens inside them, whatever script they are written in. |
| `-l`, `--lines` | Counts lines, and with `--blank` the blank ones too, which most counts leave out because a blank line holds no words at all and so adds nothing to a word count. |
| `-q`, `--quiet` | Prints nothing but the totals, a line for the words and a line for the lines, which suits scripts that read the numbers back. |

> Counting a file that changes while it is read gives the words it held at some moment, not
> any one version of it. Count a copy when the numbers must match a version you can name, or
> stop whatever writes to the file until the count is done.

![A bar chart of the counts](https://example.com/tally/chart.png)

Each option also has a key of the same name in `tally.toml`, read from the folder tally runs
in, so a setting used every time needs no flag; see the *notes*.[^keys]

[^keys]: Every key holds the default of the flag of the same name.
