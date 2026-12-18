//! The files "Rename by order" arranges and the order they are in. Only names and places: nothing
//! here renames or draws.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use arke_core::Entry;

type Name = Arc<str>;

/// Old names with the new ones.
pub(super) type Renames = Vec<(Name, Name)>;

/// What renamed the files, as far as their order goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cause {
    /// A rename: every file keeps its place.
    Rename,
    /// The undo of one: the order from before it comes back.
    Undo,
    /// A rename done again: its order comes back.
    Redo,
}

/// A rename made of an order, so that undoing it brings back the order too.
struct Step {
    renames: HashSet<(Name, Name)>,
    /// The order before the files were moved, by the names from before the rename.
    before: Vec<Name>,
    /// The order it was made of, by the new names.
    after: Vec<Name>,
}

/// Files in an order of the user's own.
pub(super) struct Arrangement {
    files: Arc<Vec<Entry>>,
    steps: Vec<Step>,
}

impl Arrangement {
    pub(super) fn new(files: Vec<Entry>) -> Self {
        Self {
            files: Arc::new(files),
            steps: Vec::new(),
        }
    }

    /// The files, in order.
    pub(super) const fn files(&self) -> &Arc<Vec<Entry>> {
        &self.files
    }

    /// Their names, in order.
    pub(super) fn names(&self) -> Vec<Name> {
        self.files.iter().map(|e| Arc::clone(&e.name)).collect()
    }

    /// Moves the files `picked` names together to `gap`: before the file now at that place, or to
    /// the end. They keep the order they are in among themselves. Returns whether that changed
    /// anything.
    pub(super) fn move_to(&mut self, picked: impl Fn(&str) -> bool, gap: usize) -> bool {
        let gap = gap.min(self.files.len());
        let (above, below) = self.files.split_at(gap);
        let part = |of: &[Entry], moved: bool| -> Vec<Entry> {
            of.iter()
                .filter(|e| picked(&e.name) == moved)
                .cloned()
                .collect()
        };
        let moved = [
            part(above, false),
            part(above, true),
            part(below, true),
            part(below, false),
        ]
        .concat();
        let changed = moved
            .iter()
            .zip(self.files.iter())
            .any(|(new, old)| new.name != old.name);
        if changed {
            self.files = Arc::new(moved);
        }
        changed
    }

    /// Puts the files in the order of `names`; the ones it does not have come last, as they are.
    pub(super) fn arrange<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        let places: HashMap<&str, usize> = names
            .into_iter()
            .enumerate()
            .map(|(place, name)| (name, place))
            .collect();
        let mut files = self.files.to_vec();
        files.sort_by_key(|e| places.get(&*e.name).copied().unwrap_or(usize::MAX));
        self.files = Arc::new(files);
    }

    /// The order is about to become `renames`; `before` is what it was before it was last changed.
    pub(super) fn record(&mut self, renames: &Renames, before: Vec<Name>) {
        let mut after = self.names();
        rename_all(&mut after, renames);
        self.steps.push(Step {
            renames: renames.iter().cloned().collect(),
            before,
            after,
        });
    }

    /// The rename last recorded did not happen.
    pub(super) fn forget_last(&mut self) {
        self.steps.pop();
    }

    /// Files were renamed: they keep their places under their new names, or go back to the order
    /// that went with those names (`cause`).
    pub(super) fn follow(&mut self, renames: &Renames, cause: Cause) {
        let new: HashMap<&str, &Name> = renames.iter().map(|(old, new)| (&**old, new)).collect();
        let files = self
            .files
            .iter()
            .map(|e| {
                new.get(&*e.name)
                    .map_or_else(|| e.clone(), |n| e.renamed(n))
            })
            .collect();
        self.files = Arc::new(files);
        let made: HashSet<(Name, Name)> = match cause {
            Cause::Rename => return,
            Cause::Redo => renames.iter().cloned().collect(),
            Cause::Undo => renames
                .iter()
                .map(|(now, before)| (Arc::clone(before), Arc::clone(now)))
                .collect(),
        };
        let Some(step) = self.steps.iter().rev().find(|step| step.renames == made) else {
            return;
        };
        let order = if cause == Cause::Undo {
            step.before.clone()
        } else {
            step.after.clone()
        };
        self.arrange(order.iter().map(|name| &**name));
    }

    /// Takes the files as the folder lists them now: the ones gone leave, and the ones that came
    /// and `joins` takes go to the end.
    pub(super) fn sync(&mut self, listing: &[Entry], joins: impl Fn(&Entry) -> bool) {
        let mut listed: HashMap<&str, &Entry> = listing.iter().map(|e| (&*e.name, e)).collect();
        let mut files: Vec<Entry> = self
            .files
            .iter()
            .filter_map(|e| listed.remove(&*e.name).cloned())
            .collect();
        files.extend(
            listing
                .iter()
                .filter(|e| listed.contains_key(&*e.name) && joins(e))
                .cloned(),
        );
        self.files = Arc::new(files);
    }
}

