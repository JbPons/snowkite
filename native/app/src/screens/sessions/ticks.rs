//! Ticking several ready sessions to merge them together (src/command/SessionList.tsx, MergeQueue.tsx): what is ticked,
//! and the queueing of each in its turn.

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use rune::{El, Tx, row};
use snowkite_core::protocol::{BranchAction, ClientMessage, Session};
use snowkite_core::state::desk::ToastKind;
use snowkite_core::state::list::worktrees::{has_news, merge_turns, shown_ticks, tickable};
use snowkite_core::state::store::Connection;
use snowkite_core::words::t;

use super::lines::Kind;
use super::{now, session};
use crate::kit::{Button, Tone};
use crate::screens::branches;
use crate::screens::shared::marks::can;
use crate::theme::sizes;
use crate::{Snowkite, icons};

/// How long a session has to show its place in the queue before the next one is sent all the same, in milliseconds.
const ANSWER: u64 = 8000;

/// The one sent and not answered yet.
struct Turn {
    id: String,
    /// the last error said when it was sent: a newer one is its refusal
    refused: u64,
    due: f64,
}

#[derive(Default)]
pub struct Ticks {
    /// none while no sessions are being picked
    pub picking: Option<Vec<String>>,
    /// "Merge" was pressed: the picking ends once every tick is gone
    sent: bool,
    /// still to send, and the one waited for
    turns: VecDeque<String>,
    waiting: Option<Turn>,
    /// the projects still to ask their check command of, each with its ticked sessions
    asks: Vec<Vec<String>>,
}

/// Ready to merge, here, and this window may merge it.
pub fn can_tick(app: &Snowkite, of: &Session) -> bool {
    can(&app.state.store, "branch", of.machine.as_deref()) && !tickable([of], &app.state.desk.ui().branch_snoozes, |of| super::rows::is_gone(app, of)).is_empty()
}

/// Whether "Select to merge" is offered on this session: ready, not ticked, and not the only one.
pub fn offered(app: &Snowkite, id: &str) -> bool {
    let ticked = app.sessions.ticks.picking.as_ref().is_some_and(|ticked| ticked.iter().any(|each| each == id));
    !ticked && session(app, id).is_some_and(|of| can_tick(app, of)) && app.state.sessions().iter().filter(|of| can_tick(app, of)).nth(1).is_some()
}

pub fn ticked(app: &Snowkite, id: &str) -> bool {
    app.sessions.ticks.picking.as_ref().is_some_and(|ticked| ticked.iter().any(|each| each == id))
}

pub fn toggle(app: &mut Snowkite, id: &str) {
    let ticked = app.sessions.ticks.picking.get_or_insert_default();
    let before = ticked.len();
    ticked.retain(|each| each != id);
    if ticked.len() == before {
        ticked.push(id.to_owned());
    }
}

/// Cancel and Escape: nothing more is sent.
pub fn stop(app: &mut Snowkite) {
    app.sessions.ticks = Ticks::default();
}

/// Escape cancels the picking; true when there was one.
pub fn escape(app: &mut Snowkite) -> bool {
    let picking = app.sessions.ticks.picking.is_some();
    if picking {
        stop(app);
    }
    picking
}

/// The ticked rows of the list, in its order.
fn chosen(app: &Snowkite) -> Vec<String> {
    let Some(ticked) = &app.sessions.ticks.picking else { return vec![] };
    let rows = app.sessions.lines.iter().filter_map(|line| match &line.kind {
        Kind::Row { session, run: None, .. } => Some(session.as_str()),
        _ => None,
    });
    shown_ticks(rows, ticked)
}

fn merge(app: &mut Snowkite, tx: &mut Tx) {
    let sessions: Vec<&Session> = chosen(app).iter().filter_map(|id| session(app, id)).collect();
    let (queued, asks) = merge_turns(&sessions);
    app.sessions.ticks.sent = true;
    app.sessions.ticks.asks = asks;
    queue(app, queued, tx);
}

