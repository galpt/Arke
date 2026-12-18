//! "Rename by order": the files of a folder in an order the user drags them into, each named by
//! its place (`arke_core::rename_order`).
//!
//! While it is on, the list shows the files arranged ([`Arrangement`]) in their order instead of
//! the folder's, with the name each is to get, and a bar above it holds the prefix, the suffix
//! and the first number (`ordering/bar.rs`). Dropping a file between two others renames them all
//! at once, as one operation that Ctrl+Z undoes; with that switched off, the Rename button does.
//!
//! - It works on the selected files, or on the folder's pictures and videos when one or none is
//!   selected; then the ones that come to the folder later join at the end.
//! - The names trade places (`staged_rename.rs`), so the order is followed by name: when a rename
//!   is done, every file keeps its place under its new name. While one runs, and for a moment
//!   after it, what the folder lists may be halfway, so it is not looked at.
//! - Going to another folder, searching, filtering and the views without rows or tiles end it.

mod arrangement;
mod bar;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as Atomic};
use std::time::{Duration, Instant, SystemTime};

use arke_core::filetype::{FileKind, file_kind};
use arke_core::path::NameError;
use arke_core::rename_order::{DIGITS_MAX, Pattern, PlanError, common_prefix, plan};
use arke_core::{DirModel, Entry};
use gpui::{
    App, Context, Entity, KeyBinding, SharedString, Subscription, Window, actions, prelude::*,
};
use rust_i18n::t;

use self::arrangement::{Arrangement, Cause, Renames, rename_all};
use super::media_facts::MediaFacts;
use super::ops::OpFollowUp;
use super::{AppEvent, Explorer, ViewMode, same_folder, spawn_thread};
use crate::shell::FileOp;
use crate::text_input::{InputEvent, TextInput};

/// How long after an operation the folder's change notices may still tell of its middle.
const SETTLE: Duration = Duration::from_millis(1000);
/// Files whose facts are sent at once.
const FACTS_BATCH: usize = 32;

actions!(
    explorer,
    [
        /// Turns "Rename by order" on for the files selected, or off.
        RenameInOrder,
        /// Moves the selected files one place up in the order.
        OrderEarlier,
        /// Moves the selected files one place down in the order.
        OrderLater,
    ]
);

pub(super) fn bind_keys(cx: &mut App) {
    // As everywhere an order is changed with the keyboard (`key_reorder.rs`).
    let list = Some("FileOrder");
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-r", RenameInOrder, Some("Explorer")),
        KeyBinding::new("alt-shift-up", OrderEarlier, list),
        KeyBinding::new("alt-shift-left", OrderEarlier, list),
        KeyBinding::new("alt-shift-down", OrderLater, list),
        KeyBinding::new("alt-shift-right", OrderLater, list),
    ]);
}

/// Why there are no new names.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Problem {
    /// Nothing typed yet.
    NoPattern,
    /// The first number or the number of digits is not one.
    Number,
    Name(NameError),
    Taken(String),
}

impl From<PlanError> for Problem {
    fn from(error: PlanError) -> Self {
        match error {
            PlanError::Name(error) => Self::Name(error),
            PlanError::Taken(name) => Self::Taken(name),
        }
    }
}

impl Problem {
    fn text(&self) -> String {
        match self {
            Self::NoPattern => t!("ordering.no_pattern").into_owned(),
            Self::Number => t!("ordering.bad_number", max = DIGITS_MAX).into_owned(),
            Self::Name(error) => error.to_string(),
            Self::Taken(name) => t!("ordering.taken", name = name).into_owned(),
        }
    }
}

/// The text boxes of the bar.
struct Fields {
    prefix: Entity<TextInput>,
    suffix: Entity<TextInput>,
    start: Entity<TextInput>,
    digits: Entity<TextInput>,
}

