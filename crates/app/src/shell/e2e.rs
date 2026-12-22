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
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".obsidian")).unwrap();
        std::fs::write(dir.path().join(NOTE), text).unwrap();
        let vault = vault::Vault::open(dir.path()).unwrap();
        let live = Arc::new(live::LiveVault::open(dir.path(), live::Options::default()).unwrap());
        let prepared = Prepared {
            vault,
            source_mode: false,
            hotkeys: None,
            session_file: None,
            session: None,
            recovery: None,
            server: None,
            live,
            warning: None,
        };
        cx.update(|cx| {
            gpui_component::init(cx);
            super::theme::init(cx);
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
