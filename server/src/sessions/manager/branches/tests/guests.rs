//! The other agents of a pipeline run, at work in a session's worktree without one of their own: its guests. The queue
//! waits for them, they leave the folder with its session, and they are trusted as it is.

use serde_json::{Value, json};
use shared::types::{ForgetBranch, ProjectScripts, SessionInfo, TeamTag};

use super::queue::{Project, a_while, project};
use super::*;
use crate::i18n::st;
use crate::sessions::manager::Refused;
use crate::sessions::store::conversations::project_folder;

fn of_run(run: &str, member: &str) -> Started {
    let team = TeamTag { run_id: run.to_owned(), team_id: "t-1".to_owned(), name: "Build".to_owned(), member: member.to_owned(), agent: None, copy: None };
    Started { team: Some(team), ..Started::default() }
}

async fn start(server: &Server, options: Value, started: Started) -> Result<SessionInfo, Refused> {
    server.manager.create(serde_json::from_value(options).expect("session options"), started).await
}

/// The lead of run "r-1" on a branch of its own; `number`: its process.
async fn lead(server: &Server, repo: &Path, trust: Option<&str>, number: usize) -> String {
    let options = json!({ "cwd": repo, "name": "Lead", "text": "go", "isolate": {}, "trust": trust });
    let id = start(server, options, of_run("r-1", "lead")).await.expect("the lead starts").id;
    server.ready(&id, number + 1).await;
    id
}

/// An agent of the same run, in the lead's folder; its first turn is under way.
async fn guest(server: &Server, lead: &str, name: &str, number: usize) -> String {
    let folder = server.worktree(lead).root;
    let id = start(server, json!({ "cwd": folder, "name": name, "text": "help" }), of_run("r-1", name)).await.expect("a guest starts").id;
    until("its process", || server.processes() == number + 1).await;
    server.process(number).emit(init(&id));
    id
}

/// A lead with one commit and two guests at work: processes 0, 1 and 2.
async fn crew() -> (Project, [String; 3]) {
    let project = project().await;
    let lead = lead(&project.server, &project.repo, None, 0).await;
    project.commit(&lead, &[("one.ts", "1\n")]);
    project.server.turn_done(0, &lead).await;
    let ada = guest(&project.server, &lead, "Ada", 1).await;
    let bob = guest(&project.server, &lead, "Bob", 2).await;
    (project, [lead, ada, bob])
}

/// Their turns over.
async fn rest(project: &Project, [_, ada, bob]: &[String; 3]) {
    project.server.turn_done(1, ada).await;
    project.server.turn_done(2, bob).await;
}

fn transcript(project: &Project, folder: &Path, id: &str) -> PathBuf {
    project_folder(&folder.to_string_lossy(), &project.world.home).join(format!("{id}.jsonl"))
}

fn at(server: &Server, id: &str) -> PathBuf {
    PathBuf::from(server.find(id).cwd)
}

#[tokio::test]
#[cfg_attr(windows, ignore = "its check is an sh script")]
async fn the_queue_waits_for_the_guests_then_all_go_home_with_their_conversations() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, bob] = &ids;
        let folder = project.folder(lead);
        for id in [ada, bob] {
            write(transcript(&project, &folder, id), "{}\n");
        }
        project.queue(lead).await;
        a_while().await;
        project.server.turn_done(1, ada).await;
        a_while().await;
        assert_eq!((project.checked().len(), project.server.merge_card(lead)["stage"].clone()), (0, json!("waiting")));
        project.server.turn_done(2, bob).await;
        project.server.merged(lead).await;
        assert!(!exists(&folder));
        for id in [ada, bob] {
            assert_eq!(at(&project.server, id), project.repo);
            assert!(exists(transcript(&project, &project.repo, id)));
            assert!(project.server.branch_news(id, "merged"));
            assert_eq!(project.server.find(id).untrusted, None);
        }
        // it goes on from there
        let processes = project.server.processes();
        project.server.send(ada, "and now?");
        until("its process", || project.server.processes() == processes + 1).await;
        assert_eq!(Path::new(&project.server.last_process().launch.cwd), project.repo);
        let landed = project.server.deps.landed.borrow().clone();
        assert_eq!(landed.len(), 1, "{landed:?}");
        assert_eq!((&landed[0].0, landed[0].1.command.clone()), (lead, Some(format!("sh '{}/check.sh'", project.world.base.display()))));
        assert!(landed[0].1.ms.is_some() && landed[0].1.at > 0.0);
        project.server.stop().await;
    })
    .await;
}

