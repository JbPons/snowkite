//! OFFICE_DIR/trigger-queue/<run id>.json: one file for each webhook call that waits its turn or a place, so that it still
//! starts after a stop. Written before the call is answered and deleted before it leaves: it may be lost, never started twice.
//! What the sender posted is there and in none of the other files.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use shared::automation::triggers::is_trigger_id;
use shared::types::{LaunchChoice, RunTune, TriggerRun};

use crate::base::stored_file::{read_stored_json, write_whole};

pub(super) const FOLDER: &str = "trigger-queue";
pub(super) const VERSION: u8 = 1;

#[derive(Serialize, Deserialize)]
pub(super) struct Waiting {
    pub version: u8,
    /// its place among the waiting calls: several may come in the same millisecond
    pub order: u64,
    pub run: TriggerRun,
    pub payload: Option<String>,
    pub tune: RunTune,
    pub choices: Vec<LaunchChoice>,
    pub delivery: Option<String>,
    /// it waited for a place, its turn already come
    #[serde(default)]
    pub admitted: bool,
}

fn name_of(run_id: &str) -> String {
    format!("{run_id}.json")
}

pub(super) fn write(folder: &Path, waiting: &Waiting) -> io::Result<()> {
    write_whole(&folder.join(name_of(&waiting.run.id)), &serde_json::to_string(waiting)?)
}

/// A file already gone is deleted.
pub(super) fn delete(folder: &Path, run_id: &str) -> io::Result<()> {
    match fs::remove_file(folder.join(name_of(run_id))) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Every call kept, oldest first. A file that is not one is moved aside and said in the log.
pub(super) fn read(folder: &Path, log: impl Fn(&str)) -> Vec<Waiting> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                log(&format!("cannot read the waiting calls: {error}"));
            }
            return Vec::new();
        }
    };
    let mut found: Vec<Waiting> = entries
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            // a temporary file left by a crash ends otherwise, as one moved aside does
            if !name.ends_with(".json") {
                return None;
            }
            let mut waiting = None;
            read_stored_json(
                &folder.join(&name),
                |raw| {
                    waiting = Waiting::deserialize(raw).ok().filter(|each| each.version == VERSION && is_trigger_id(&each.run.id) && name == name_of(&each.run.id));
                    waiting.is_some()
                },
                &log,
            );
            waiting
        })
        .collect();
    found.sort_by_key(|waiting| waiting.order);
    found
}
