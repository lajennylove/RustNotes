//! Editor end-to-end tests: a headless window with the real shell and
//! editor, driven by keystrokes, checking the note's text and which
//! elements Live Preview shows as source (Markdown) or as their view.

use super::{Prepared, Shell};
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use std::ops::Range;
use std::sync::Arc;

struct Harness {
    cx: VisualTestContext,
    shell: Entity<Shell>,
    _dir: tempfile::TempDir,
}

const NOTE: &str = "Note.md";

impl Harness {
    /// A vault with one note, `text`, open in Live Preview.
    fn new(text: &str, cx: &mut TestAppContext) -> Harness {
        Self::build(text, false, cx)
    }

    /// With the embedded MCP server, so file actions work.
    fn with_server(text: &str, cx: &mut TestAppContext) -> Harness {
        Self::build(text, true, cx)
    }

    fn build(text: &str, with_server: bool, cx: &mut TestAppContext) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".obsidian")).unwrap();
        std::fs::write(dir.path().join(NOTE), text).unwrap();
        let vault = vault::Vault::open(dir.path()).unwrap();
        let (server, live) = if with_server {
            let server = mcp::Server::with_options(
                vec![(super::files::VAULT_ID.into(), dir.path().to_path_buf())],
                live::Options::default(),
            )
            .unwrap();
            server.recover_in_background();
            let live = server.live(super::files::VAULT_ID).unwrap();
            (Some(Arc::new(server)), live)
        } else {
            let live = live::LiveVault::open(dir.path(), live::Options::default()).unwrap();
            (None, Arc::new(live))
        };
        let prepared = Prepared {
            vault,
            source_mode: false,
            hotkeys: None,
            session_file: None,
            session: None,
            recovery: None,
            server,
            live,
            warning: None,
        };
        cx.update(|cx| {
            gpui_component::init(cx);
            super::theme::init(cx);
            super::init(cx);
        });
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Shell::new(prepared, window, cx));
            gpui_component::Root::new(view, window, cx)
        });
        let root = window.root(cx).unwrap();
        let shell = cx.read(|cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        shell.update_in(&mut cx, |s, window, cx| s.open(NOTE, false, window, cx));
        cx.run_until_parked();
        Harness {
            cx,
            shell,
            _dir: dir,
        }
    }

    fn editor(&mut self) -> Entity<gpui_component::input::EditorState> {
        self.cx
            .read(|cx| self.shell.read(cx).docs[NOTE].editor.clone())
    }

    fn text(&mut self) -> String {
        let editor = self.editor();
        self.cx.read(|cx| editor.read(cx).value().to_string())
    }

    fn cursor(&mut self) -> usize {
        let editor = self.editor();
        self.cx.read(|cx| editor.read(cx).selected_range().start)
    }

    /// Puts the cursor at byte `at`.
    fn place(&mut self, at: usize) {
        let editor = self.editor();
        editor.update_in(&mut self.cx, |e, window, cx| {
            e.focus(window, cx);
            e.set_selected_range(at..at, cx);
        });
        self.cx.run_until_parked();
    }

    /// Puts the cursor right after the first `needle` in the text.
    fn place_after(&mut self, needle: &str) {
        let text = self.text();
        let at = text
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} not in {text:?}"));
        self.place(at + needle.len());
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    /// Objects with whether each shows its source.
    fn objects(&mut self) -> Vec<(Range<usize>, bool)> {
        self.cx.read(|cx| {
            self.shell.read(cx).docs[NOTE]
                .live
                .objects_shown()
                .expect("Live Preview applied")
        })
    }

    /// Whether the object whose block holds `needle` shows as source.
    fn shows_source(&mut self, needle: &str) -> bool {
        let at = self.text().find(needle).expect("needle in text");
        self.objects()
            .into_iter()
            .find(|(b, _)| b.start <= at && at <= b.end)
            .unwrap_or_else(|| panic!("no object at {needle:?}"))
            .1
    }
}

// ---- Tables ----

