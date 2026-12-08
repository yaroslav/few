//! A comic's census: each page's size told from its first bytes, beside the
//! viewer, and the pages paired anew as sizes come. It looks on and asks for
//! nothing: a page of a solid 7z block is told once the reader's asking has
//! unpacked it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use few_doc::{Notify, Progress};

use super::archives::Ready;
use super::{ComicFile, size_of};

/// How many pages' sizes are told before the pages are first paired anew:
/// then twice as many before the next time, and so on, so a comic of any
/// length is paired anew a few times, each pairing in time linear in its
/// pages.
const FIRST_PIECE: usize = 64;

/// Tells `file`'s pages' sizes in reading order from their first bytes, when
/// they have come, pairing them anew after each piece and telling `notify` of
/// the spreads made anew; then waits for news (a solid block's bytes coming,
/// a page's size told by its drawing, a block let go of and asked for again)
/// and looks again. It ends once nothing more can come (every page told,
/// nothing waited for, nothing unpacked beside the reader), or when `stop` is
/// set (whoever sets it tells the news, which wakes it).
pub(crate) fn census(
    file: &Arc<ComicFile>,
    notify: &Notify,
    stop: &AtomicBool,
) {
    notify(Progress::Started);
    let tell_remade = |all: bool| {
        if let Some(blocks) = file.rearrange(all) {
            notify(Progress::Remade { blocks });
        }
    };
    // The pages whose sizes are still to be told: by their first bytes once
    // they come, or by their drawing.
    let mut coming: Vec<u32> = (0..file.pages())
        .filter(|&p| file.told_size(p).is_none())
        .collect();
    let mut drawing: Vec<u32> = Vec::new();
    let mut piece = FIRST_PIECE;
    loop {
        let seen = file.news.seen();
        // A `ComicInfo.xml` come since: turning the way it reads makes every
        // spread anew.
        let mut all = file.take_late_info();
        let mut told = 0;
        let mut still = Vec::new();
        for &page in &coming {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let i = file.file_of(page);
            match file.archive().arrived(i) {
                Ready::Now => match size_of(file.archive(), i) {
                    Some(size) => {
                        file.tell(page, size, true);
                        told += 1;
                    }
                    None => drawing.push(page),
                },
                Ready::Unpacking => still.push(page),
                Ready::Never(_) => {}
            }
            if told >= piece {
                tell_remade(all);
                (all, told, piece) = (false, 0, piece.saturating_mul(2));
            }
        }
        coming = still;
        drawing.retain(|&page| file.told_size(page).is_none());
        tell_remade(all);
        let more = !coming.is_empty() || !drawing.is_empty() || file.awaits();
        if !more && !file.may_come_later() {
            return;
        }
        file.news.wait_for_more(seen);
        if stop.load(Ordering::Relaxed) {
            return;
        }
    }
}
