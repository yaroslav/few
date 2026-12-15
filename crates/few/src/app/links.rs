//! References to files in what the app shows: each one drawn is queued for
//! the runtime's worker to look for, as far as the frame has room (see
//! [`Room`]), and becomes a link when the answer says its file is there.
//! An answer draws the frame again only when the last frame showed the
//! reference and it became a link, or when the last frame left references
//! it had no room to queue (one more fits now).

use std::path::{Path, PathBuf};

use super::App;
use crate::links::{
    Checks, EditorLinks, LinkCheck, LinkScratch, RefStates, Room, ScreenLinks,
};

/// What drawing links keeps from frame to frame.
#[derive(Default)]
pub(super) struct AppLinks {
    /// Room for the links of each block drawn.
    scratch: LinkScratch,
    /// The references met that the runtime has not taken yet.
    queue: Vec<LinkCheck>,
    /// The checks the runtime took that no answer came for yet.
    sent: usize,
    /// The home folder, for `~/` paths.
    home: Option<PathBuf>,
    /// This machine's name, for `file:` URIs.
    host: Option<String>,
    /// The editor a reference with a line links to.
    editor: Option<EditorLinks>,
    /// The frames composed so far: the one being drawn, while it is (the
    /// first is 1).
    frames: u64,
    /// What the frame drawn last had room for, and whether it left
    /// references it had no room to queue.
    room: Room,
}

impl AppLinks {
    /// A frame is about to be composed.
    pub(super) fn next_frame(&mut self) {
        self.frames += 1;
    }

    /// The links of open file `file` as the frame being drawn shows them:
    /// what is known of its references is `states`, and it was read from
    /// the folder `base`. The frame may queue as many references as the
    /// checks waiting for their answers leave room for.
    pub(super) fn frame<'a>(
        &'a mut self,
        file: usize,
        states: &'a mut RefStates,
        base: Option<&'a Path>,
    ) -> ScreenLinks<'a> {
        let room = Room::for_frame(self.sent + self.queue.len());
        self.screen(file, states, base, room)
    }

    /// The links of open file `file` on a page drawn to be printed: those
    /// known show, and nothing is queued (nobody looks any more).
    pub(super) fn printed<'a>(
        &'a mut self,
        file: usize,
        states: &'a mut RefStates,
        base: Option<&'a Path>,
    ) -> ScreenLinks<'a> {
        self.screen(file, states, base, Room::printing())
    }

    fn screen<'a>(
        &'a mut self,
        file: usize,
        states: &'a mut RefStates,
        base: Option<&'a Path>,
        room: Room,
    ) -> ScreenLinks<'a> {
        self.room = room;
        let AppLinks {
            scratch,
            queue,
            home,
            host,
            editor,
            frames,
            room,
            ..
        } = self;
        let checks = Checks {
            file,
            states,
            base,
            home: home.as_deref(),
            host: host.as_deref(),
            editor: editor.as_ref(),
            frame: *frames,
            queue,
            room,
        };
        ScreenLinks::new(scratch, checks)
    }
}

impl App {
    /// The references to files met since the last call, for a worker to
    /// look for; each answer comes back as
    /// [`AppEvent::LinkChecked`](super::AppEvent::LinkChecked). Until it
    /// does, it counts among the checks waiting for their answers.
    pub fn take_link_checks(&mut self) -> Vec<LinkCheck> {
        self.links.sent += self.links.queue.len();
        std::mem::take(&mut self.links.queue)
    }

    /// Sets the home folder, where a `~/` path is looked for (`None`: such
    /// a path is no link).
    pub fn set_home(&mut self, home: Option<PathBuf>) {
        self.links.home = home;
    }

    /// Sets this machine's name: the host of the `file:` links few
    /// writes, and a `file:` URL naming it is a file here.
    pub fn set_hostname(&mut self, host: Option<String>) {
        self.links.host = host;
    }

    /// Sets the editor a reference to a file with a line links to (`None`:
    /// such a reference links to the file, as one without a line does).
    pub fn set_editor_links(&mut self, links: Option<EditorLinks>) {
        self.links.editor = links;
    }

    /// The reference `text` in `file` was looked for by a check made in
    /// `generation`, and its file `found` there, if any. The frame is
    /// drawn again when it becomes a link the last frame drew, or when the
    /// last frame left references it had no room to queue.
    pub(super) fn on_link_checked(
        &mut self,
        file: usize,
        generation: u64,
        text: &str,
        found: Option<PathBuf>,
    ) {
        self.links.sent = self.links.sent.saturating_sub(1);
        let linked = found.is_some();
        let seen = self
            .files
            .get_mut(file)
            .and_then(|fv| fv.refs.answer(text, generation, found));
        let shown =
            linked && file == self.current && seen == Some(self.links.frames);
        if shown || self.links.room.deferred {
            self.dirty = true;
        }
    }
}
