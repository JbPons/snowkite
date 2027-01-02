//! What the window shows of the sessions on a branch of their own (src/state/worktrees.ts): when the launcher
//! isolates a new one, the card at the end of an isolated session's thread, what switching it off asks, and the cleaning
//! panel's rows.

use std::collections::{BTreeMap, HashSet};

use super::queue::is_working;
use crate::protocol::SessionState::{Perm, Wait};
use crate::protocol::{BranchRow, BranchStatus, FolderRepo, Isolate, MergeStep, QueueStage, Session};
use crate::rules::worktrees::is_inside;

/// The sessions that work in a repository's main checkout (resting ones too: their folder is the same), the latest first.
pub fn occupants<'a>(sessions: impl IntoIterator<Item = &'a Session>, root: &str, except: Option<&str>) -> Vec<&'a Session> {
    let mut there: Vec<&Session> =
        sessions.into_iter().filter(|session| Some(session.id.as_str()) != except && session.worktree.is_none() && is_inside(&session.cwd, root)).collect();
    there.sort_by(|a, b| b.state_since.total_cmp(&a.state_since));
    there
}

/// Whether a new session starts on a branch of its own: only in a git repository on a branch, when `taken` sessions work
/// in its main checkout or always, as the setting says.
pub fn starts_isolated(mode: &Isolate, repo: Option<&FolderRepo>, taken: usize) -> bool {
    // the server says `busy` when the setting was never written
    repo.is_some_and(|repo| !repo.branch.is_empty()) && (*mode == Isolate::Always || *mode == Isolate::Busy && taken > 0)
}

/// What an isolated session's branch has to show: commits or changes.
pub fn has_news(status: &BranchStatus) -> bool {
    status.ahead > 0 || status.dirty > 0
}

/// What "Later" remembers of a branch: the card comes back once the branch changes.
pub fn branch_signature(status: &BranchStatus) -> String {
    format!("{}:{}:{}:{}", status.head, status.ahead, status.dirty, status.files)
}

/// The card at the end of an isolated session's thread: ready to merge (it waits, its branch has news, not put off
/// with "Later"), its place in the queue of merges (while it works too), or a merge that failed (with Try again).
#[derive(Debug, PartialEq)]
pub enum BranchCard<'a> {
    Ready(&'a BranchStatus),
    Queued,
    Failed,
}

pub fn branch_card<'a>(session: &'a Session, snoozed: Option<&str>) -> Option<BranchCard<'a>> {
    let worktree = session.worktree.as_ref()?;
    match worktree.merge.as_ref().map(|merge| &merge.step) {
        Some(MergeStep::Failed) => return Some(BranchCard::Failed),
        Some(MergeStep::Queued) => return Some(BranchCard::Queued),
        _ => {}
    }
    if worktree.merge.is_some() || session.state != Wait || is_working(session) || session.queued.as_ref().is_some_and(|queued| !queued.is_empty()) {
        return None;
    }
    let status = worktree.status.as_ref().filter(|status| has_news(status) && snoozed != Some(&branch_signature(status)))?;
    Some(BranchCard::Ready(status))
}

/// Busy for the queue: it works, asks something, has a message waiting, or its branch is still being set up.
fn is_busy(session: &Session) -> bool {
    session.state == Perm
        || is_working(session)
        || session.queued.as_ref().is_some_and(|queued| !queued.is_empty())
        || session.worktree.as_ref().is_some_and(|worktree| worktree.setting_up == Some(true))
}

/// What the queue shows of a session, none out of it; "working": its turn cannot come before its own work ends.
pub fn queue_stage(session: &Session) -> Option<&str> {
    let merge = session.worktree.as_ref()?.merge.as_ref().filter(|merge| merge.step == MergeStep::Queued)?;
    let stage = merge.stage.as_ref()?;
    Some(if *stage == QueueStage::Waiting && is_busy(session) { "working" } else { stage.as_str() })
}

/// Whether "Merge when ready" has something to take, now or once the session has finished.
pub fn can_queue(session: &Session) -> bool {
    session
        .worktree
        .as_ref()
        .is_some_and(|worktree| worktree.merge.as_ref().is_none_or(|merge| merge.step == MergeStep::Failed) && (is_busy(session) || worktree.status.as_ref().is_none_or(has_news)))
}

/// The queue a session is in, or would join: the queued sessions of its computer, repository and base, the first one
/// first, each with its place.
pub fn queue_of<'a>(sessions: impl IntoIterator<Item = &'a Session>, of: &Session) -> Vec<(&'a Session, usize)> {
    let place = |session: &Session| session.worktree.as_ref().map(|worktree| (worktree.main_root.clone(), worktree.base.clone()));
    let since = |session: &Session| session.worktree.as_ref().and_then(|worktree| worktree.merge.as_ref()).and_then(|merge| merge.at).unwrap_or(0.0);
    let mut queued: Vec<&Session> = sessions.into_iter().filter(|each| queue_stage(each).is_some() && each.machine == of.machine && place(each) == place(of)).collect();
    queued.sort_by(|a, b| since(a).total_cmp(&since(b)).then_with(|| a.id.cmp(&b.id)));
    queued.into_iter().zip(1..).collect()
}

