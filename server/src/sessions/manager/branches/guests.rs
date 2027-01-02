//! The guests of a session's worktree: the other sessions at work in its folder with no worktree of their own, as the
//! agents of a pipeline run are in their lead's. Its queue waits for them, they leave the folder when it goes, and a
//! pipeline's are trusted as the session is.

use std::path::Path;
use std::rc::Rc;

use futures_util::future::join_all;
use shared::types::{OfficeEvent, SessionInfo, TeamTag};

use super::{code_of, is_busy};
use crate::i18n::st;
use crate::sessions::manager::SessionManager;
use crate::sessions::session::Session;

/// Guests whose folder is about to change under them: what is sent to them waits, and no process starts, until this is
/// dropped. One already held is left to whoever holds it.
pub(super) struct Held(Vec<Rc<Session>>);

impl Held {
    pub(super) fn new(guests: &[Rc<Session>]) -> Self {
        let free: Vec<_> = guests.iter().filter(|guest| !guest.is_preparing()).cloned().collect();
        free.iter().for_each(|guest| guest.hold());
        Self(free)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.0.iter().for_each(|guest| guest.finish_preparing(true));
    }
}

impl SessionManager {
    /// The sessions at work in the worktree `root` that have none of their own.
    pub(super) fn guests(&self, root: &str) -> Vec<Rc<Session>> {
        let inside = |session: &Rc<Session>| {
            let inner = session.get();
            inner.info.worktree.is_none() && Path::new(&inner.info.cwd).starts_with(root)
        };
        self.all().into_iter().filter(inside).collect()
    }

    /// The session whose worktree this one works in: itself when it has one.
    pub(super) fn holder_of(&self, session: &Session) -> Option<Rc<Session>> {
        let info = session.snapshot();
        if info.worktree.is_some() {
            return self.get(&info.id);
        }
        self.all().into_iter().find(|other| other.get().info.worktree.as_ref().is_some_and(|worktree| Path::new(&info.cwd).starts_with(&worktree.root)))
    }

    /// The name of a guest of `root` with a turn under way.
    pub(super) fn busy_guest(&self, root: &str) -> Option<String> {
        self.guests(root).iter().map(|guest| guest.snapshot()).find(is_busy).map(|info| info.name)
    }

    /// Why no session may be opened in `cwd` now: the worktree it is in is being rebased, landed or put away, which may
    /// take a while (an archive script). To be asked again right where the session is added to the list.
    pub(in crate::sessions::manager) fn closed_folder(&self, cwd: &str) -> Option<String> {
        let changing = |session: &Rc<Session>| {
            let inner = session.get();
            inner.preparing && inner.info.worktree.as_ref().is_some_and(|worktree| Path::new(cwd).starts_with(&worktree.root))
        };
        if let Some(holder) = self.all().into_iter().find(changing) {
            return Some((st().worktree.folder_leaving)(&holder.snapshot().name));
        }
        // it went while the session was being made
        (!Path::new(cwd).is_dir()).then(|| st().sessions.outside_roots.to_owned())
    }

    /// For a pipeline's agent: the session of the same run in whose worktree its folder is.
    pub(in crate::sessions::manager) fn lead_of(&self, team: Option<&TeamTag>, cwd: &str) -> Option<SessionInfo> {
        let run = &team?.run_id;
        let holds = |session: &Rc<Session>| {
            let inner = session.get();
            let same_run = inner.info.team.as_ref().is_some_and(|team| &team.run_id == run);
            same_run && inner.info.worktree.as_ref().is_some_and(|worktree| Path::new(cwd).starts_with(&worktree.root))
        };
        self.all().into_iter().find(holds).map(|session| session.snapshot())
    }

    /// A guest runs `cwd` with its settings only when `holder` does, and that folder runs nothing else.
    pub(in crate::sessions::manager) fn trusted_as(&self, holder: &SessionInfo, cwd: &str) -> bool {
        holder.untrusted != Some(true) && (self.folder_trusted(cwd) || (self.session_trusted(holder) && code_of(cwd) == code_of(&holder.cwd)))
    }

    /// Their processes and "!" commands stop: their folder is about to go.
    pub(super) async fn stop_guests(&self, guests: &[Rc<Session>]) {
        join_all(guests.iter().map(|guest| guest.stop_for_move(st().sessions.stopped.moved))).await;
    }

    /// Guests whose folder went go on in `home`, with their conversations, and `news` says why in their threads.
    pub(super) async fn send_home(&self, guests: &[Rc<Session>], home: &str, news: &OfficeEvent) {
        for guest in guests {
            let info = guest.snapshot();
            self.move_transcripts(&info, &info.cwd, home).await;
            // switched off meanwhile, or another look sent it home
            if !self.holds(guest) || guest.snapshot().cwd == home {
                continue;
            }
            // nobody is asked here: as restricted as a new session there would be until the user accepts what it runs
            if info.untrusted != Some(true) && !self.folder_trusted(home) {
                guest.restrict();
                guest.announce(OfficeEvent::Note { text: st().worktree.restricted_home.to_owned() });
            }
            match guest.relocate(home, None) {
                Ok(()) => {
                    self.refresh_git(&info.id);
                    guest.announce(news.clone());
                }
                Err(error) => self.deps.log(&format!("cannot move {} home: {error}", info.name)),
            }
        }
    }
}