/// Queues these one after the other: the server takes each message on its own, so sent together they could take their
/// places in another order.
pub fn queue(app: &mut Snowkite, ids: Vec<String>, tx: &mut Tx) {
    app.sessions.ticks.turns.extend(ids);
    follow(app, tx);
}

fn last_error(app: &Snowkite) -> u64 {
    app.state.desk.ui().toasts.iter().filter(|toast| toast.kind == ToastKind::Error).map(|toast| toast.id).max().unwrap_or(0)
}

/// The server has said: the session has its place, or a refusal is told.
fn answered(app: &Snowkite, turn: &Turn) -> bool {
    let worktree = session(app, &turn.id).and_then(|of| of.worktree.as_ref());
    let taken = worktree.is_none_or(|worktree| worktree.merge.is_some() || worktree.status.as_ref().is_some_and(|status| !has_news(status)));
    taken || last_error(app) > turn.refused || app.state.store.connection() != Connection::Live || now() >= turn.due
}

/// Drops the ticks of those no longer ready, sends the next one when its turn has come, then asks about the next
/// project. True when what is drawn changed.
pub fn follow(app: &mut Snowkite, tx: &mut Tx) -> bool {
    let Some(ticked) = &app.sessions.ticks.picking else { return false };
    let ready: HashSet<String> = app.state.sessions().iter().filter(|of| can_tick(app, of)).map(|of| of.id.clone()).collect();
    let kept: Vec<String> = ticked.iter().filter(|id| ready.contains(*id)).cloned().collect();
    let mut changed = kept.len() != ticked.len();
    let ticks = &app.sessions.ticks;
    if ready.is_empty() || (ticks.sent && kept.is_empty() && ticks.turns.is_empty()) {
        stop(app);
        return true;
    }
    app.sessions.ticks.picking = Some(kept);
    if let Some(turn) = &app.sessions.ticks.waiting {
        if !answered(app, turn) {
            return changed;
        }
        app.sessions.ticks.waiting = None;
        changed = true;
    }
    while let Some(id) = app.sessions.ticks.turns.pop_front() {
        // unticked meanwhile, or no longer ready
        if !self::ticked(app, &id) {
            continue;
        }
        let refused = last_error(app);
        let message = ClientMessage::Branch { session_id: id.clone(), action: BranchAction::Queue };
        // not sent, and said: the rest stays ticked
        if !app.act(tx, |desk| desk.send(&message)) {
            app.sessions.ticks.turns.clear();
            app.sessions.ticks.asks.clear();
            return true;
        }
        app.sessions.ticks.waiting = Some(Turn { id, refused, due: now() + ANSWER as f64 });
        tx.wake_after(Duration::from_millis(ANSWER));
        return true;
    }
    while !app.sessions.ticks.asks.is_empty() && !branches::asking(app) {
        let mut group = app.sessions.ticks.asks.remove(0);
        group.retain(|id| self::ticked(app, id));
        if !group.is_empty() {
            branches::ask_group(app, group, tx);
            return true;
        }
    }
    changed
}

/// "Merge the 3" and Cancel, at the foot of the list.
pub fn foot(app: &Snowkite) -> Option<El> {
    app.sessions.ticks.picking.as_ref()?;
    let theme = &app.look.theme;
    let words = &t().branches.card.queue.tick;
    let count = chosen(app).len();
    let busy = !app.sessions.ticks.turns.is_empty() || app.sessions.ticks.waiting.is_some();
    let live = app.state.store.connection() == Connection::Live;
    let label = if count == 0 { words.none.to_owned() } else { (words.merge)(count as f64) };
    let yes = Button::new("list-merge", label).icon(icons::merge()).tone(Tone::Primary).busy(busy).disabled(count == 0 || !live).on_press(merge);
    let cancel = Button::new("list-merge-cancel", words.cancel).on_press(|app: &mut Snowkite, _: &mut Tx| stop(app));
    let edge = rune::el().w_full().h(sizes::BORDER).fill(theme.colors.panel_divider);
    let buttons = row().w_full().gap(8.0).padding(8.0).child(yes.build(theme).grow(1.0)).child(cancel.build(theme));
    Some(rune::col().key("list-merge-foot").w_full().child(edge).child(buttons))
}