const TABLE: &str = "Intro\n\n| Name | Role |\n| --- | --- |\n| Ada | Lead |\n| Grace | Builds |\n\nAfter the table.\n";

#[gpui::test]
fn table_shows_source_only_while_the_cursor_is_in_it(cx: &mut TestAppContext) {
    let mut h = Harness::new(TABLE, cx);
    h.place_after("Intro");
    assert!(!h.shows_source("| Name"));
    h.place_after("| Ada");
    assert!(h.shows_source("| Name"));
    h.place_after("After");
    assert!(!h.shows_source("| Name"));
}

#[gpui::test]
fn enter_at_the_end_of_a_table_adds_a_row(cx: &mut TestAppContext) {
    let mut h = Harness::new(TABLE, cx);
    h.place_after("| Grace | Builds |");
    h.keys("enter");
    assert_eq!(
        h.text(),
        TABLE.replace("| Grace | Builds |\n", "| Grace | Builds |\n|  |  |\n")
    );
    // Still editing the table: it keeps showing its source.
    assert!(h.shows_source("| Name"));
    h.type_text("Linus");
    assert!(
        h.text().contains("| Grace | Builds |\n| Linus |  |\n"),
        "{}",
        h.text()
    );
    assert!(h.shows_source("| Name"));
}

#[gpui::test]
fn enter_inside_a_row_does_not_split_it(cx: &mut TestAppContext) {
    let mut h = Harness::new(TABLE, cx);
    h.place_after("| Ad");
    h.keys("enter");
    let text = h.text();
    assert!(text.contains("| Ada | Lead |\n|  |  |\n| Grace"), "{text}");
    assert!(h.shows_source("| Name"));
    let at = h.cursor();
    assert_eq!(&h.text()[at - 2..at], "| ");
}

#[gpui::test]
fn enter_on_an_empty_last_row_leaves_the_table(cx: &mut TestAppContext) {
    let mut h = Harness::new(TABLE, cx);
    h.place_after("| Grace | Builds |");
    h.keys("enter");
    h.keys("enter");
    assert_eq!(
        h.text(),
        TABLE.replace("| Grace | Builds |\n", "| Grace | Builds |\n\n")
    );
    h.type_text("Next");
    assert!(
        h.text().contains("| Grace | Builds |\nNext\n"),
        "{}",
        h.text()
    );
}

// ---- Blocks drawn as views: their source shows while the cursor is in them ----

fn code_lines(n: usize) -> String {
    (1..=n).map(|i| format!("let line_{i} = {i};\n")).collect()
}

/// A note with every block kind, the code block long.
fn all_blocks() -> String {
    format!(
        "---\ntags: [demo]\n---\n# Heading\n\nSome **bold**, *italic*, `code` and [[Link]] text.\n\n\
         ```rust\n{}```\n\n\
         ```mermaid\ngraph TD\n  A --> B\n```\n\n\
         $$\nE = mc^2\n$$\n\n\
         > [!note] Callout\n> Inside the callout.\n\n\
         | A | B |\n| - | - |\n| 1 | 2 |\n\n\
         - item one\n- [ ] task one\n1. first\n\n> quoted\n\nThe end.\n",
        code_lines(60)
    )
}

#[gpui::test]
fn each_view_shows_its_source_only_while_the_cursor_is_in_it(cx: &mut TestAppContext) {
    let mut h = Harness::new(&all_blocks(), cx);
    for (inside, view) in [
        ("A --> B", "graph TD"),
        ("E = mc", "E = mc"),
        ("| 1 |", "| A |"),
    ] {
        h.place_after("The end");
        assert!(!h.shows_source(view), "{view} shows source away from it");
        h.place_after(inside);
        assert!(
            h.shows_source(view),
            "{view} hides source with the cursor in it"
        );
    }
}

