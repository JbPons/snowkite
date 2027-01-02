//! The webhook calls that wait are kept on disk, one file each: they come back after a stop, and one that left never
//! starts again.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use shared::types::{Effort, OrEmpty, Script, TriggerAuthor, TriggerRunOutcome::*, TriggerRunSource::Webhook, TriggerScript};

use super::runs::{bodies, seated};
use super::*;
use crate::i18n::st;

fn folder(it: &Setup) -> PathBuf {
    it.file.with_file_name("trigger-queue")
}

fn file_of(it: &Setup, run: &TriggerRun) -> PathBuf {
    folder(it).join(format!("{}.json", run.id))
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(folder).map(|found| found.map(|entry| entry.expect("an entry").file_name().into_string().expect("a name")).collect()).unwrap_or_default();
    names.sort();
    names
}

/// A webhook trigger that runs one call at a time.
fn single() -> TriggerInput {
    TriggerInput { at_once: Some(Num(1.0)), ..hooked() }
}

/// A trigger with one call at work and one waiting per body; the waiting runs, oldest first.
async fn queued(bodies: &[&str]) -> (Setup, String, Vec<TriggerRun>) {
    let it = setup();
    let id = it.add(single()).id;
    it.call(&id, "a").await;
    let mut waiting = Vec::new();
    for body in bodies {
        waiting.push(it.call(&id, body).await);
    }
    (it, id, waiting)
}

/// The server started again on the same files, its ports not open yet.
fn loaded(it: &Setup) -> Setup {
    let again = on(it.file.clone(), it.office.now.get());
    again.triggers.load();
    again
}

fn restarted(it: &Setup) -> Setup {
    let again = loaded(it);
    again.triggers.open_queues();
    again
}

/// Lets every waiting call leave, ending each run so that the next has room.
async fn run_all(it: &Setup) {
    for _ in 0..10 {
        settled().await;
        for state in it.office.states.borrow_mut().values_mut() {
            *state = SessionState::Wait;
        }
        it.triggers.drain();
    }
    settled().await;
}

fn edit(file: &Path, change: impl FnOnce(&mut Value)) {
    let mut stored: Value = serde_json::from_str(&fs::read_to_string(file).expect("the file")).expect("JSON");
    change(&mut stored);
    fs::write(file, stored.to_string()).expect("written");
}

fn outcome(it: &Setup, run: &TriggerRun) -> (TriggerRunOutcome, Option<String>) {
    let run = it.run_of(&run.id).expect("the run");
    (run.outcome, run.error)
}

#[test]
fn a_waiting_call_comes_back_after_a_stop_with_all_it_carried() {
    run(async {
        let it = setup();
        let id = it.add(single()).id;
        it.call(&id, "a").await;
        let own = RunTune { model: Some("opus".into()), effort: Some(Effort::High), provider: None };
        let picked = vec![LaunchChoice { name: "dev".into(), model: Some("haiku".into()), effort: Some(OrEmpty(None)), account: None }];
        // in the same millisecond: their order does not come from the clock
        it.triggers.fire(&id, Webhook, Some("b".into()), own, Vec::new()).await;
        it.triggers.deliver(&id, "c".into(), picked.clone(), None).await;
        let again = loaded(&it);
        assert_eq!(again.triggers.recent_runs().iter().map(|run| run.outcome.clone()).collect::<Vec<_>>(), [Queued, Queued, Started]);
        again.triggers.open_queues();
        run_all(&again).await;
        assert_eq!(bodies(&again), "bc", "in the order they came");
        let started = again.office.started.borrow();
        assert_eq!((started[0].0.input.model.as_str(), &started[0].0.input.effort.0), ("opus", &Some(Effort::High)));
        assert_eq!(started[1].2, picked);
        assert!(names(&folder(&it)).is_empty());
    });
}

#[test]
fn a_call_taken_after_a_restart_waits_behind_the_ones_kept() {
    run(async {
        let (it, id, _) = queued(&["b", "c"]).await;
        let again = loaded(&it);
        assert_eq!(again.call(&id, "d").await.outcome, Queued, "it does not jump the queue");
        assert_eq!(names(&folder(&it)).len(), 3);
        let third = restarted(&again);
        run_all(&third).await;
        assert_eq!(bodies(&third), "bcd");
    });
}