/// `names` with the ones `renames` has under their new names.
pub(super) fn rename_all(names: &mut [Name], renames: &Renames) {
    let new: HashMap<&str, &Name> = renames.iter().map(|(old, new)| (&**old, new)).collect();
    for name in names {
        if let Some(new) = new.get(&**name) {
            *name = Arc::clone(new);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use arke_core::entry::EntryKind;

    use super::*;

    fn entry(name: &str, size: u64) -> Entry {
        let time = Some(SystemTime::UNIX_EPOCH);
        Entry::new(name, EntryKind::File, size, time, 0)
    }

    /// Files whose sizes are their first places, from 1.
    fn of(names: &[&str]) -> Arrangement {
        let files = names.iter().zip(1..);
        Arrangement::new(files.map(|(n, size)| entry(n, size)).collect())
    }

    fn sizes(arrangement: &Arrangement) -> Vec<u64> {
        arrangement.files().iter().map(|e| e.size).collect()
    }

    fn shown(arrangement: &Arrangement) -> String {
        arrangement.names().join(" ")
    }

    fn renames(of: &[(&str, &str)]) -> Renames {
        of.iter()
            .map(|(old, new)| ((*old).into(), (*new).into()))
            .collect()
    }

    #[test]
    fn files_move_to_a_gap_together() {
        let mut files = of(&["a", "b", "c", "d"]);
        assert!(files.move_to(|n| n == "d", 1));
        assert_eq!(shown(&files), "a d b c");
        assert!(files.move_to(|n| n == "a", 4));
        assert_eq!(shown(&files), "d b c a");
        assert!(files.move_to(|n| n == "d" || n == "a", 2));
        assert_eq!(shown(&files), "b d a c");
        // Either side of the file itself is where it is.
        assert!(!files.move_to(|n| n == "d", 1) && !files.move_to(|n| n == "d", 2));
    }

    #[test]
    fn undoing_a_rename_brings_the_order_back_and_redoing_it_too() {
        let mut files = of(&["s1", "s2", "s3"]);
        let before = files.names();
        files.move_to(|n| n == "s3", 1);
        let made = renames(&[("s3", "s2"), ("s2", "s3")]);
        files.record(&made, before);
        files.follow(&made, Cause::Rename);
        assert_eq!(shown(&files), "s1 s2 s3");
        assert_eq!(sizes(&files), [1, 3, 2]);
        // Undone, "s3" is the last file again; done again, it is the second.
        files.follow(&made, Cause::Undo);
        assert_eq!(
            (shown(&files).as_str(), sizes(&files)),
            ("s1 s2 s3", vec![1, 2, 3])
        );
        files.follow(&made, Cause::Redo);
        assert_eq!(
            (shown(&files).as_str(), sizes(&files)),
            ("s1 s2 s3", vec![1, 3, 2])
        );
    }

    #[test]
    fn files_that_go_leave_and_files_that_come_join_at_the_end() {
        let mut files = of(&["c", "a", "b"]);
        let listing = ["a", "c", "new", "txt"].map(|name| entry(name, 1));
        files.sync(&listing, |e| &*e.name == "new");
        assert_eq!(shown(&files), "c a new");
    }
}