#[gpui::test]
fn enter_inside_blocks_adds_a_line_in_the_block(cx: &mut TestAppContext) {
    for (inside, view) in [
        ("A --> B", Some("graph TD")),
        ("E = mc^2", Some("E = mc")),
        ("let line_30 = 30;", None),
    ] {
        let mut h = Harness::new(&all_blocks(), cx);
        let before = h.text();
        h.place_after(inside);
        h.keys("enter");
        h.type_text("NEW");
        let after = h.text();
        let at = before.find(inside).unwrap() + inside.len();
        // The new line keeps the line's indentation.
        let line = &before[before[..at].rfind('\n').unwrap() + 1..at];
        let indent = &line[..line.len() - line.trim_start().len()];
        let mut want = before.clone();
        want.insert_str(at, &format!("\n{indent}NEW"));
        assert_eq!(after, want, "Enter after {inside:?}");
        if let Some(view) = view {
            assert!(h.shows_source(view), "{view} hid its source while edited");
        }
    }
}

#[gpui::test]
fn the_middle_of_a_long_code_block_edits_in_place(cx: &mut TestAppContext) {
    let mut h = Harness::new(&all_blocks(), cx);
    let before = h.text();
    h.place_after("let line_45");
    h.type_text("_x");
    h.keys("backspace backspace");
    assert_eq!(h.text(), before);
    h.keys("enter backspace");
    assert_eq!(h.text(), before, "Enter then Backspace gives the text back");
}

#[gpui::test]
fn inline_markup_shows_source_only_near_the_cursor(cx: &mut TestAppContext) {
    let mut h = Harness::new(&all_blocks(), cx);
    let shown = |h: &mut Harness, needle: &str| {
        let at = h.text().find(needle).unwrap();
        let s =
            h.cx.read(|cx| h.shell.read(cx).docs[NOTE].live.conceals_shown().unwrap());
        s.iter().any(|e| e.start <= at && at < e.end)
    };
    h.place_after("The end");
    assert!(!shown(&mut h, "**bold**"));
    h.place_after("**bo");
    assert!(shown(&mut h, "**bold**"));
    assert!(!shown(&mut h, "[[Link]]"));
    h.place_after("[[Li");
    assert!(shown(&mut h, "[[Link]]"));
    assert!(!shown(&mut h, "**bold**"));
}

// ---- Lists, tasks and quotes continue on Enter, as in Obsidian ----

#[gpui::test]
fn enter_continues_lists_tasks_and_quotes(cx: &mut TestAppContext) {
    for (line, next) in [
        ("- item one", "- "),
        ("- [ ] task one", "- [ ] "),
        ("1. first", "2. "),
        ("> quoted", "> "),
        ("> Inside the callout.", "> "),
    ] {
        let mut h = Harness::new(&all_blocks(), cx);
        h.place_after(line);
        h.keys("enter");
        let text = h.text();
        let want = format!("{line}\n{next}");
        assert!(text.contains(&want), "Enter after {line:?}: {text:?}");
    }
}

#[gpui::test]
fn enter_on_an_empty_item_ends_the_list(cx: &mut TestAppContext) {
    let mut h = Harness::new("- one\n", cx);
    h.place_after("- one");
    h.keys("enter enter");
    assert_eq!(h.text(), "- one\n\n");
}

// ---- Undo ----

#[gpui::test]
fn undo_takes_back_a_table_row_in_one_step(cx: &mut TestAppContext) {
    let mut h = Harness::new(TABLE, cx);
    h.place_after("| Grace | Builds |");
    h.keys("enter");
    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    h.keys(undo);
    assert_eq!(h.text(), TABLE);
}

// ---- Windows line endings survive every edit ----

#[gpui::test]
fn crlf_notes_keep_their_line_endings(cx: &mut TestAppContext) {
    let text = TABLE.replace('\n', "\r\n");
    let mut h = Harness::new(&text, cx);
    h.place_after("| Grace | Builds |");
    h.keys("enter");
    assert_eq!(
        h.text(),
        text.replace(
            "| Grace | Builds |\r\n",
            "| Grace | Builds |\r\n|  |  |\r\n"
        )
    );
}

// ---- Commands, modes and saving ----