/// Switching off an isolated session asks what becomes of its branch when it has work on it (or when that is not known
/// yet); a folder that was there before it stays.
pub fn asks_before_switching_off(session: &Session) -> bool {
    session
        .worktree
        .as_ref()
        .filter(|worktree| worktree.own != Some(true))
        .is_some_and(|worktree| worktree.status.as_ref().is_none_or(|status| has_news(status) || !status.local_files.is_empty()))
}

pub fn shown_files(files: &[String]) -> String {
    let first = files.iter().take(5).map(String::as_str).collect::<Vec<_>>().join(", ");
    if files.len() > 5 { format!("{first}…") } else { first }
}

/// Where a session's folder is for the user: the main checkout's folder for one in a worktree (made by Snowkite or not),
/// not the worktree.
pub fn shown_folder(session: &Session) -> &str {
    session.worktree.as_ref().map(|worktree| worktree.home.as_str()).or(session.checkout.as_deref()).unwrap_or(&session.cwd)
}

/// How a session on a branch of the cleaning panel is doing: at work, waiting at its desk, resting, or switched off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowSession {
    Working,
    Ready,
    Resting,
    Off,
}

#[derive(Debug)]
pub struct BranchLine<'a> {
    pub row: &'a BranchRow,
    pub session: Option<&'a Session>,
    pub state: RowSession,
    /// who it is for: the session's name, or the one Snowkite noted
    pub name: Option<&'a str>,
    /// a session at work, or a program still using the worktree (Claude Code in a terminal), keeps it: not to be checked
    pub locked: bool,
}

/// The rows of the cleaning panel, the latest first, with the session on each (by its worktree). `machine`: whose
/// repository it is; another computer can have the same paths and branches.
pub fn branch_lines<'a>(rows: &'a [BranchRow], sessions: &'a [Session], machine: Option<&str>) -> Vec<BranchLine<'a>> {
    let there: Vec<&Session> = sessions.iter().filter(|session| session.machine.as_deref() == machine).collect();
    let mut lines: Vec<BranchLine> = rows
        .iter()
        .map(|row| {
            let session = there.iter().copied().find(|candidate| {
                candidate.worktree.as_ref().is_some_and(|worktree| row.folder.as_ref() == Some(&worktree.root) || (!row.branch.is_empty() && worktree.branch == row.branch))
            });
            let state = match session {
                None => RowSession::Off,
                Some(session) if is_working(session) || session.state == Perm => RowSession::Working,
                Some(session) if session.resting => RowSession::Resting,
                Some(_) => RowSession::Ready,
            };
            let name = session.map(|session| session.name.as_str()).or(row.name.as_deref());
            BranchLine { row, session, state, name, locked: state == RowSession::Working || row.in_use == Some(true) }
        })
        .collect();
    lines.sort_by(|a, b| b.row.at.total_cmp(&a.row.at));
    lines
}

pub fn key_of(line: &BranchLine) -> String {
    format!("{}\0{}", line.row.branch, line.row.folder.as_deref().unwrap_or_default())
}

/// Checked when the panel opens: the merged branches no session is working on.
pub fn checked_by_default(lines: &[BranchLine]) -> HashSet<String> {
    lines.iter().filter(|line| line.row.merged && !line.locked).map(key_of).collect()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Loss {
    pub commits: u64,
    pub files: u64,
    pub unknown: bool,
}

pub fn loss(lines: &[BranchLine], checked: &HashSet<String>) -> Loss {
    lines.iter().filter(|line| checked.contains(&key_of(line))).fold(Loss::default(), |loss, line| Loss {
        commits: loss.commits + line.row.ahead,
        files: loss.files + line.row.dirty + line.row.local_files.len() as u64,
        unknown: loss.unknown || line.row.unread,
    })
}

/// The sessions that can be ticked to be merged together: their card says ready, on a computer that answers. Never a
/// pipeline's.
pub fn tickable<'a>(sessions: impl IntoIterator<Item = &'a Session>, snoozes: &BTreeMap<String, String>, away: impl Fn(&Session) -> bool) -> HashSet<String> {
    let ready = |session: &&Session| matches!(branch_card(session, snoozes.get(&session.id).map(String::as_str)), Some(BranchCard::Ready(_)));
    sessions.into_iter().filter(|session| session.team.is_none() && !away(session) && ready(session)).map(|session| session.id.clone()).collect()
}

/// The ticked rows of the list, in its order: one hidden in a folded section does not count.
pub fn shown_ticks<'a>(rows: impl IntoIterator<Item = &'a str>, ticked: &[String]) -> Vec<String> {
    rows.into_iter().filter(|row| ticked.iter().any(|id| id == row)).map(str::to_owned).collect()
}

