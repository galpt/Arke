//! "Rename by order" on real files, with the system's own renames: dragging rows, the bar, undo
//! and redo. Linux only, where the tests can use them without a desktop.

use std::path::Path;

use gpui::{Modifiers, MouseButton, Pixels, Point, point, px};

use super::*;

/// A folder of files, the pane on it, and what the files hold.
struct Case<'a> {
    dir: tempfile::TempDir,
    view: Entity<Explorer>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Case<'a> {
    /// Opens a folder whose files hold their own first names.
    fn open(cx: &'a mut TestAppContext, names: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in names {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        let services = Services {
            fs: Arc::new(arke_core::RealFs),
            shell: Arc::new(crate::platform::SystemShell),
            remotes: crate::remote_shell::test_remotes(),
        };
        let start = dir.path().to_str().unwrap().to_owned();
        let (view, cx) = setup_services(cx, services, &start);
        wait_until(cx, &view, "load", loaded(&start));
        Self { dir, view, cx }
    }

    /// Turns the mode on.
    fn arrange(&mut self) {
        self.cx.simulate_keystrokes("ctrl-shift-r");
        self.cx.run_until_parked();
        assert!(self.view.update(self.cx, |v, _| v.ordering_on()));
    }

    /// The rows, top to bottom.
    fn rows(&mut self) -> Vec<String> {
        self.view.update(self.cx, |v, _| {
            let view = v.view().unwrap();
            view.iter().map(|e| e.name.to_string()).collect()
        })
    }

    /// "name=what it held at the start" of every file, sorted.
    fn files(&self) -> Vec<String> {
        let mut files: Vec<String> = std::fs::read_dir(self.dir.path())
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

    /// Waits until the folder and the rows are `files`, and nothing runs any more.
    fn wait_for(&mut self, files: &[&str]) {
        let names: Vec<&str> = files.iter().filter_map(|f| f.split('=').next()).collect();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.cx.run_until_parked();
            let idle = self.view.update(self.cx, |v, _| v.running.count() == 0);
            let (on_disk, rows) = (self.files(), self.rows());
            if idle && on_disk == files && rows == names {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "wanted {files:?}, got {on_disk:?} shown as {rows:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn move_to(&mut self, at: Point<Pixels>) {
        self.cx
            .simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Drags row `from` onto the lower half of row `onto`, or the upper half.
    fn drag(&mut self, from: &'static str, onto: &'static str, lower: bool) {
        let start = self.cx.debug_bounds(from).unwrap().center();
        let bounds = self.cx.debug_bounds(onto).unwrap();
        let quarter = bounds.size.height / 4.;
        let offset = if lower { quarter } else { -quarter };
        let end = bounds.center() + point(px(0.), offset);
        self.cx
            .simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        self.move_to(start + point(px(0.), px(8.)));
        self.move_to(end);
        self.cx
            .simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        self.cx.run_until_parked();
    }

    fn click(&mut self, selector: &'static str) {
        let at = self.cx.debug_bounds(selector).unwrap().center();
        self.cx.simulate_click(at, Modifiers::none());
        self.cx.run_until_parked();
    }
}

#[gpui::test]
fn a_file_dropped_below_another_takes_the_next_number(cx: &mut TestAppContext) {
    let mut case = Case::open(cx, &["s1.png", "s2.png", "s3.png", "s4.png", "note.txt"]);
    case.arrange();
    // The pictures, and the prefix their names have already.
    assert_eq!(case.rows(), ["s1.png", "s2.png", "s3.png", "s4.png"]);
    case.drag("row-3", "row-0", true);
    let moved = [
        "note.txt=note.txt",
        "s1.png=s1.png",
        "s2.png=s4.png",
        "s3.png=s2.png",
        "s4.png=s3.png",
    ];
    let wait = |case: &mut Case, files: &[&str]| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while case.files() != files || case.rows().len() != 4 {
            case.cx.run_until_parked();
            assert!(Instant::now() < deadline, "{:?}", case.files());
            std::thread::sleep(Duration::from_millis(5));
        }
        case.cx.run_until_parked();
    };
    wait(&mut case, &moved);
    assert_eq!(case.rows(), ["s1.png", "s2.png", "s3.png", "s4.png"]);
    let original = [
        "note.txt=note.txt",
        "s1.png=s1.png",
        "s2.png=s2.png",
        "s3.png=s3.png",
        "s4.png=s4.png",
    ];
    case.cx.simulate_keystrokes("ctrl-z");
    wait(&mut case, &original);
    case.cx.simulate_keystrokes("ctrl-y");
    wait(&mut case, &moved);
}

#[gpui::test]
fn without_renaming_on_drop_the_button_renames(cx: &mut TestAppContext) {
    let mut case = Case::open(cx, &["a.png", "b.png", "c.png"]);
    case.arrange();
    // No common prefix, so the keyboard is in its box.
    case.cx.simulate_input("s*_e*_");
    case.click("order-on-drop");
    case.drag("row-0", "row-2", true);
    assert_eq!(case.rows(), ["b.png", "c.png", "a.png"]);
    assert_eq!(case.files(), ["a.png=a.png", "b.png=b.png", "c.png=c.png"]);
    case.click("order-rename");
    let renamed = ["s1_e1_.png=b.png", "s2_e2_.png=c.png", "s3_e3_.png=a.png"];
    case.wait_for(&renamed);
    // Undone, the files are still in the order they were dragged into.
    case.cx.simulate_keystrokes("ctrl-z");
    let deadline = Instant::now() + Duration::from_secs(20);
    while case.rows() != ["b.png", "c.png", "a.png"] {
        case.cx.run_until_parked();
        assert!(Instant::now() < deadline, "{:?}", case.rows());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(case.files(), ["a.png=a.png", "b.png=b.png", "c.png=c.png"]);
}

#[gpui::test]
fn the_keyboard_moves_files_and_escape_ends_it(cx: &mut TestAppContext) {
    let mut case = Case::open(cx, &["s1.png", "s2.png", "s3.png"]);
    case.arrange();
    case.cx.simulate_keystrokes("end alt-shift-up");
    case.wait_for(&["s1.png=s1.png", "s2.png=s3.png", "s3.png=s2.png"]);
    // The file moved is still the one selected, under its new name.
    case.cx.simulate_keystrokes("alt-shift-up");
    case.wait_for(&["s1.png=s3.png", "s2.png=s1.png", "s3.png=s2.png"]);
    case.cx.simulate_keystrokes("escape");
    case.cx.run_until_parked();
    assert!(!case.view.update(case.cx, |v, _| v.ordering_on()));
}

#[gpui::test]
fn a_name_another_file_has_is_not_given(cx: &mut TestAppContext) {
    let mut case = Case::open(cx, &["a.png", "b.png", "s2.png"]);
    case.cx.simulate_keystrokes("home shift-down");
    case.arrange();
    assert_eq!(case.rows(), ["a.png", "b.png"], "the selected files alone");
    case.cx.simulate_input("s");
    case.drag("row-1", "row-0", false);
    case.cx.run_until_parked();
    assert_eq!(case.rows(), ["b.png", "a.png"], "moved, but not renamed");
    assert_eq!(
        case.files(),
        ["a.png=a.png", "b.png=b.png", "s2.png=s2.png"]
    );
}

#[gpui::test]
fn files_added_to_the_folder_join_and_another_folder_ends_it(cx: &mut TestAppContext) {
    let mut case = Case::open(cx, &["s1.png", "s2.png"]);
    std::fs::create_dir(case.dir.path().join("sub")).unwrap();
    case.arrange();
    std::fs::write(case.dir.path().join("a-new.jpg"), "a-new.jpg").unwrap();
    let wanted = ["s1.png", "s2.png", "a-new.jpg"];
    let deadline = Instant::now() + Duration::from_secs(20);
    while case.rows() != wanted {
        case.cx.run_until_parked();
        assert!(Instant::now() < deadline, "{:?}", case.rows());
        std::thread::sleep(Duration::from_millis(5));
    }
    let sub: &Path = &case.dir.path().join("sub");
    case.view.update(case.cx, |v, cx| {
        v.navigate(sub.to_path_buf(), arke_core::NavKind::New, cx);
    });
    wait_until(case.cx, &case.view, "ended", |v| !v.ordering_on());
}