#[test]
fn nothing_leaves_before_the_ports_are_open_and_resumed_sessions_count() {
    run(async {
        let (it, ..) = queued(&["b"]).await;
        let again = loaded(&it);
        again.triggers.drain();
        settled().await;
        assert_eq!(again.started(), 0, "held");
        // the session the stop cut goes back to work before the queues open
        again.set_state("session-1", SessionState::Work);
        again.triggers.open_queues();
        settled().await;
        assert_eq!(again.started(), 0, "it takes the trigger's only place");
        again.set_state("session-1", SessionState::Wait);
        again.triggers.drain();
        settled().await;
        assert_eq!(bodies(&again), "b");
    });
}

#[test]
fn a_call_that_left_never_starts_again() {
    run(async {
        let (it, ..) = queued(&["b", "c"]).await;
        let again = loaded(&it);
        let left = Rc::new(RefCell::new(Vec::new()));
        let (seen, at) = (left.clone(), folder(&it));
        *again.office.start.borrow_mut() = Some(Box::new(move |_, _, _, _| {
            seen.borrow_mut().push(names(&at).len());
            ready(Ok("session-9".into())).boxed_local()
        }));
        again.triggers.open_queues();
        settled().await;
        assert_eq!(*left.borrow(), [1], "its file is gone before the session is asked for");
        let third = restarted(&again);
        run_all(&third).await;
        assert_eq!(bodies(&third), "c");
        let fourth = restarted(&third);
        run_all(&fourth).await;
        assert_eq!(fourth.started(), 0);
    });
}

#[test]
fn what_a_stop_left_is_read_by_what_was_written_of_its_run() {
    run(async {
        let (it, _, waiting) = queued(&["b", "c", "d", "e", "f", "g"]).await;
        edit(&it.file, |stored| {
            let runs = stored["runs"].as_array_mut().expect("runs");
            let set = |runs: &mut Vec<Value>, id: &str, outcome: &str| {
                runs.iter_mut().find(|run| run["id"] == id).expect("the run")["outcome"] = json!(outcome);
            };
            set(runs, &waiting[1].id, "seat");
            set(runs, &waiting[3].id, "started");
            set(runs, &waiting[4].id, "script");
            runs.retain(|run| run["id"] != waiting[2].id.as_str());
        });
        fs::remove_file(file_of(&it, &waiting[5])).expect("removed");
        let again = loaded(&it);
        assert_eq!(outcome(&again, &waiting[0]), (Queued, None), "b: queued, with its file");
        assert_eq!(outcome(&again, &waiting[1]), (Queued, None), "c: waiting for a place, with its file");
        assert_eq!(outcome(&again, &waiting[2]), (Queued, None), "d: never written among the runs");
        assert_eq!(outcome(&again, &waiting[3]).0, Started, "e: it had left");
        assert_eq!(outcome(&again, &waiting[4]), (Failed, Some(st().triggers.script_stopped.to_owned())), "f: its script may have acted");
        assert_eq!(outcome(&again, &waiting[5]), (Failed, Some(st().triggers.lost_in_queue.to_owned())), "g: no file");
        assert_eq!(names(&folder(&it)).len(), 3, "the files of e and f are gone");
        again.triggers.open_queues();
        run_all(&again).await;
        assert_eq!(bodies(&again), "bcd");
    });
}

#[test]
fn the_calls_of_a_trigger_that_is_gone_are_dropped() {
    run(async {
        let (it, ..) = queued(&["b"]).await;
        edit(&it.file, |stored| stored["triggers"] = json!([]));
        let again = restarted(&it);
        run_all(&again).await;
        assert!(names(&folder(&it)).is_empty());
        assert_eq!(again.started(), 0);
    });
}

#[test]
fn a_cancelled_call_and_a_deleted_trigger_stay_so() {
    run(async {
        let (it, id, waiting) = queued(&["b", "c"]).await;
        assert!(it.triggers.cancel(&waiting[0].id).expect("saved"));
        assert_eq!(names(&folder(&it)), [format!("{}.json", waiting[1].id)]);
        assert!(it.triggers.remove(&id, TriggerAuthor::Page).expect("saved"));
        assert!(names(&folder(&it)).is_empty());
        let gone = it.triggers.removed()[0].at.0;
        it.triggers.restore(&id, gone).expect("saved").expect("restored");
        let again = restarted(&it);
        run_all(&again).await;
        assert_eq!(again.started(), 0);
    });
}