impl Fields {
    fn new(prefix: &str, cx: &mut Context<Explorer>) -> Self {
        let mut field = |text: &str, hint: &str| {
            let (text, hint) = (text.to_owned(), SharedString::from(hint.to_owned()));
            cx.new(|cx| {
                let mut input = TextInput::new(hint, cx).key_stop();
                input.set_text(text, cx);
                input
            })
        };
        Self {
            prefix: field(prefix, "s*_e*_*"),
            suffix: field("", ""),
            start: field("1", "1"),
            digits: field("1", "1"),
        }
    }

    const fn all(&self) -> [&Entity<TextInput>; 4] {
        [&self.prefix, &self.suffix, &self.start, &self.digits]
    }

    fn pattern(&self, cx: &App) -> Result<Pattern, Problem> {
        let text = |input: &Entity<TextInput>| input.read(cx).text().trim().to_owned();
        let start = text(&self.start).parse().ok().ok_or(Problem::Number)?;
        let digits = text(&self.digits)
            .parse()
            .ok()
            .filter(|digits| (1..=DIGITS_MAX).contains(digits))
            .ok_or(Problem::Number)?;
        // Spaces at the start and the end are the user's own here.
        let (prefix, suffix) = (self.prefix.read(cx), self.suffix.read(cx));
        Pattern::new(prefix.text(), suffix.text(), start, digits).ok_or(Problem::NoPattern)
    }
}

/// What was read of a file, and which version of it.
struct Known {
    modified: Option<SystemTime>,
    bytes: u64,
    /// `None` while it is being read, and for what is not a picture or a video.
    facts: Option<MediaFacts>,
}

impl Known {
    const fn unread(entry: &Entry) -> Self {
        Self {
            modified: entry.modified,
            bytes: entry.size,
            facts: None,
        }
    }

    fn fits(&self, entry: &Entry) -> bool {
        self.modified == entry.modified && self.bytes == entry.size
    }
}

/// What a reader found of a file.
pub(crate) type FoundFacts = (Entry, Option<MediaFacts>);

/// The rename running for the mode.
struct Running {
    op: FileOp,
    /// What was selected, to select it again under its new names.
    selected: Vec<Arc<str>>,
}

/// The mode, while it is on.
pub(super) struct Ordering {
    dir: PathBuf,
    /// All the pictures and videos of the folder, also the ones that come later.
    whole: bool,
    arrangement: Arrangement,
    fields: Fields,
    /// Rename as soon as a file is dropped.
    on_drop: bool,
    /// The new names, in order.
    names: Result<Vec<String>, Problem>,
    /// The names of the folder's other files.
    others: Vec<String>,
    running: Option<Running>,
    /// Files were moved while a rename ran: the order before that, to rename again.
    again: Option<Vec<Arc<str>>>,
    /// The folder's listing looked at last.
    synced: Option<(arke_core::Gen, u64)>,
    /// Its notices may tell of the middle of a rename until then.
    settles: Option<Instant>,
    /// The user sorted the list: the files take that order once the list has it.
    resort: bool,
    /// Where a dragged file would land: before the file at this place.
    gap: Option<usize>,
    facts: HashMap<Arc<str>, Known>,
    /// Stops the readers when the mode ends.
    cancel: Arc<AtomicBool>,
    /// The view it was turned on from, when that one has no order to show.
    came_from: Option<ViewMode>,
    _subscriptions: Vec<Subscription>,
}

impl Drop for Ordering {
    fn drop(&mut self) {
        self.cancel.store(true, Atomic::Relaxed);
    }
}

impl Ordering {
    fn refresh_names(&mut self, cx: &App) {
        let files = self.arrangement.files();
        let old: Vec<&str> = files.iter().map(|e| &*e.name).collect();
        self.names = self.fields.pattern(cx).and_then(|pattern| {
            let others = self.others.iter().map(String::as_str);
            plan(&old, &pattern, others).map_err(Problem::from)
        });
    }

