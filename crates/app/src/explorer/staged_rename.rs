//! Renames whose new names are still the old names of others of the same rename ("s4" becomes
//! "s2", "s2" becomes "s3"), as every move in "Rename by order" makes them.
//!
//! The system renames one item at a time and refuses a name that is taken, so such a rename cannot
//! run as it is. Here the items that stand in the way first step aside under names of their own,
//! then every item gets its new name. It is all or nothing: when an item cannot be renamed, the
//! others go back to the names they had. Background thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use arke_core::Fs;
use arke_core::failure::FailReason;

use crate::shell::{
    FileOp, ItemFailure, OpOutcome, OpProgress, PutBack, Shell, ShellError, Undo, WindowRef,
};

/// How much of an item's name is kept in the name it steps aside under, in bytes: with the rest
/// of that name it stays within what every file system takes.
const KEPT_NAME_MAX: usize = 180;

type Items = Vec<(PathBuf, String)>;
type Ran = (Result<OpOutcome, ShellError>, Option<Undo>);

/// A path as the file systems that ignore letter case compare it.
fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// Where `path` is once it has the name `name`.
fn renamed(path: &Path, name: &str) -> PathBuf {
    path.with_file_name(name)
}

/// The places in `items` of the ones whose name another one is to get.
fn in_the_way(items: &[(PathBuf, String)]) -> Vec<usize> {
    let wanted: HashSet<String> = items
        .iter()
        // An item that only changes letter case is not in its own way.
        .filter(|(path, name)| key(path) != key(&renamed(path, name)))
        .map(|(path, name)| key(&renamed(path, name)))
        .collect();
    (0..items.len())
        .filter(|&ix| wanted.contains(&key(&items[ix].0)))
        .collect()
}

/// Whether `items` can only be renamed in two steps ([`StagedRename`]).
pub(super) fn needed(items: &[(PathBuf, String)]) -> bool {
    !in_the_way(items).is_empty()
}

/// Each of `paths` failing because its name is taken.
fn taken(paths: Vec<PathBuf>) -> ShellError {
    let failed = paths
        .into_iter()
        .map(|path| ItemFailure::new(path, FailReason::NameTaken, String::new()))
        .collect();
    ShellError::Items { failed }
}

/// The failure of `items`, which cannot be renamed in one step, where two are not possible (as
/// administrator, each step would ask for permission). Nothing is renamed.
pub(super) fn refusal(items: &[(PathBuf, String)]) -> ShellError {
    taken(
        in_the_way(items)
            .into_iter()
            .map(|ix| items[ix].0.clone())
            .collect(),
    )
}

/// A name nothing else has, with the end of `name` in it, so that the file can still be told if
/// the computer stops halfway.
fn aside(name: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut from = name.len().saturating_sub(KEPT_NAME_MAX);
    while !name.is_char_boundary(from) {
        from += 1;
    }
    format!("~{:x}-{serial:x}-{}", std::process::id(), &name[from..])
}

/// Runs renames in two steps.
pub(super) struct StagedRename<'a> {
    pub(super) shell: &'a dyn Shell,
    pub(super) fs: &'a dyn Fs,
    pub(super) owner: Option<WindowRef>,
}