impl Harness {
    fn run(&mut self, id: &str) {
        let id = id.to_string();
        self.shell
            .update_in(&mut self.cx, |s, window, cx| s.run_command(&id, window, cx));
        self.cx.run_until_parked();
    }

    fn select(&mut self, range: Range<usize>) {
        let editor = self.editor();
        editor.update_in(&mut self.cx, |e, window, cx| {
            e.focus(window, cx);
            e.set_selected_range(range, cx);
        });
        self.cx.run_until_parked();
    }

    fn on_disk(&self) -> String {
        std::fs::read_to_string(self._dir.path().join(NOTE)).unwrap()
    }
}

#[gpui::test]
fn every_toolbar_command_edits_and_undoes_in_one_step(cx: &mut TestAppContext) {
    let text = "Intro\n\nPlain words here.\n\nOutro\n";
    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    let ids: Vec<&str> = super::toolbar::BUTTONS
        .iter()
        .flatten()
        .map(|(_, _, id)| *id)
        .filter(|id| !matches!(*id, "editor:save-file" | "editor:undo" | "editor:redo"))
        .collect();
    assert!(ids.len() >= 15);
    for id in ids {
        let mut h = Harness::new(text, cx);
        let at = text.find("words").unwrap();
        h.select(at..at + "words".len());
        h.run(id);
        let edited = h.text();
        assert_ne!(edited, text, "{id} changed nothing");
        // Only the paragraph changed.
        assert!(
            edited.starts_with("Intro\n\n") && edited.ends_with("\n\nOutro\n"),
            "{id}: {edited:?}"
        );
        h.keys(undo);
        assert_eq!(h.text(), text, "{id} is not one undo step");
    }
}

#[gpui::test]
fn switching_modes_never_changes_the_note(cx: &mut TestAppContext) {
    let text = all_blocks();
    let mut h = Harness::new(&text, cx);
    h.place_after("| 1 |");
    for id in [
        "editor:toggle-source",
        "markdown:toggle-preview",
        "markdown:toggle-preview",
        "editor:toggle-source",
        "markdown:toggle-preview",
        "markdown:toggle-preview",
    ] {
        h.run(id);
        assert_eq!(h.text(), text, "after {id}");
    }
    h.run("editor:save-file");
    assert_eq!(h.on_disk(), text);
}

#[gpui::test]
fn source_mode_keeps_plain_enter_in_tables_but_continues_lists(cx: &mut TestAppContext) {
    let mut h = Harness::new(TABLE, cx);
    h.run("editor:toggle-source");
    h.place_after("| Grace | Builds |");
    h.keys("enter");
    assert_eq!(
        h.text(),
        TABLE.replace("| Grace | Builds |\n", "| Grace | Builds |\n\n")
    );

    let mut h = Harness::new("- one\n", cx);
    h.run("editor:toggle-source");
    h.place_after("- one");
    h.keys("enter");
    assert_eq!(h.text(), "- one\n- \n");
}

#[gpui::test]
fn edits_save_byte_for_byte(cx: &mut TestAppContext) {
    let text = all_blocks().replace('\n', "\r\n");
    let mut h = Harness::new(&text, cx);
    h.place_after("| 1 | 2 |");
    h.keys("enter");
    h.type_text("x");
    h.place_after("- item one");
    h.keys("enter");
    h.type_text("item two");
    h.run("editor:save-file");
    let saved = h.on_disk();
    assert_eq!(saved, h.text());
    let want = text
        .replace("| 1 | 2 |\r\n", "| 1 | 2 |\r\n| x |  |\r\n")
        .replace("- item one\r\n", "- item one\r\n- item two\r\n");
    assert_eq!(saved, want);
}

// ---- Tab between table cells ----

impl Harness {
    fn selected(&mut self) -> String {
        let editor = self.editor();
        let r = self.cx.read(|cx| editor.read(cx).selected_range());
        self.text()[r].to_string()
    }
}