    /// The files whose names change, with the new ones; empty while there are none to give.
    fn renames(&self) -> Renames {
        let Ok(names) = &self.names else {
            return Vec::new();
        };
        let files = self.arrangement.files().iter();
        files
            .zip(names)
            .filter(|(file, new)| *file.name != **new)
            .map(|(file, new)| (Arc::clone(&file.name), Arc::from(new.as_str())))
            .collect()
    }

    /// Takes the folder as `model` lists it.
    fn sync(&mut self, model: &DirModel) {
        let whole = self.whole;
        self.arrangement
            .sync(&model.entries, |entry| whole && is_media(entry));
        let files = self.arrangement.files();
        let own: std::collections::HashSet<&str> = files.iter().map(|e| &*e.name).collect();
        self.others = model
            .entries
            .iter()
            .filter(|e| !own.contains(&*e.name))
            .map(|e| e.name.to_string())
            .collect();
        self.synced = Some((model.generation, model.version));
    }

    /// The files nothing was read of yet, marked as being read.
    fn unread(&mut self) -> Vec<Entry> {
        let facts = &mut self.facts;
        let files = self.arrangement.files().iter();
        let unread: Vec<Entry> = files
            .filter(|e| !facts.get(&e.name).is_some_and(|k| k.fits(e)))
            .cloned()
            .collect();
        for entry in &unread {
            facts.insert(Arc::clone(&entry.name), Known::unread(entry));
        }
        unread
    }

    fn follow(&mut self, renames: &Renames, cause: Cause) {
        self.arrangement.follow(renames, cause);
        if let Some(before) = &mut self.again {
            rename_all(before, renames);
        }
        // Taken out first: the names trade places.
        let moved: Vec<(Arc<str>, Known)> = renames
            .iter()
            .filter_map(|(old, new)| Some((Arc::clone(new), self.facts.remove(old)?)))
            .collect();
        self.facts.extend(moved);
    }
}

fn is_media(entry: &Entry) -> bool {
    matches!(file_kind(entry), FileKind::Image | FileKind::Video)
}

/// Whether `mode` shows the files in an order of their own.
const fn shows_order(mode: ViewMode) -> bool {
    matches!(mode, ViewMode::Details | ViewMode::Icons)
}

impl Explorer {
    /// The files arranged, in their order, while the mode is on.
    pub(super) fn ordered_view(&self) -> Option<Arc<Vec<Entry>>> {
        let ordering = self.ordering.as_ref()?;
        Some(Arc::clone(ordering.arrangement.files()))
    }

    /// Whether "Rename by order" is on.
    pub(crate) const fn ordering_on(&self) -> bool {
        self.ordering.is_some()
    }