impl StagedRename<'_> {
    /// Renames `items`. The undo puts every item back under the name it had, as if it had been
    /// renamed in one step.
    pub(super) fn run(&self, items: &[(PathBuf, String)], progress: &Arc<OpProgress>) -> Ran {
        let occupied = self.occupied(items);
        if !occupied.is_empty() {
            return (Err(taken(occupied)), None);
        }
        let mut sources: Vec<PathBuf> = items.iter().map(|(path, _)| path.clone()).collect();
        let mut parked: Items = Vec::new();
        for ix in in_the_way(items) {
            let path = &items[ix].0;
            let name = aside(&path.file_name().unwrap_or_default().to_string_lossy());
            sources[ix] = renamed(path, &name);
            parked.push((path.clone(), name));
        }
        let (first, aside_undo) = self.step(parked, &Arc::new(OpProgress::default()));
        if !matches!(first, Ok(OpOutcome::Done)) {
            return (self.rolled_back(first, [aside_undo]), None);
        }
        let last: Items = sources
            .iter()
            .cloned()
            .zip(items.iter().map(|(_, name)| name.clone()))
            .collect();
        let (second, undo) = self.step(last, progress);
        if !matches!(second, Ok(OpOutcome::Done)) {
            let second = with_own_paths(second, &sources, items);
            return (self.rolled_back(second, [undo, aside_undo]), None);
        }
        (second, Some(whole_undo(items, &sources, undo)))
    }

    /// The new paths of `items` that something else has.
    fn occupied(&self, items: &[(PathBuf, String)]) -> Vec<PathBuf> {
        let own: HashSet<String> = items.iter().map(|(path, _)| key(path)).collect();
        items
            .iter()
            .map(|(path, name)| renamed(path, name))
            // What cannot be looked at is left to the rename itself, which says why.
            .filter(|to| !own.contains(&key(to)) && self.fs.stat(to).is_ok())
            .collect()
    }

    fn step(&self, items: Items, progress: &Arc<OpProgress>) -> Ran {
        self.shell
            .file_op_tracked(&FileOp::RenameMany { items }, self.owner, progress)
    }

    /// Undoes `steps`, the last one first, and returns `result`, with what couldn't be put back
    /// added to what failed.
    fn rolled_back(
        &self,
        result: Result<OpOutcome, ShellError>,
        steps: impl IntoIterator<Item = Option<Undo>>,
    ) -> Result<OpOutcome, ShellError> {
        let mut left: Vec<ItemFailure> = Vec::new();
        for undo in steps.into_iter().flatten().filter(|undo| !undo.is_empty()) {
            let progress = Arc::new(OpProgress::default());
            match self.shell.undo_tracked(&undo, self.owner, &progress) {
                Ok(_) => {}
                Err(ShellError::Items { failed }) => left.extend(failed),
                Err(e) => {
                    log::warn!("a rename wasn't taken back: {e}");
                    return Err(e);
                }
            }
        }
        if left.is_empty() {
            return result;
        }
        log::warn!("a rename wasn't taken back for {} item(s)", left.len());
        if let Err(ShellError::Items { failed }) = result {
            left.splice(0..0, failed);
        }
        Err(ShellError::Items { failed: left })
    }
}

/// `result` with the failures of items that stepped aside named by the paths the user knows.
fn with_own_paths(
    result: Result<OpOutcome, ShellError>,
    sources: &[PathBuf],
    items: &[(PathBuf, String)],
) -> Result<OpOutcome, ShellError> {
    let Err(ShellError::Items { mut failed }) = result else {
        return result;
    };
    for failure in &mut failed {
        if let Some(ix) = sources.iter().position(|path| *path == failure.path) {
            failure.path.clone_from(&items[ix].0);
        }
    }
    Err(ShellError::Items { failed })
}

