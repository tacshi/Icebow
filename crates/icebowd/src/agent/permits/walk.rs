//! Where each command of a line runs, which a `cd` before it may have changed, or may not.

use std::path::PathBuf;

use serde_json::Value;

use super::{
    line::{After, ParsedCommand, cd_to, folder_of},
    paths::Place,
};

/// More folders than this and nobody can say where a command runs.
const MOST_PLACES: usize = 16;

/// Where the command of `call` starts: in the folder it names, or else the first of `roots`. None when it
/// names one that is not of them.
pub(super) fn start(call: &Value, roots: &[PathBuf]) -> Option<Place> {
    let place = Place::first_of(roots);
    let Some(folder) = folder_of(call) else { return Some(place) };
    (!place.refuses(folder)).then(|| place.gone_to(folder))
}

/// A command of a line, with each folder it may run in.
pub(super) struct Step<'a> {
    pub command: &'a ParsedCommand,
    pub places: Vec<Place>,
}

/// The commands of `line`, started at `start`, or None when that cannot be told.
pub(super) fn steps<'a>(line: &'a [ParsedCommand], start: &Place) -> Option<Vec<Step<'a>>> {
    let mut steps = Vec::with_capacity(line.len());
    // Where a command runs if all before it did well, and where it may after one that did not.
    let mut here = vec![start.clone()];
    let mut maybe = here.clone();
    // Everywhere a command since the last end may have been.
    let mut been = here.clone();
    // Whether all since then did well for sure, and whether any earlier command could have changed
    // which folders exist on disk.
    let mut surely = true;
    let mut changed = false;
    for (at, command) in line.iter().enumerate() {
        match command.after {
            After::Success => {}
            After::End => {
                here = maybe.clone();
                been = maybe.clone();
                surely = true;
            }
            After::Failure | After::Piped | After::Aside => {
                add(&mut been, &maybe);
                here = been.clone();
                surely = false;
            }
        }
        if let Some(folder) = cd_to(&command.words) {
            let mut there: Vec<Place> = Vec::new();
            for place in &here {
                add(&mut there, &[place.entered(folder)]);
            }
            let mut rest = line[at + 1..].iter().map(|next| next.after);
            let in_a_shell_of_its_own = rest.clone().next() == Some(After::Piped)
                || rest.by_ref().take_while(|after| *after != After::End).any(|after| after == After::Aside);
            let known_there = !changed && there.iter().all(Place::is_there);
            surely &= known_there;
            steps.push(Step { command, places: here.clone() });
            if surely && !in_a_shell_of_its_own {
                maybe = there.clone();
            } else {
                add(&mut maybe, &there);
            }
            if !known_there {
                add(&mut there, &here);
            }
            add(&mut been, &there);
            here = there;
        } else {
            surely = false;
            changed = true;
            steps.push(Step { command, places: here.clone() });
        }
        if been.len().max(maybe.len()) > MOST_PLACES {
            return None;
        }
    }
    Some(steps)
}

fn add(places: &mut Vec<Place>, more: &[Place]) {
    for place in more {
        if !places.iter().any(|known| known.is_same_folder(place)) {
            places.push(place.clone());
        }
    }
}