#[gpui::test]
fn tab_moves_through_table_cells_and_adds_rows(cx: &mut TestAppContext) {
    let mut h = Harness::new(TABLE, cx);
    // A click on the drawn table puts the cursor after it (the end of the
    // header row) and shows its source; the second places it in a cell.
    h.place_after("| Na");
    assert!(h.shows_source("| Name"));
    h.place_after("| Na");
    h.keys("tab");
    assert_eq!(h.selected(), "Role");
    h.keys("tab");
    assert_eq!(h.selected(), "Ada", "skips the delimiter row");
    h.type_text("Alan");
    assert!(
        h.text().contains("| Alan | Lead |"),
        "typing replaces the cell"
    );
    h.keys("shift-tab");
    assert_eq!(h.selected(), "Role");
    h.place_after("| Grace | Bui");
    let before = h.text();
    h.keys("tab");
    assert_eq!(
        h.text(),
        before.replace("| Grace | Builds |\n", "| Grace | Builds |\n|  |  |\n"),
        "Tab in the last cell adds a row"
    );
    h.type_text("Linus");
    h.keys("tab");
    h.type_text("Docs");
    assert!(h.text().contains("| Linus | Docs |"), "{}", h.text());
    assert!(h.shows_source("| Name"));
}

#[gpui::test]
fn tab_outside_tables_still_indents(cx: &mut TestAppContext) {
    let mut h = Harness::new("- one\n", cx);
    h.place_after("- one");
    h.keys("tab");
    assert_ne!(h.text(), "- one\n", "Tab did nothing outside a table");
}

#[gpui::test]
fn moving_between_cells_is_not_an_undo_step(cx: &mut TestAppContext) {
    let mut h = Harness::new(TABLE, cx);
    h.place_after("| Na");
    h.place_after("| Na");
    h.type_text("X");
    h.keys("tab tab shift-tab");
    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    // One undo takes back the typing: the moves left no undo steps.
    h.keys(undo);
    assert_eq!(h.text(), TABLE);
}

// ---- Speed and memory while editing a table ----

/// The test process's memory in use (Windows: private bytes; elsewhere
/// resident size), in MB.
fn memory_mb() -> f64 {
    let pid = std::process::id().to_string();
    let out = if cfg!(windows) {
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {pid}).PrivateMemorySize64"),
            ])
            .output()
    } else {
        std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
    };
    let n: f64 = String::from_utf8_lossy(&out.unwrap().stdout)
        .trim()
        .parse()
        .unwrap_or(0.0);
    if cfg!(windows) { n / 1e6 } else { n / 1e3 }
}