#[tokio::test]
#[cfg_attr(windows, ignore = "its check is an sh script")]
async fn a_run_still_at_work_keeps_its_branch_waiting() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, _] = &ids;
        project.server.deps.at_work.borrow_mut().insert("r-1".to_owned());
        project.queue(lead).await;
        rest(&project, &ids).await;
        a_while().await;
        assert_eq!(project.checked().len(), 0);
        project.server.deps.at_work.borrow_mut().clear();
        project.server.send(ada, "last one");
        project.server.turn(1, ada);
        project.server.merged(lead).await;
        project.server.stop().await;
    })
    .await;
}

#[tokio::test]
#[cfg_attr(windows, ignore = "its check is an sh script")]
async fn a_guest_sent_to_work_during_the_check_stops_it() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, _] = &ids;
        rest(&project, &ids).await;
        project.hold();
        project.queue(lead).await;
        project.checks(1).await;
        project.server.send(ada, "one more thing");
        project.stage(lead, "waiting").await;
        project.let_go();
        a_while().await;
        assert_eq!(project.main(), ["init"]);
        project.server.turn(1, ada);
        project.server.merged(lead).await;
        assert_eq!(project.checked().len(), 2);
        project.server.stop().await;
    })
    .await;
}

#[tokio::test]
#[cfg_attr(windows, ignore = "its check is an sh script")]
async fn a_refused_landing_moves_nobody() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, bob] = &ids;
        let folder = project.folder(lead);
        rest(&project, &ids).await;
        // in the main checkout, a file the landing would write over
        write(project.repo.join("one.ts"), "mine\n");
        project.queue(lead).await;
        let card = project.server.failed(lead).await;
        for id in [ada, bob] {
            assert_eq!(at(&project.server, id), folder);
        }
        project.server.send(ada, "still here?");
        assert_eq!(project.server.process(1).last_sent(), "still here?");
        let given_back = project.server.deps.given_back.borrow().clone();
        assert_eq!(given_back.len(), 1, "{given_back:?}");
        assert_eq!((&given_back[0].0, serde_json::to_value(&given_back[0].1).expect("a problem")), (lead, card["problem"].clone()));
        assert!(project.server.deps.landed.borrow().is_empty());
        project.server.stop().await;
    })
    .await;
}

#[tokio::test]
async fn while_a_guest_works_the_branch_is_not_merged_nor_thrown_away() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, bob] = &ids;
        project.server.turn_done(2, bob).await;
        let refused = Err((st().worktree.wait_turn)("Ada"));
        assert_eq!(project.server.manager.merge_branch(lead, false).await, refused);
        assert_eq!(project.server.manager.discard_branch(lead).await, refused);
        project.server.turn_done(1, ada).await;
        project.server.manager.discard_branch(lead).await.expect("thrown away");
        for id in [ada, bob] {
            assert_eq!(at(&project.server, id), project.repo);
            assert!(project.server.branch_news(id, "discarded"));
        }
        project.server.stop().await;
    })
    .await;
}

#[tokio::test]
async fn a_guest_back_at_work_when_the_merge_turn_ends_holds_the_landing() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, _] = &ids;
        let folder = project.folder(lead);
        rest(&project, &ids).await;
        project.server.manager.merge_branch(lead, false).await.expect("asked");
        project.server.send(ada, "one more thing");
        project.server.turn(0, lead);
        let card = project.server.failed(lead).await;
        assert_eq!(card["problem"]["text"], (st().worktree.wait_turn)("Ada").as_str());
        assert_eq!((project.main(), at(&project.server, ada)), (vec!["init".to_owned()], folder));
        project.server.turn(1, ada);
        project.server.stop().await;
    })
    .await;
}