#[test]
fn a_file_a_cancel_could_not_delete_goes_at_a_later_look() {
    run(async {
        let (it, _, waiting) = queued(&["b"]).await;
        let file = file_of(&it, &waiting[0]);
        let aside = file.with_extension("aside");
        fs::rename(&file, &aside).expect("moved");
        fs::create_dir(&file).expect("a folder in the way");
        assert!(it.triggers.cancel(&waiting[0].id).expect("saved"));
        it.triggers.drain();
        fs::remove_dir(&file).expect("removed");
        fs::rename(&aside, &file).expect("back");
        it.triggers.drain();
        assert!(!file.exists());
        assert_eq!(it.office.logged.borrow().len(), 1, "{:?}", it.office.logged);
    });
}

#[test]
fn a_call_whose_file_cannot_be_deleted_waits_and_is_tried_again() {
    run(async {
        let (it, _, waiting) = queued(&["b", "c"]).await;
        let file = file_of(&it, &waiting[0]);
        fs::remove_file(&file).expect("removed");
        fs::create_dir(&file).expect("a folder in the way");
        it.set_state("session-1", SessionState::Wait);
        for _ in 0..3 {
            it.triggers.drain();
            settled().await;
        }
        assert_eq!(it.started(), 1, "neither it nor the one behind it leaves");
        assert_eq!(it.run_of(&waiting[0].id).expect("the run").outcome, Queued);
        assert_eq!(it.office.logged.borrow().len(), 1, "said once: {:?}", it.office.logged);
        fs::remove_dir(&file).expect("removed");
        run_all(&it).await;
        assert_eq!(bodies(&it), "abc");
    });
}

#[test]
fn a_call_that_cannot_be_written_still_waits_in_memory() {
    run(async {
        let it = setup();
        let id = it.add(single()).id;
        fs::write(folder(&it), "in the way").expect("written");
        it.call(&id, "a").await;
        assert_eq!(it.call(&id, "SECRET-b").await.outcome, Queued);
        {
            let logged = it.office.logged.borrow();
            assert_eq!(logged.len(), 1, "{logged:?}");
            assert!(!logged[0].contains("SECRET"), "{logged:?}");
        }
        run_all(&it).await;
        assert_eq!(bodies(&it), "ab");
    });
}

#[test]
fn calls_wait_across_a_restart_while_paused_or_turned_off() {
    run(async {
        let (it, id, _) = queued(&["b"]).await;
        it.change(&id, TriggerInput { enabled: false, ..single() });
        let off = restarted(&it);
        run_all(&off).await;
        assert_eq!(off.started(), 0, "turned off");
        off.change(&id, single());
        let paused = loaded(&off);
        paused.office.paused.set(true);
        paused.triggers.open_queues();
        run_all(&paused).await;
        assert_eq!(paused.started(), 0, "every automation paused");
        paused.office.paused.set(false);
        run_all(&paused).await;
        assert_eq!(bodies(&paused), "b");
    });
}

#[test]
fn a_waiting_call_past_the_runs_kept_comes_back() {
    run(async {
        let (it, ..) = queued(&["b"]).await;
        let other = it.add(TriggerInput { cwd: "/work/untrusted".into(), ..input() });
        for _ in 0..120 {
            it.fire(&other.id, TriggerRunSource::Manual).await;
        }
        let again = restarted(&it);
        run_all(&again).await;
        assert_eq!(bodies(&again), "b");
    });
}