/// Types into a table under a large banner and reports the time per key and
/// the memory used. Run in release:
/// `cargo test --release -p app --bin rustnotes-app table_typing_speed -- --ignored --nocapture`
#[gpui::test]
#[ignore]
fn table_typing_speed(cx: &mut TestAppContext) {
    let rows: String = (1..=40)
        .map(|i| format!("| row {i} | value {i} | note {i} |\n"))
        .collect();
    let text = format!(
        "---\nbanner: \"![[big.png]]\"\n---\n# Table\n\n| A | B | C |\n| - | - | - |\n{rows}\n{}",
        all_blocks().split_once("# Heading\n").unwrap().1
    );
    let mut h = Harness::new(&text, cx);
    // A banner larger than the GPU takes, as on the reported note.
    image::RgbImage::from_pixel(7680, 3114, image::Rgb([40, 80, 120]))
        .save(h._dir.path().join("big.png"))
        .unwrap();
    h.place_after("| row 20 | value 20");
    let start_mb = memory_mb();
    let mut times = Vec::new();
    for i in 0..300 {
        let t = std::time::Instant::now();
        match i % 30 {
            29 => h.keys("enter"),
            28 => h.keys("tab"),
            _ => h.type_text("x"),
        }
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let end_mb = memory_mb();
    times.sort_by(f64::total_cmp);
    let p = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
    eprintln!(
        "per key: median {:.2} ms, p95 {:.2} ms, max {:.2} ms; memory {start_mb:.0} -> {end_mb:.0} MB",
        p(0.5),
        p(0.95),
        p(1.0)
    );
    assert!(p(0.95) < 50.0, "keys are slow: p95 {:.1} ms", p(0.95));
    assert!(
        end_mb - start_mb < 200.0,
        "memory grew {:.0} MB",
        end_mb - start_mb
    );
}

const CSV: &str = "data.csv";

impl Harness {
    /// Opens `data.csv` with `text` beside the note, in a tab of its own.
    fn open_csv(&mut self, text: &str) {
        std::fs::write(self._dir.path().join(CSV), text).unwrap();
        self.shell
            .update_in(&mut self.cx, |s, window, cx| s.open(CSV, false, window, cx));
        self.cx.run_until_parked();
    }

    fn csv_on_disk(&self) -> String {
        std::fs::read_to_string(self._dir.path().join(CSV)).unwrap()
    }

    fn csv_selected(&mut self) -> Option<(usize, usize)> {
        self.cx.read(|cx| self.shell.read(cx).csv_selected(CSV))
    }

    fn csv_editing(&mut self) -> Option<(usize, usize)> {
        self.cx
            .read(|cx| self.shell.read(cx).csv_editing())
            .map(|(_, r, c)| (r, c))
    }
}

/// Select all in a text field: Cmd+A on macOS, where Ctrl+A goes to the
/// line start.
const SELECT_ALL: &str = if cfg!(target_os = "macos") {
    "cmd-a"
} else {
    "ctrl-a"
};

#[gpui::test]
fn csv_tables_move_and_edit_like_a_spreadsheet(cx: &mut TestAppContext) {
    let mut h = Harness::new("note", cx);
    h.open_csv("a,b,c\n1,2,3\n4,5,6\n");
    h.shell.update_in(&mut h.cx, |s, window, cx| {
        s.csv_click(CSV, (0, 0), window, cx)
    });
    h.cx.run_until_parked();

    // Arrows move and stop at the edges.
    h.keys("down right right right");
    assert_eq!(h.csv_selected(), Some((1, 2)));
    h.keys("up up up left");
    assert_eq!(h.csv_selected(), Some((0, 1)));
    // Tab wraps to the next row; Shift+Tab back.
    h.keys("tab tab");
    assert_eq!(h.csv_selected(), Some((1, 0)));
    h.keys("shift-tab");
    assert_eq!(h.csv_selected(), Some((0, 2)));

    // Enter edits; Enter again keeps the edit and moves down.
    h.keys("down left");
    assert_eq!(h.csv_selected(), Some((1, 1)));
    h.keys("enter");
    assert_eq!(h.csv_editing(), Some((1, 1)));
    h.keys(SELECT_ALL);
    h.type_text("20");
    h.keys("enter");
    assert_eq!(h.csv_editing(), None);
    assert_eq!(h.csv_on_disk(), "a,b,c\n1,20,3\n4,5,6\n");
    assert_eq!(h.csv_selected(), Some((2, 1)));

    // The keyboard stays with the table: arrows still move.
    h.keys("up");
    assert_eq!(h.csv_selected(), Some((1, 1)));

    // Esc drops an edit and keeps the keyboard.
    h.keys("enter");
    assert_eq!(h.csv_editing(), Some((1, 1)));
    h.type_text("zzz");
    h.keys("escape");
    assert_eq!(h.csv_editing(), None);
    assert_eq!(h.csv_on_disk(), "a,b,c\n1,20,3\n4,5,6\n");
    h.keys("right");
    assert_eq!(h.csv_selected(), Some((1, 2)));

    // Tab while editing keeps the edit and goes on editing the next cell,
    // text kept and the caret at its end; Shift+Tab goes back the same way.
    h.keys("left enter");
    h.keys(SELECT_ALL);
    h.type_text("21");
    h.keys("tab");
    assert_eq!(h.csv_editing(), Some((1, 2)));
    assert_eq!(h.csv_on_disk(), "a,b,c\n1,21,3\n4,5,6\n");
    h.type_text("9");
    h.keys("shift-tab");
    assert_eq!(h.csv_editing(), Some((1, 1)));
    assert_eq!(h.csv_on_disk(), "a,b,c\n1,21,39\n4,5,6\n");
    h.keys("escape right");
    assert_eq!(h.csv_editing(), None);
    assert_eq!(h.csv_selected(), Some((1, 2)));

    // Typing a character starts an edit that replaces the cell, once.
    h.keys("7");
    assert_eq!(h.csv_editing(), Some((1, 2)));
    h.type_text("8");
    h.keys("enter");
    assert_eq!(h.csv_on_disk(), "a,b,c\n1,21,78\n4,5,6\n");
    assert_eq!(h.csv_selected(), Some((2, 2)));
    // Shifted characters too; Esc puts the old value back.
    h.keys("shift-x");
    assert_eq!(h.csv_editing(), Some((2, 2)));
    h.keys("escape");
    assert_eq!(h.csv_on_disk(), "a,b,c\n1,21,78\n4,5,6\n");
}

#[gpui::test]
fn csv_moves_scroll_the_cell_into_view(cx: &mut TestAppContext) {
    let mut h = Harness::new("note", cx);
    // 30 wide columns: far wider than the test window.
    let header: Vec<String> = (0..30)
        .map(|i| format!("column number {i:02} wide"))
        .collect();
    let row: Vec<String> = (0..30)
        .map(|i| format!("value {i:02} that is wide"))
        .collect();
    h.open_csv(&format!("{}\n{}\n", header.join(","), row.join(",")));
    h.shell.update_in(&mut h.cx, |s, window, cx| {
        s.csv_click(CSV, (1, 0), window, cx)
    });
    h.cx.run_until_parked();
    let offset = |h: &mut Harness| h.cx.read(|cx| h.shell.read(cx).csv_scroll_x(CSV));
    assert_eq!(offset(&mut h), 0.0);
    for _ in 0..29 {
        h.keys("right");
    }
    assert_eq!(h.csv_selected(), Some((1, 29)));
    let far = offset(&mut h);
    assert!(far > 0.0, "the table scrolled right ({far})");
    for _ in 0..29 {
        h.keys("left");
    }
    assert_eq!(h.csv_selected(), Some((1, 0)));
    assert_eq!(offset(&mut h), 0.0);
}

#[gpui::test]
fn every_tree_row_can_be_shown_in_the_file_manager(cx: &mut TestAppContext) {
    let h = Harness::new("note", cx);
    let root = h._dir.path().to_path_buf();
    for (path, is_dir) in [
        ("Folder/Sub", true),
        ("Folder/A note.md", false),
        ("pic.png", false),
    ] {
        let (picks, full) = h.cx.read(|cx| {
            let s = h.shell.read(cx);
            (s.menu_picks(path, is_dir), s.full_path(path))
        });
        let shown: Vec<&String> = picks
            .iter()
            .filter_map(|(label, pick)| match pick {
                super::Pick::Reveal(p) if label.as_ref() == super::files::REVEAL_LABEL => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(shown, [path], "{path}");
        assert_eq!(
            full,
            path.split('/').fold(root.clone(), |p, part| p.join(part))
        );
    }
}

#[gpui::test]
fn renames_run_in_the_background_and_follow_the_open_tab(cx: &mut TestAppContext) {
    let mut h = Harness::with_server("# Note\n", cx);
    h.shell.update_in(&mut h.cx, |s, window, cx| {
        s.move_file(NOTE, "Renamed", window, cx);
        // The window keeps going while the journaled move runs.
        assert!(s.file_action);
    });
    h.cx.run_until_parked();
    let dir = h._dir.path().to_path_buf();
    assert!(dir.join("Renamed.md").exists());
    assert!(!dir.join(NOTE).exists());
    h.cx.read(|cx| {
        let s = h.shell.read(cx);
        assert!(!s.file_action);
        assert_eq!(s.workspace.active_path(), Some("Renamed.md"));
        assert!(s.docs.contains_key("Renamed.md"));
    });
}