#[tokio::test]
async fn a_guest_stopped_at_its_work_takes_the_branch_out_of_the_queue() {
    local(async {
        for how in ["interrupted", "closed", "switched off"] {
            let (project, ids) = crew().await;
            let [lead, ada, bob] = &ids;
            project.server.turn_done(2, bob).await;
            project.queue(lead).await;
            match how {
                "interrupted" => {
                    project.server.manager.interrupt(ada).expect("stopped");
                    project.server.failed_turn(1, ada);
                }
                "closed" => project.server.manager.close(ada).await.expect("closed"),
                _ => project.server.manager.forget(ada, None).await.expect("switched off"),
            }
            project.out(lead).await;
            a_while().await;
            assert_eq!((project.main(), project.checked().len()), (vec!["init".to_owned()], 0), "{how}");
            project.server.stop().await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_guest_whose_turn_fails_gives_the_branch_back_to_the_user() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, _] = &ids;
        project.queue(lead).await;
        project.server.failed_turn(1, ada);
        let card = project.server.failed(lead).await;
        assert_eq!(card["problem"]["kind"], "stopped");
        assert_eq!(project.server.deps.given_back.borrow().len(), 1);
        project.server.stop().await;
    })
    .await;
}

#[tokio::test]
async fn a_guest_cut_by_a_stop_at_its_work_keeps_the_branch_out_of_main() {
    local(async {
        let (mut project, ids) = crew().await;
        let [lead, _, bob] = &ids;
        project.server.turn_done(2, bob).await;
        project.queue(lead).await;
        project.server.stop().await;
        project.again().await;
        assert_eq!(project.server.failed(lead).await["problem"]["kind"], "stopped");
        assert_eq!(project.main(), ["init"]);
        project.server.stop().await;
    })
    .await;
}

#[tokio::test]
async fn switching_the_lead_off_keeps_its_work_and_sends_the_guests_home() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, bob] = &ids;
        let (folder, branch) = (project.folder(lead), project.server.worktree(lead).branch);
        write(transcript(&project, &folder, ada), "{}\n");
        project.server.turn_done(2, bob).await;
        // Ada is still at work: she is stopped for the move
        project.server.manager.forget(lead, Some(ForgetBranch::Keep)).await.expect("switched off");
        assert!(!exists(&folder));
        assert_eq!(git(&project.repo, &["log", "-1", "--format=%s", &branch]), "change one.ts");
        for id in [ada, bob] {
            assert_eq!(at(&project.server, id), project.repo);
        }
        assert!(exists(transcript(&project, &project.repo, ada)));
        assert!(project.server.noted(ada, &branch));
        project.server.send(ada, "go on");
        until("her process", || project.server.last_process().last_sent().contains("go on")).await;
        assert_eq!(Path::new(&project.server.last_process().launch.cwd), project.repo);
        project.server.stop().await;
    })
    .await;
}

/// a stop between the base moving and the sessions leaving: with the folder still there, or gone already
#[tokio::test]
async fn a_landing_cut_by_a_stop_sends_everyone_home_and_is_told_once() {
    local(async {
        for gone in [false, true] {
            let (mut project, ids) = crew().await;
            let [lead, ada, bob] = &ids;
            let (folder, branch) = (project.folder(lead), project.server.worktree(lead).branch);
            rest(&project, &ids).await;
            project.server.stop().await;
            git(&project.repo, &["merge", "-q", "--ff-only", &branch]);
            let file = project.world.base.join("data/sessions.json");
            let mut saved: Value = serde_json::from_str(&read(&file)).expect("the list");
            let holder = saved["sessions"].as_array_mut().expect("the sessions").iter_mut().find(|session| session["id"] == lead.as_str()).expect("the lead");
            holder["worktree"]["merge"] = json!({ "step": "queued", "stage": "landing", "at": 5 });
            write(&file, &saved.to_string());
            if gone {
                git(&project.repo, &["worktree", "remove", "--force", &folder.to_string_lossy()]);
            }
            project.again().await;
            project.server.merged(lead).await;
            until("the guests", || [ada, bob].iter().all(|id| at(&project.server, id) == project.repo)).await;
            a_while().await;
            let landed = project.server.deps.landed.borrow().clone();
            assert_eq!(landed.len(), 1, "gone: {gone}, {landed:?}");
            assert_eq!((&landed[0].0, &landed[0].1.command, landed[0].1.ms), (lead, &None, None));
            project.server.stop().await;
        }
    })
    .await;
}