#[test]
fn a_damaged_file_is_set_aside_and_blocks_no_other() {
    run(async {
        let (it, _, waiting) = queued(&["b", "c", "d", "e", "f"]).await;
        fs::write(file_of(&it, &waiting[1]), "{").expect("written");
        edit(&file_of(&it, &waiting[2]), |stored| stored["version"] = json!(2));
        // a file under a name that is not its run's
        fs::rename(file_of(&it, &waiting[3]), folder(&it).join("abcdef0123.json")).expect("renamed");
        let left = format!("{}.json.1.tmp", waiting[0].id);
        fs::write(folder(&it).join(&left), "half").expect("written");
        let again = restarted(&it);
        run_all(&again).await;
        assert_eq!(bodies(&again), "bf");
        let names = names(&folder(&it));
        assert_eq!(names.iter().filter(|name| name.contains(".json.corrupt-")).count(), 3, "{names:?}");
        assert!(names.contains(&left), "{names:?}");
        assert_eq!(again.office.logged.borrow().len(), 3, "{:?}", again.office.logged);
    });
}

#[test]
fn a_damaged_file_of_triggers_leaves_the_waiting_calls_alone() {
    run(async {
        let (it, _, waiting) = queued(&["b"]).await;
        fs::write(&it.file, "{").expect("written");
        let again = restarted(&it);
        run_all(&again).await;
        assert_eq!(names(&folder(&it)), [format!("{}.json", waiting[0].id)]);
        assert_eq!(again.started(), 0);
    });
}

#[test]
fn a_call_sent_again_after_a_restart_is_the_same_run() {
    run(async {
        let it = setup();
        let id = it.add(single()).id;
        it.call(&id, "a").await;
        let first = it.triggers.deliver(&id, "b".into(), Vec::new(), Some("delivery-1".into())).await;
        let again = loaded(&it);
        let repeated = again.triggers.deliver(&id, "b".into(), Vec::new(), Some("delivery-1".into())).await;
        assert_eq!(repeated.id, first.id);
        again.triggers.open_queues();
        run_all(&again).await;
        assert_eq!(bodies(&again), "b");
    });
}

#[test]
fn keeps_what_was_sent_private_and_out_of_the_other_files() {
    run(async {
        let (it, _, waiting) = queued(&["SECRET-b"]).await;
        let file = file_of(&it, &waiting[0]);
        assert!(fs::read_to_string(&file).expect("the file").contains("SECRET-b"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).expect("there").permissions().mode() & 0o777;
            assert_eq!((mode(&file), mode(&folder(&it))), (0o600, 0o700));
        }
        assert!(!fs::read_to_string(&it.file).expect("the file").contains("SECRET-b"));
        assert!(!serde_json::to_string(&it.triggers.recent_runs()).expect("JSON").contains("SECRET-b"));
        assert!(!it.office.logged.borrow().iter().any(|line| line.contains("SECRET-b")));
    });
}

/// A webhook call answered while its session waits for one of the live places.
async fn waiting_for_a_place() -> (Setup, Rc<Seats>, Rc<Live>, String, TriggerRun) {
    let (it, seats, live) = seated();
    let id = it.add(hooked()).id;
    let waiting = it.triggers.deliver(&id, "SECRET-a".into(), Vec::new(), Some("delivery-1".into())).await;
    assert_eq!(waiting.outcome, Seat);
    (it, seats, live, id, waiting)
}

#[test]
fn a_call_waiting_for_a_place_comes_back_after_a_stop_and_leaves_once() {
    run(async {
        let (it, _seats, _live, id, waiting) = waiting_for_a_place().await;
        assert!(fs::read_to_string(file_of(&it, &waiting)).expect("written before the answer").contains("SECRET-a"));
        let again = loaded(&it);
        assert_eq!(outcome(&again, &waiting), (Queued, None));
        assert_eq!(again.triggers.deliver(&id, "SECRET-a".into(), Vec::new(), Some("delivery-1".into())).await.id, waiting.id);
        again.triggers.open_queues();
        run_all(&again).await;
        assert_eq!(bodies(&again), "a", "the last letter of SECRET-a");
        let third = restarted(&again);
        run_all(&third).await;
        assert_eq!(third.started(), 0);
    });
}

#[test]
fn the_file_goes_with_the_wait_when_the_place_comes_or_never_does() {
    run(async {
        let (it, seats, live, ..) = waiting_for_a_place().await;
        live.count.set(MAX_LIVE - 1);
        seats.check();
        settled().await;
        assert_eq!(it.triggers.recent_runs()[0].outcome, Started);
        assert!(names(&folder(&it)).is_empty());

        let (it, seats, live, _, waiting) = waiting_for_a_place().await;
        live.now.set(live.now.get() + 120.0 * 60_000.0);
        seats.check();
        settled().await;
        assert_eq!(outcome(&it, &waiting).0, Failed);
        assert!(names(&folder(&it)).is_empty());
    });
}

