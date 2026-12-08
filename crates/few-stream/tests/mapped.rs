//! A file's bytes mapped read-only: what the mapping holds, from where to
//! where, and a private copy of them.

use std::fs::File;
use std::io::Read;

use few_stream::{HeldBytes, MappedFile};

#[test]
fn a_mapped_file_reads_as_written_from_its_first_byte_whatever_was_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pages.pdf");
    // Bytes that differ from their neighbours, so a slice taken from the
    // wrong place shows.
    let written: Vec<u8> =
        (0..(1 << 20) + 3).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &written).unwrap();

    let mut file = File::open(&path).unwrap();
    let mut first = [0; 100];
    file.read_exact(&mut first).unwrap();
    // SAFETY: the file is this test's own, and nothing writes to it while it
    // is mapped.
    let mapped = unsafe { MappedFile::open(file) }.unwrap();
    assert_eq!(mapped.len(), (1 << 20) + 3);
    assert!(
        mapped.bytes() == written.as_slice(),
        "the mapping differs from the file"
    );

    // A private copy of it, opened read-only: changed where it is written,
    // the mapping and the file left as they were.
    let mut copy = mapped.private_copy().unwrap();
    assert!(*copy == *written, "the copy differs from the file");
    copy[(1 << 20)..(1 << 20) + 3].copy_from_slice(b"NAV");
    assert_eq!(
        &copy[(1 << 20) - 1..],
        [written[(1 << 20) - 1], b'N', b'A', b'V']
    );
    assert!(mapped.bytes() == written.as_slice(), "the mapping changed");
    drop(copy);
    assert!(std::fs::read(&path).unwrap() == written, "the file changed");
    let held = HeldBytes::Mapped(mapped);
    assert!(
        held.private_copy()
            .is_some_and(|copy| copy.unwrap()[..] == written[..])
    );
    // Bytes in memory have no file to map again.
    assert!(HeldBytes::Memory(written.into()).private_copy().is_none());

    // An empty file maps nothing.
    let empty = dir.path().join("empty.pdf");
    std::fs::write(&empty, b"").unwrap();
    // SAFETY: as above.
    let mapped =
        unsafe { MappedFile::open(File::open(&empty).unwrap()) }.unwrap();
    assert!(mapped.is_empty());
    assert_eq!(mapped.bytes(), b"");
    assert!(mapped.private_copy().unwrap().is_empty());
}