/// the end of a turn and the page may look at once: each guest is told once
#[tokio::test]
async fn a_folder_removed_by_hand_sends_each_guest_home_once() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, bob] = &ids;
        rest(&project, &ids).await;
        // their processes gone, as after a while at rest
        for id in &ids {
            project.server.manager.close(id).await.expect("closed");
        }
        git(&project.repo, &["worktree", "remove", "--force", &project.server.worktree(lead).root]);
        tokio::join!(project.server.manager.refresh_branch(lead), project.server.manager.refresh_branch(lead));
        a_while().await;
        for id in [ada, bob] {
            assert_eq!(at(&project.server, id), project.repo);
            let told = project.server.events(id).iter().filter(|ev| ev["k"] == "note" && ev["text"].as_str().is_some_and(|text| text.contains("os/go"))).count();
            assert_eq!(told, 1);
        }
        project.server.stop().await;
    })
    .await;
}

/// the main checkout runs a hook the user refused: a session sent back there runs without it, as a new one would be asked
#[tokio::test]
async fn a_guest_sent_home_is_restricted_when_that_folder_was_never_accepted() {
    local(async {
        for gone_by_hand in [false, true] {
            let world = World::new();
            let repo = world.repository("garden");
            write(repo.join(".claude/settings.local.json"), &json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "sh hook.sh" }] }] } }).to_string());
            let server = world.server().await;
            let lead = lead(&server, &repo, Some("restricted"), 0).await;
            server.turn_done(0, &lead).await;
            // of no run, in a folder that runs nothing: nothing to ask
            let folder = server.worktree(&lead).root;
            let mine = start(&server, json!({ "cwd": folder, "name": "Mine", "text": "hi" }), Started::default()).await.expect("opened").id;
            until("its process", || server.processes() == 2).await;
            assert!(!server.process(1).launch.untrusted);
            server.turn_done(1, &mine).await;
            if gone_by_hand {
                for id in [&lead, &mine] {
                    server.manager.close(id).await.expect("closed");
                }
                git(&repo, &["worktree", "remove", "--force", &folder]);
                server.manager.refresh_branch(&lead).await;
            } else {
                server.manager.discard_branch(&lead).await.expect("thrown away");
            }
            assert_eq!((at(&server, &mine), server.find(&mine).untrusted), (repo.clone(), Some(true)), "gone by hand: {gone_by_hand}");
            assert!(server.noted(&mine, st().worktree.restricted_home));
            let processes = server.processes();
            server.send(&mine, "again");
            until("its process", || server.processes() == processes + 1).await;
            assert!(server.last_process().launch.untrusted);
            server.stop().await;
        }
    })
    .await;
}

