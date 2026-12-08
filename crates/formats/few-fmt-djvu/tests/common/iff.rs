//! A small IFF writer, for DjVu files made in the tests: chunks, forms, a
//! page's INFO and whole pages, and pages bundled.

/// A chunk `id` holding `data`, padded to an even length as IFF pads it.
pub fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

/// A `FORM` of `kind` holding `chunks`, one after another.
pub fn form(kind: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut body = kind.to_vec();
    for chunk in chunks {
        body.extend_from_slice(chunk);
    }
    chunk(b"FORM", &body)
}

/// A page's INFO chunk: `width` by `height` pixels at `dpi` dots an inch,
/// turned as `rotation` (DjVu's flags: 1 upright, 6 a quarter
/// counter-clockwise, 2 a half, 5 a quarter clockwise) says.
pub fn info(width: u16, height: u16, dpi: u16, rotation: u8) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&width.to_be_bytes());
    data.extend_from_slice(&height.to_be_bytes());
    // Version 24: minor, then major.
    data.extend_from_slice(&[24, 0]);
    data.extend_from_slice(&dpi.to_le_bytes());
    // Gamma 2.2.
    data.push(22);
    data.push(rotation);
    chunk(b"INFO", &data)
}

/// A whole one-page file: its `FORM:DJVU` holding `chunks` (an INFO first, as
/// a page has).
pub fn page(chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut file = b"AT&T".to_vec();
    file.extend(form(b"DJVU", chunks));
    file
}

/// `pages` (whole one-page files) bundled into one file, as `djvm -c` bundles
/// them.
pub fn bundled(pages: &[Vec<u8>]) -> Vec<u8> {
    let pages: Vec<&[u8]> = pages.iter().map(Vec::as_slice).collect();
    djvu_rs::djvm::merge(&pages).expect("the pages bundle")
}

/// The file `bytes` with chunk `id` holding `data` added at the end of its
/// outer form.
pub fn with_chunk(mut bytes: Vec<u8>, id: &[u8; 4], data: &[u8]) -> Vec<u8> {
    bytes.extend(chunk(id, data));
    let len = u32::try_from(bytes.len() - 12).unwrap();
    bytes[8..12].copy_from_slice(&len.to_be_bytes());
    bytes
}

/// The test fixture `hostile/name`: a payload packed as DjVu packs its
/// outlines and texts.
pub fn packed(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hostile")
        .join(name);
    std::fs::read(path).unwrap()
}

/// Where each top-level chunk of the file `bytes` lies: its id and its data's
/// range.
pub fn top_chunks(bytes: &[u8]) -> Vec<([u8; 4], std::ops::Range<usize>)> {
    let end =
        12 + u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let mut at = 16;
    let mut chunks = Vec::new();
    while at + 8 <= end.min(bytes.len()) {
        let id: [u8; 4] = bytes[at..at + 4].try_into().unwrap();
        let len =
            u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap())
                as usize;
        chunks.push((id, at + 8..at + 8 + len));
        at += 8 + len + len % 2;
    }
    chunks
}

/// A zone of a page's hidden text as DjVu codes it: its kind, its place and
/// its text's start (each coded against the zone before it, else its parent),
/// its text's length and how many zones it holds.
pub fn zone(
    kind: u8,
    place: [i16; 4],
    start: i16,
    len: u32,
    holds: u32,
) -> Vec<u8> {
    let mut out = vec![kind];
    for value in [place[0], place[1], place[2], place[3], start] {
        out.extend_from_slice(
            &((i32::from(value) + 0x8000) as u16).to_be_bytes(),
        );
    }
    out.extend_from_slice(&len.to_be_bytes()[1..]);
    out.extend_from_slice(&holds.to_be_bytes()[1..]);
    out
}

/// A page's hidden text: `text`, its version, then `zones` (each made by
/// [`zone`]).
pub fn hidden_text(text: &[u8], zones: &[Vec<u8>]) -> Vec<u8> {
    let mut out =
        u32::try_from(text.len()).unwrap().to_be_bytes()[1..].to_vec();
    out.extend_from_slice(text);
    out.push(1);
    for zone in zones {
        out.extend_from_slice(zone);
    }
    out
}