/// Where a session stands on the way to its base: "ready", or its stage in the queue ("next" and "place" for one that
/// waits), with its place there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing<'a> {
    pub step: &'a str,
    pub place: usize,
}

pub fn standing<'a>(session: &'a Session, sessions: &[Session], snoozed: Option<&str>) -> Option<Standing<'a>> {
    let Some(stage) = queue_stage(session) else {
        return matches!(branch_card(session, snoozed), Some(BranchCard::Ready(_))).then_some(Standing { step: "ready", place: 0 });
    };
    if stage != "waiting" {
        return Some(Standing { step: stage, place: 0 });
    }
    let place = queue_of(sessions, session).into_iter().find(|(each, _)| each.id == session.id).map_or(1, |(_, place)| place);
    Some(Standing { step: if place <= 2 { "next" } else { "place" }, place })
}

/// How several sessions are merged, in the order given: those whose project has a check command now, then the others,
/// one group for each project to ask it of.
pub fn merge_turns(sessions: &[&Session]) -> (Vec<String>, Vec<Vec<String>>) {
    let mut now = vec![];
    let mut ask: Vec<(_, Vec<String>)> = vec![];
    for session in sessions {
        let worktree = session.worktree.as_ref();
        if worktree.and_then(|worktree| worktree.can_check) == Some(true) {
            now.push(session.id.clone());
            continue;
        }
        let project = (&session.machine, worktree.map(|worktree| &worktree.main_root));
        match ask.iter_mut().find(|(each, _)| *each == project) {
            Some((_, group)) => group.push(session.id.clone()),
            None => ask.push((project, vec![session.id.clone()])),
        }
    }
    (now, ask.into_iter().map(|(_, group)| group).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn session(id: &str, more: &Value) -> Session {
        let mut session = json!({ "id": id, "name": id, "state": "wait", "turns": 1, "lastSeq": 5, "subagents": [], "permissions": [] });
        for (key, value) in more.as_object().expect("an object") {
            session[key] = value.clone();
        }
        serde_json::from_value(session).expect("a session")
    }

    fn worktree(root: &str, merge: Option<Value>, can_check: bool) -> Value {
        let status = json!({ "ahead": 1, "behind": 0, "files": 1, "dirty": 0, "head": "abc" });
        let mut worktree = json!({ "branch": "os/pay", "base": "main", "root": "/w", "mainRoot": root, "home": root, "status": status, "canCheck": can_check });
        if let Some(merge) = merge {
            worktree["merge"] = merge;
        }
        json!({ "worktree": worktree })
    }

    fn ready(id: &str) -> Session {
        session(id, &worktree("/m", None, false))
    }

    fn queued(id: &str, stage: &str, at: u32) -> Session {
        session(id, &worktree("/m", Some(json!({ "step": "queued", "stage": stage, "at": at })), true))
    }

    fn with(mut session: Session, change: impl FnOnce(&mut Session)) -> Session {
        change(&mut session);
        session
    }

    #[test]
    fn ticks_what_is_ready_and_here() {
        let all = [
            ready("a"),
            with(ready("busy"), |each| each.state = crate::protocol::SessionState::Work),
            ready("later"),
            with(ready("far"), |each| each.machine = Some("gone".into())),
            ready("b"),
            session("plain", &json!({})),
        ];
        let later = branch_signature(all[2].worktree.as_ref().and_then(|worktree| worktree.status.as_ref()).expect("a status"));
        let snoozes = BTreeMap::from([("later".to_owned(), later)]);
        let found = tickable(&all, &snoozes, |each| each.machine.is_some());
        assert_eq!(found, HashSet::from(["a".to_owned(), "b".to_owned()]));
    }

    #[test]
    fn counts_the_ticks_in_the_order_of_the_list_without_the_hidden_ones() {
        let ticked = ["c".to_owned(), "b".to_owned(), "a".to_owned()];
        assert_eq!(shown_ticks(["b", "c", "folded"], &ticked), ["b", "c"]);
    }

    #[test]
    fn says_where_a_session_stands_on_the_way_to_its_base() {
        let all = [queued("first", "checking", 1), queued("second", "waiting", 2), queued("third", "waiting", 3), ready("free")];
        let steps: Vec<(&str, usize)> = all.iter().filter_map(|each| standing(each, &all, None)).map(|found| (found.step, found.place)).collect();
        assert_eq!(steps, [("checking", 0), ("next", 2), ("place", 3), ("ready", 0)]);
        assert_eq!(standing(&session("plain", &json!({})), &all, None), None);
    }

    #[test]
    fn asks_once_for_each_project_with_no_check_after_queueing_the_others() {
        let at = |id: &str, root: &str, can_check| session(id, &worktree(root, None, can_check));
        let all = [at("a", "/one", false), at("b", "/two", true), at("c", "/one", false), at("d", "/three", false)];
        let (now, ask) = merge_turns(&all.iter().collect::<Vec<_>>());
        assert_eq!(now, ["b"]);
        assert_eq!(ask, [vec!["a", "c"], vec!["d"]]);
    }
}