#[test]
fn a_deleted_trigger_takes_the_call_waiting_for_a_place_with_it() {
    run(async {
        let (it, _seats, _live, id, _) = waiting_for_a_place().await;
        assert!(it.triggers.remove(&id, TriggerAuthor::Page).expect("saved"));
        assert!(names(&folder(&it)).is_empty());
    });
}

#[test]
fn only_a_webhook_s_session_waiting_for_a_place_is_kept() {
    run(async {
        let (it, _seats, _live) = seated();
        for input in [input(), TriggerInput { team: "pipeline1".into(), cwd: String::new(), ..hooked() }] {
            let id = it.add(input).id;
            drop(it.triggers.fire(&id, TriggerRunSource::Manual, None, no_tune(), Vec::new()));
        }
        // its condition ran already: bringing it back would run it twice
        let condition = TriggerScript { script: Script { command: "true".into(), keys: Vec::new(), minutes: Num(1.0) }, cwd: String::new(), only: false, give: false };
        let id = it.add(TriggerInput { script: Some(condition), ..hooked() }).id;
        it.call(&id, "a").await;
        it.office.pending.borrow_mut().pop_front().expect("at work").send(result(Some(0), "", false)).expect("heard");
        settled().await;
        assert_eq!(it.triggers.recent_runs().iter().filter(|run| run.outcome == Seat).count(), 3);
        assert!(names(&folder(&it)).is_empty());
    });
}

#[test]
fn a_call_from_the_queue_waiting_for_a_place_keeps_its_order() {
    run(async {
        let (it, id, waiting) = queued(&["b", "c"]).await;
        let (seated, _seats, _live) = seated();
        it.office.start.replace(seated.office.start.take());
        it.set_state("session-1", SessionState::Wait);
        it.triggers.drain();
        settled().await;
        assert_eq!(outcome(&it, &waiting[0]).0, Seat);
        let late = it.call(&id, "d").await;
        let again = restarted(&it);
        run_all(&again).await;
        assert_eq!(bodies(&again), "bcd", "{late:?}");
    });
}

#[test]
fn a_call_whose_file_cannot_be_deleted_when_the_place_comes_does_not_start() {
    run(async {
        let (it, seats, live, _, waiting) = waiting_for_a_place().await;
        let file = file_of(&it, &waiting);
        fs::remove_file(&file).expect("removed");
        fs::create_dir(&file).expect("a folder in the way");
        live.count.set(MAX_LIVE - 1);
        seats.check();
        settled().await;
        assert_eq!(live.count.get(), MAX_LIVE - 1, "no session was created");
        assert_eq!(outcome(&it, &waiting).0, Failed);
    });
}

#[test]
fn a_place_that_comes_as_snowkite_stops_leaves_the_call_for_the_next_start() {
    run(async {
        let (it, seats, live, _, waiting) = waiting_for_a_place().await;
        it.triggers.stop();
        live.count.set(MAX_LIVE - 1);
        seats.check();
        settled().await;
        assert_eq!(live.count.get(), MAX_LIVE - 1, "no session was created");
        assert_eq!(outcome(&it, &waiting).0, Seat);
        let again = restarted(&it);
        run_all(&again).await;
        assert_eq!(bodies(&again), "a", "the last letter of SECRET-a");
    });
}

#[test]
fn a_one_off_waiting_for_a_place_still_starts_after_a_stop() {
    run(async {
        let (it, _seats, _live) = seated();
        let id = it.add(TriggerInput { once: true, ..hooked() }).id;
        let waiting = it.triggers.deliver(&id, "a".into(), Vec::new(), None).await;
        assert_eq!(waiting.outcome, Seat);
        assert!(!it.triggers.get(&id).expect("kept").input.enabled, "it turned itself off");
        // stopped again before it could leave: it still comes back
        let again = restarted(&loaded(&it));
        run_all(&again).await;
        assert_eq!(bodies(&again), "a");
        assert_eq!(outcome(&again, &waiting), (Started, None));
        assert!(names(&folder(&it)).is_empty());
    });
}