    pub(super) fn rename_in_order(
        &mut self,
        _: &RenameInOrder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ordering_on() {
            self.end_ordering(cx);
            return;
        }
        let Some(dir) = self.current_path().map(Path::to_path_buf) else {
            return;
        };
        if self.search.mode || self.refused_in_archive(&dir, cx) {
            return;
        }
        let (files, whole) = self.files_to_arrange();
        if files.is_empty() {
            self.notice.text = Some(t!("ordering.no_files").into_owned());
            cx.notify();
            return;
        }
        self.reset_filter(cx);
        let came_from = (!shows_order(self.view_mode)).then_some(self.view_mode);
        if came_from.is_some() {
            self.set_view_mode(ViewMode::Details, cx);
        }
        let names: Vec<&str> = files.iter().map(|e| &*e.name).collect();
        let prefix = match common_prefix(&names) {
            // Numbers alone: the number is the whole name.
            Some("") => "*",
            Some(prefix) => prefix,
            None => "",
        };
        let fields = Fields::new(prefix, cx);
        let subscriptions =
            fields
                .all()
                .map(|input| {
                    cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                        match event {
                            InputEvent::Changed => this.refresh_order_names(cx),
                            InputEvent::Confirm => this.rename_to_order(cx),
                            InputEvent::Cancel => window.focus(&this.list_focus, cx),
                        }
                    })
                })
                .into();
        let focus = fields.prefix.clone();
        let mut ordering = Box::new(Ordering {
            dir,
            whole,
            arrangement: Arrangement::new(files),
            fields,
            on_drop: true,
            names: Err(Problem::NoPattern),
            others: Vec::new(),
            running: None,
            again: None,
            synced: None,
            settles: None,
            resort: false,
            gap: None,
            facts: HashMap::new(),
            cancel: Arc::default(),
            came_from,
            _subscriptions: subscriptions,
        });
        if let Some(model) = &self.model {
            ordering.sync(model);
        }
        ordering.refresh_names(cx);
        self.ordering = Some(ordering);
        self.tree_clear();
        self.marquee = None;
        // What was selected is the list now; left selected, all of it would move with any file.
        self.selection.clear();
        self.resolve_cursor();
        if prefix_is_missing(self.ordering.as_deref(), cx) {
            focus.update(cx, TextInput::select_all_text);
            let focus = gpui::Focusable::focus_handle(focus.read(cx), cx);
            window.focus(&focus, cx);
        } else {
            window.focus(&self.list_focus, cx);
        }
        cx.notify();
    }

    /// The files the mode starts with, in the order the list has them, and whether they are the
    /// folder's: several selected ones, or else its pictures and videos (all its files when it
    /// has none).
    fn files_to_arrange(&self) -> (Vec<Entry>, bool) {
        let Some(view) = self.view() else {
            return (Vec::new(), false);
        };
        // A tree's rows inside a folder are named by their path.
        let here = |e: &&Entry| !e.is_dir_like() && arke_core::tree::parent(&e.name).is_none();
        let pick = |take: &dyn Fn(&Entry) -> bool| -> Vec<Entry> {
            view.iter()
                .filter(here)
                .filter(|e| take(e))
                .cloned()
                .collect()
        };
        let selected = pick(&|e| self.selection.contains(&e.name));
        if selected.len() > 1 {
            return (selected, false);
        }
        let media = pick(&is_media);
        if media.is_empty() {
            (pick(&|_| true), false)
        } else {
            // What a filter leaves out was left out on purpose.
            (media, !self.is_filtering())
        }
    }

    pub(super) fn end_ordering(&mut self, cx: &mut Context<Self>) {
        let Some(ordering) = self.ordering.take() else {
            return;
        };
        if let Some(mode) = ordering.came_from
            && self.view_mode == ViewMode::Details
        {
            self.set_view_mode(mode, cx);
        }
        self.resolve_cursor();
        cx.notify();
    }

    /// Before each render: ends the mode when the list shows something else, and takes what
    /// changed in the folder.
    pub(super) fn sync_ordering(&mut self, cx: &mut Context<Self>) {
        let Some(ordering) = &self.ordering else {
            return;
        };
        let here = self
            .current_path()
            .is_some_and(|path| same_folder(path, &ordering.dir));
        if !here || self.search.mode || self.is_filtering() || !shows_order(self.view_mode) {
            self.end_ordering(cx);
            return;
        }
        let busy = self.running.count() > 0;
        let dragging = cx.has_active_drag();
        let (Some(model), Some(ordering)) = (&self.model, &mut self.ordering) else {
            return;
        };
        if !dragging {
            // Let go outside the list, or with Escape.
            ordering.gap = None;
        }
        if busy || ordering.settles.is_some_and(|at| Instant::now() < at) {
            return;
        }
        if model.complete && ordering.synced != Some((model.generation, model.version)) {
            ordering.sync(model);
            ordering.refresh_names(cx);
            if ordering.arrangement.files().is_empty() {
                self.end_ordering(cx);
                return;
            }
            self.resolve_cursor();
        }
        self.read_order_facts(cx);
    }

    /// Reads what the files are by their content, off the UI thread.
    fn read_order_facts(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.ordering.as_ref().map(|o| o.dir.clone()) else {
            return;
        };
        // Not from a server: it would read every file there, as thumbnails would.
        if !self.media_ok(&dir, cx) {
            return;
        }
        let Some(ordering) = &mut self.ordering else {
            return;
        };
        let files = ordering.unread();
        if files.is_empty() {
            return;
        }
        let cancel = Arc::clone(&ordering.cancel);
        let fs = Arc::clone(&self.services.fs);
        let tx = self.events_tx.clone();
        spawn_thread("order-facts", move || {
            for batch in files.chunks(FACTS_BATCH) {
                if cancel.load(Atomic::Relaxed) {
                    return;
                }
                let found = batch
                    .iter()
                    .map(|entry| {
                        let path = dir.join(&*entry.name);
                        (entry.clone(), MediaFacts::read(fs.as_ref(), &path, entry))
                    })
                    .collect();
                let dir = dir.clone();
                if tx.send(AppEvent::OrderFacts { dir, found }).is_err() {
                    return;
                }
            }
        });
    }

    pub(super) fn order_facts_arrived(
        &mut self,
        dir: &Path,
        found: Vec<FoundFacts>,
        cx: &mut Context<Self>,
    ) {
        let Some(ordering) = self.ordering.as_mut().filter(|o| o.dir == *dir) else {
            return;
        };
        for (entry, facts) in found {
            // Renamed meanwhile: the name may be another file's now, which is read on its own.
            let known = ordering.facts.get_mut(&entry.name);
            if let Some(known) = known.filter(|known| known.fits(&entry)) {
                known.facts = facts;
            }
        }
        cx.notify();
    }

    fn refresh_order_names(&mut self, cx: &mut Context<Self>) {
        if let Some(ordering) = &mut self.ordering {
            ordering.refresh_names(cx);
            cx.notify();
        }
    }

    /// The user sorted the list while the mode is on: the files take its order, if it has it
    /// already.
    pub(super) fn order_by_sort(&mut self, asked: bool, cx: &mut Context<Self>) {
        let sort = self.list_sort();
        let (Some(model), Some(ordering)) = (&self.model, &mut self.ordering) else {
            return;
        };
        ordering.resort |= asked;
        if ordering.resort && model.sorted_by == sort {
            ordering.resort = false;
            ordering
                .arrangement
                .arrange(model.entries.iter().map(|e| &*e.name));
            ordering.refresh_names(cx);
            self.resolve_cursor();
            cx.notify();
        }
    }

    /// The names that move with `name`: the selected ones if it is one of them.
    fn moved_with(&self, name: &str) -> Vec<Arc<str>> {
        if self.selection.contains(name) {
            self.selection.names().cloned().collect()
        } else {
            vec![name.into()]
        }
    }

    /// Moves the files `names` to `gap` of the order, and renames the files if that is to happen
    /// at once.
    fn place_in_order(&mut self, names: &[Arc<str>], gap: usize, cx: &mut Context<Self>) {
        let Some(ordering) = &mut self.ordering else {
            return;
        };
        let before = ordering.arrangement.names();
        let picked = |name: &str| names.iter().any(|n| **n == *name);
        if !ordering.arrangement.move_to(picked, gap) {
            return;
        }
        ordering.refresh_names(cx);
        let rename = ordering.on_drop;
        self.resolve_cursor();
        cx.notify();
        if rename {
            self.start_order_rename(before, cx);
        }
    }

    pub(super) fn order_earlier(
        &mut self,
        _: &OrderEarlier,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_in_order(false, cx);
    }

    pub(super) fn order_later(&mut self, _: &OrderLater, _: &mut Window, cx: &mut Context<Self>) {
        self.step_in_order(true, cx);
    }

    /// Moves the selected files one place, with the keyboard.
    fn step_in_order(&mut self, later: bool, cx: &mut Context<Self>) {
        let Some(view) = self.ordered_view() else {
            return;
        };
        let picked = |e: &Entry| self.selection.contains(&e.name);
        let gap = if later {
            view.iter().rposition(picked).map(|last| last + 2)
        } else {
            view.iter()
                .position(picked)
                .and_then(|first| first.checked_sub(1))
        };
        let Some(gap) = gap.filter(|gap| *gap <= view.len()) else {
            return;
        };
        let names: Vec<Arc<str>> = self.selection.names().cloned().collect();
        self.place_in_order(&names, gap, cx);
        if let Some(ix) = self.cursor {
            self.scroll_to_index(ix, gpui::ScrollStrategy::Nearest);
        }
    }

    /// The Rename button: names the files by the order they are in.
    fn rename_to_order(&mut self, cx: &mut Context<Self>) {
        if let Some(before) = self.ordering.as_ref().map(|o| o.arrangement.names()) {
            self.start_order_rename(before, cx);
        }
    }

    /// Renames the files as the order says. `before`: the order an undo brings back.
    fn start_order_rename(&mut self, before: Vec<Arc<str>>, cx: &mut Context<Self>) {
        let Some(ordering) = &mut self.ordering else {
            return;
        };
        if ordering.running.is_some() {
            ordering.again.get_or_insert(before);
            return;
        }
        let renames = ordering.renames();
        if renames.is_empty() {
            return;
        }
        ordering.arrangement.record(&renames, before);
        let items = renames
            .iter()
            .map(|(old, new)| (ordering.dir.join(&**old), new.to_string()))
            .collect();
        let op = FileOp::RenameMany { items };
        ordering.running = Some(Running {
            op: op.clone(),
            selected: self.selection.names().cloned().collect(),
        });
        let follow = OpFollowUp::in_folder(ordering.dir.clone());
        self.run_op(op, follow, cx);
    }

    /// An operation of this pane ended. `renamed`: what it renamed, from which path to which;
    /// `op`: the operation, unless it was an undo; `redone`: it was done again.
    pub(super) fn order_after_op(
        &mut self,
        renamed: &[(PathBuf, PathBuf)],
        op: Option<&FileOp>,
        redone: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(ordering) = &mut self.ordering else {
            return;
        };
        let name_in = |path: &Path| {
            path.parent()
                .filter(|parent| same_folder(parent, &ordering.dir))
                .and_then(|_| path.file_name())
                .map(|name| Arc::<str>::from(name.to_string_lossy().as_ref()))
        };
        let pairs: Renames = renamed
            .iter()
            .filter_map(|(old, new)| Some((name_in(old)?, name_in(new)?)))
            .collect();
        let own = ordering.running.take_if(|running| Some(&running.op) == op);
        if pairs.is_empty() {
            if own.is_some() {
                // It failed, which a toast says: the order stays, to try again.
                ordering.arrangement.forget_last();
                ordering.again = None;
            }
            return;
        }
        let cause = match op {
            None => Cause::Undo,
            Some(_) if redone => Cause::Redo,
            Some(_) => Cause::Rename,
        };
        ordering.follow(&pairs, cause);
        ordering.refresh_names(cx);
        ordering.settles = Some(Instant::now() + SETTLE);
        ordering.synced = None;
        let again = ordering.again.take();
        let mut selected = own.map_or_else(
            || self.selection.names().cloned().collect(),
            |running| running.selected,
        );
        if !selected.is_empty() {
            rename_all(&mut selected, &pairs);
            self.selection.select_names(selected);
        }
        self.resolve_cursor();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            // The next frame looks at the folder.
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
        if let Some(before) = again {
            self.start_order_rename(before, cx);
        }
    }
}

/// Whether there is no pattern to start with, so the keyboard goes to its box.
fn prefix_is_missing(ordering: Option<&Ordering>, cx: &App) -> bool {
    ordering.is_some_and(|o| o.fields.prefix.read(cx).text().is_empty())
}