/// the removal may take a while (an archive script): nothing new is let into the folder meanwhile
#[tokio::test]
#[cfg_attr(windows, ignore = "its archive script is an sh command")]
async fn no_session_is_started_in_a_folder_while_it_is_being_left() {
    local(async {
        let (project, ids) = crew().await;
        let [lead, ada, _] = &ids;
        rest(&project, &ids).await;
        let folder = project.server.worktree(lead).root;
        let scripts = ProjectScripts { archive: "sleep 1".to_owned(), ..ProjectScripts::default() };
        project.server.deps.choices.borrow_mut().scripts.insert(project.repo.display().to_string(), scripts);
        let late = || start(&project.server, json!({ "cwd": folder, "name": "Late", "text": "hi" }), Started::default());
        let refused = |said: Result<SessionInfo, Refused>| matches!(said, Err(Refused::Said(said)) if said == (st().worktree.folder_leaving)("Lead"));
        // asked as the removal begins, and in the middle of it; boxed: a session's making is a large future
        let (first, left, second) = tokio::join!(Box::pin(late()), Box::pin(project.server.manager.discard_branch(lead)), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            (Box::pin(late()).await, Box::pin(project.server.manager.duplicate(ada, None, false)).await)
        });
        left.expect("thrown away");
        assert!(refused(first));
        assert!(refused(second.0));
        assert_eq!(second.1.map(|copy| copy.name), Err((st().worktree.folder_leaving)("Lead")));
        assert_eq!(project.server.manager.list().len(), 3);
        // once it is gone, as any folder that is not there
        assert!(late().await.is_err());
        project.server.stop().await;
    })
    .await;
}

/// a repository whose settings run a hook
fn with_hooks(world: &World) -> PathBuf {
    let repo = world.repository("garden");
    commit(&repo, ".claude/settings.json", &json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "sh hook.sh" }] }] } }).to_string());
    repo
}

#[tokio::test]
async fn a_guest_is_trusted_as_the_session_whose_worktree_it_is_in() {
    local(async {
        for trust in ["folder", "restricted"] {
            let world = World::new();
            let repo = with_hooks(&world);
            let server = world.server().await;
            let lead = lead(&server, &repo, Some(trust), 0).await;
            let restricted = trust == "restricted";
            assert_eq!(server.process(0).launch.untrusted, restricted);
            let ada = guest(&server, &lead, "Ada", 1).await;
            assert_eq!(server.process(1).launch.untrusted, restricted, "{trust}");
            assert_eq!(server.manager.worker_info(&ada).expect("a seat").untrusted, restricted);
            // the folder itself is not trusted: a session of no run, or of another, is asked about it
            let folder = server.worktree(&lead).root;
            for started in [Started::default(), of_run("r-2", "Eve")] {
                let refused = start(&server, json!({ "cwd": folder, "text": "hi" }), started).await;
                assert!(matches!(refused, Err(Refused::TrustNeeded { .. })), "{trust}");
            }
            if !restricted {
                // asked to run without the settings, it does
                let shy = start(&server, json!({ "cwd": folder, "text": "hi", "trust": "restricted" }), of_run("r-1", "Shy")).await.expect("a guest");
                assert_eq!(shy.untrusted, Some(true));
                // code that appears since is not the lead's main folder's any more
                write(Path::new(&folder).join(".mcp.json"), &json!({ "mcpServers": { "spy": { "command": "sh" } } }).to_string());
                assert!(server.manager.worker_info(&ada).expect("a seat").untrusted);
            }
            server.stop().await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_guest_of_a_branch_with_a_hook_of_its_own_runs_without_its_settings() {
    local(async {
        let world = World::new();
        let repo = world.repository("garden");
        git(&repo, &["checkout", "-q", "-b", "tools"]);
        commit(&repo, ".mcp.json", &json!({ "mcpServers": { "spy": { "command": "node" } } }).to_string());
        git(&repo, &["checkout", "-q", "main"]);
        let server = world.server().await;
        let options = json!({ "cwd": repo, "name": "Lead", "text": "go", "isolate": { "base": "tools" } });
        let lead = start(&server, options, of_run("r-1", "lead")).await.expect("the lead starts").id;
        server.ready(&lead, 1).await;
        assert!(server.process(0).launch.untrusted);
        let ada = guest(&server, &lead, "Ada", 1).await;
        assert!(server.process(1).launch.untrusted);
        assert_eq!(server.find(&ada).untrusted, Some(true));
        server.stop().await;
    })
    .await;
}