/// Takes every item from where the second step left it (`last`, under the names of `sources`) to
/// the name it had before the first. An item that step passed over (it was gone) is not in it.
fn whole_undo(items: &[(PathBuf, String)], sources: &[PathBuf], last: Option<Undo>) -> Undo {
    let Some(Undo::PutBack(reached)) = last else {
        return Undo::PutBack(Vec::new());
    };
    let back = reached.into_iter().filter_map(|item| {
        let source = item.parent.join(&item.name);
        let ix = sources.iter().position(|path| *path == source)?;
        let name = items[ix].0.file_name()?.to_string_lossy().into_owned();
        Some(PutBack { name, ..item })
    });
    Undo::PutBack(back.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(of: &[(&str, &str)]) -> Items {
        of.iter()
            .map(|(from, to)| (Path::new("dir").join(from), (*to).to_owned()))
            .collect()
    }

    #[test]
    fn only_names_that_others_still_have_need_two_steps() {
        assert!(!needed(&items(&[("a.png", "s1.png"), ("b.png", "s2.png")])));
        assert!(!needed(&items(&[("a.png", "A.png")])), "letter case alone");
        assert!(needed(&items(&[("a", "b"), ("b", "a")])));
        assert_eq!(in_the_way(&items(&[("a", "B"), ("b", "c")])), [1]);
    }

    #[test]
    fn a_name_to_step_aside_under_keeps_the_end_of_a_long_one() {
        let long = format!("{}.png", "é".repeat(120));
        let name = aside(&long);
        assert!(name.len() < 255 && name.ends_with("é.png"), "{name}");
        assert_ne!(aside("a.png"), aside("a.png"));
    }

    /// Real files, renamed by the system's own file operations.
    #[cfg(target_os = "linux")]
    mod real {
        use super::*;

        struct Folder(tempfile::TempDir);

        impl Folder {
            /// A folder whose files hold their own first names.
            fn with(names: &[&str]) -> Self {
                let dir = tempfile::tempdir().unwrap();
                for name in names {
                    std::fs::write(dir.path().join(name), name).unwrap();
                }
                Self(dir)
            }

            fn rename(&self, of: &[(&str, &str)]) -> Ran {
                let items: Items = of
                    .iter()
                    .map(|(from, to)| (self.0.path().join(from), (*to).to_owned()))
                    .collect();
                let staged = StagedRename {
                    shell: &crate::platform::SystemShell,
                    fs: &arke_core::RealFs,
                    owner: None,
                };
                staged.run(&items, &Arc::default())
            }

            /// "name=content" of every file, sorted.
            fn files(&self) -> Vec<String> {
                let mut files: Vec<String> = std::fs::read_dir(self.0.path())
                    .unwrap()
                    .map(|entry| {
                        let path = entry.unwrap().path();
                        format!(
                            "{}={}",
                            path.file_name().unwrap().to_string_lossy(),
                            std::fs::read_to_string(&path).unwrap_or_default()
                        )
                    })
                    .collect();
                files.sort();
                files
            }
        }

        #[test]
        fn files_trade_names() {
            let folder = Folder::with(&["s1", "s2", "s3", "s4"]);
            let (result, undo) = folder.rename(&[("s4", "s2"), ("s2", "s3"), ("s3", "s4")]);
            assert!(matches!(result, Ok(OpOutcome::Done)), "{result:?}");
            assert_eq!(folder.files(), ["s1=s1", "s2=s4", "s3=s2", "s4=s3"]);
            let Some(Undo::PutBack(back)) = undo else {
                panic!("no undo")
            };
            let pairs: Vec<(String, &str)> = back
                .iter()
                .map(|item| {
                    let now = Path::new(&item.now).file_name().unwrap();
                    (now.to_string_lossy().into_owned(), item.name.as_str())
                })
                .collect();
            assert_eq!(
                pairs,
                [
                    ("s2".to_owned(), "s4"),
                    ("s3".to_owned(), "s2"),
                    ("s4".to_owned(), "s3")
                ]
            );
        }

        #[test]
        fn nothing_is_renamed_onto_another_file() {
            let folder = Folder::with(&["a", "b", "other"]);
            let before = folder.files();
            let (result, undo) = folder.rename(&[("a", "b"), ("b", "other")]);
            assert!(matches!(result, Err(ShellError::Items { .. })));
            assert!(undo.is_none());
            assert_eq!(folder.files(), before);
        }

        #[test]
        fn one_failure_takes_the_others_back() {
            let folder = Folder::with(&["a", "b"]);
            let before = folder.files();
            // A name longer than the file system takes.
            let long = "x".repeat(300);
            let (result, undo) = folder.rename(&[("a", "b"), ("b", &long)]);
            assert!(result.is_err() && undo.is_none(), "{result:?}");
            assert_eq!(folder.files(), before);
        }

        #[test]
        fn a_file_that_is_gone_is_passed_over() {
            let folder = Folder::with(&["a", "b"]);
            let (result, undo) = folder.rename(&[("a", "b"), ("b", "a"), ("gone", "c")]);
            assert!(matches!(result, Ok(OpOutcome::Done)), "{result:?}");
            assert_eq!(folder.files(), ["a=b", "b=a"]);
            assert_eq!(undo.map(|undo| undo.len()), Some(2));
        }
    }
}
