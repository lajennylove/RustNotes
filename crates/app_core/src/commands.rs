//! Built-in commands, with Obsidian's command ids so `.obsidian/hotkeys.json`
//! customisations apply unchanged.

use crate::hotkeys::Hotkey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    /// Obsidian's id (the key used in `hotkeys.json`).
    pub id: &'static str,
    /// Name shown in the command palette.
    pub name: &'static str,
    /// Default hotkeys as `(modifiers, key)`; `Mod` is Ctrl, or Cmd on macOS.
    pub default_keys: &'static [(&'static [&'static str], &'static str)],
}

impl Command {
    pub fn default_hotkeys(&self) -> Vec<Hotkey> {
        self.default_keys
            .iter()
            .map(|(mods, key)| Hotkey::new(mods, key))
            .collect()
    }
}

pub const COMMANDS: &[Command] = &[
    Command {
        id: "switcher:open",
        name: "Quick switcher: Open quick switcher",
        default_keys: &[(&["Mod"], "O")],
    },
    Command {
        id: "command-palette:open",
        name: "Command palette: Open command palette",
        default_keys: &[(&["Mod"], "P")],
    },
    Command {
        id: "editor:save-file",
        name: "Save current file",
        default_keys: &[(&["Mod"], "S")],
    },
    Command {
        id: "file-explorer:new-file",
        name: "Create new note",
        default_keys: &[(&["Mod"], "N")],
    },
    Command {
        id: "bases:new-file",
        name: "Bases: Create new base",
        default_keys: &[],
    },
    Command {
        id: "bases:insert",
        name: "Bases: Insert new base",
        default_keys: &[],
    },
    Command {
        id: "workspace:new-tab",
        name: "New tab",
        default_keys: &[(&["Mod"], "T")],
    },
    Command {
        id: "workspace:close",
        name: "Close current tab",
        default_keys: &[(&["Mod"], "W")],
    },
    Command {
        id: "workspace:next-tab",
        name: "Go to next tab",
        default_keys: &[(&["Ctrl"], "Tab"), (&["Ctrl"], "PageDown")],
    },
    Command {
        id: "workspace:previous-tab",
        name: "Go to previous tab",
        default_keys: &[(&["Ctrl", "Shift"], "Tab"), (&["Ctrl"], "PageUp")],
    },
    Command {
        id: "workspace:undo-close-pane",
        name: "Undo close tab",
        default_keys: &[(&["Mod", "Shift"], "T")],
    },
    Command {
        id: "workspace:goto-tab-1",
        name: "Go to tab #1",
        default_keys: &[(&["Mod"], "1")],
    },
    Command {
        id: "workspace:goto-tab-2",
        name: "Go to tab #2",
        default_keys: &[(&["Mod"], "2")],
    },
    Command {
        id: "workspace:goto-tab-3",
        name: "Go to tab #3",
        default_keys: &[(&["Mod"], "3")],
    },
    Command {
        id: "workspace:goto-tab-4",
        name: "Go to tab #4",
        default_keys: &[(&["Mod"], "4")],
    },
    Command {
        id: "workspace:goto-tab-5",
        name: "Go to tab #5",
        default_keys: &[(&["Mod"], "5")],
    },
    Command {
        id: "workspace:goto-tab-6",
        name: "Go to tab #6",
        default_keys: &[(&["Mod"], "6")],
    },
    Command {
        id: "workspace:goto-tab-7",
        name: "Go to tab #7",
        default_keys: &[(&["Mod"], "7")],
    },
    Command {
        id: "workspace:goto-tab-8",
        name: "Go to tab #8",
        default_keys: &[(&["Mod"], "8")],
    },
    Command {
        id: "workspace:goto-last-tab",
        name: "Go to last tab",
        default_keys: &[(&["Mod"], "9")],
    },
    Command {
        id: "workspace:close-window",
        name: "Close window",
        default_keys: &[(&["Mod", "Shift"], "W")],
    },
    Command {
        id: "window:zoom-in",
        name: "Zoom in",
        default_keys: &[(&["Mod"], "="), (&["Mod", "Shift"], "="), (&["Mod"], "+")],
    },
    Command {
        id: "window:zoom-out",
        name: "Zoom out",
        default_keys: &[(&["Mod"], "-")],
    },
    Command {
        id: "rustnotes:toggle-properties",
        name: "Show/hide properties in reading view",
        default_keys: &[],
    },
    Command {
        id: "window:reset-zoom",
        name: "Reset zoom",
        default_keys: &[(&["Mod"], "0")],
    },
    Command {
        id: "rustnotes:quit",
        name: "Quit RustNotes",
        default_keys: &[(&["Mod"], "Q")],
    },
    Command {
        id: "markdown:add-metadata-property",
        name: "Add file property",
        default_keys: &[(&["Mod"], ";")],
    },
    Command {
        id: "editor:toggle-source",
        name: "Toggle Live Preview/Source mode",
        default_keys: &[],
    },
    Command {
        id: "markdown:toggle-preview",
        name: "Toggle reading view",
        default_keys: &[(&["Mod"], "E")],
    },
    Command {
        id: "workspace:toggle-stacked-tabs",
        name: "Toggle stacked tabs",
        default_keys: &[],
    },
    Command {
        id: "workspace:toggle-pin",
        name: "Toggle pin",
        default_keys: &[],
    },
    Command {
        id: "workspace:split-vertical",
        name: "Split right",
        default_keys: &[],
    },
    Command {
        id: "app:go-back",
        name: "Navigate back",
        default_keys: &[(&["Mod", "Alt"], "ArrowLeft")],
    },
    Command {
        id: "app:go-forward",
        name: "Navigate forward",
        default_keys: &[(&["Mod", "Alt"], "ArrowRight")],
    },
    Command {
        id: "app:toggle-left-sidebar",
        name: "Toggle left sidebar",
        default_keys: &[],
    },
    Command {
        id: "app:toggle-right-sidebar",
        name: "Toggle right sidebar",
        default_keys: &[],
    },
    Command {
        id: "bookmarks:open",
        name: "Bookmarks: Show bookmarks",
        default_keys: &[],
    },
    Command {
        id: "bookmarks:bookmark-current-view",
        name: "Bookmarks: Bookmark…",
        default_keys: &[],
    },
    Command {
        id: "bookmarks:unbookmark-current-view",
        name: "Bookmarks: Remove bookmark",
        default_keys: &[],
    },
    Command {
        id: "bookmarks:bookmark-current-search",
        name: "Bookmarks: Bookmark current search",
        default_keys: &[],
    },
    Command {
        id: "daily-notes",
        name: "Daily notes: Open today's daily note",
        default_keys: &[],
    },
    Command {
        id: "daily-notes:goto-prev",
        name: "Daily notes: Open previous daily note",
        default_keys: &[],
    },
    Command {
        id: "daily-notes:goto-next",
        name: "Daily notes: Open next daily note",
        default_keys: &[],
    },
    Command {
        id: "app:open-vault",
        name: "Open another vault",
        default_keys: &[],
    },
    Command {
        id: "app:open-settings",
        name: "Open settings (hotkeys)",
        default_keys: &[(&["Mod"], ",")],
    },
    Command {
        id: "theme:switch",
        name: "Change theme",
        default_keys: &[],
    },
    Command {
        id: "insert-template",
        name: "Templates: Insert template",
        default_keys: &[],
    },
    Command {
        id: "insert-current-date",
        name: "Templates: Insert current date",
        default_keys: &[],
    },
    Command {
        id: "insert-current-time",
        name: "Templates: Insert current time",
        default_keys: &[],
    },
    Command {
        id: "graph:open",
        name: "Graph view: Open graph view",
        default_keys: &[(&["Mod"], "G")],
    },
    Command {
        id: "graph:open-local",
        name: "Graph view: Open local graph",
        default_keys: &[],
    },
    Command {
        id: "calendar:open",
        name: "Calendar: Open view",
        default_keys: &[],
    },
    Command {
        id: "tag-pane:open",
        name: "Tags view: Show tags",
        default_keys: &[],
    },
    Command {
        id: "rustnotes:open-plugins-folder",
        name: "Plugins: Open plugins folder",
        default_keys: &[],
    },
    Command {
        id: "rustnotes:import-notion",
        name: "Import: Import from Notion…",
        default_keys: &[],
    },
    Command {
        id: "workspace:export-pdf",
        name: "Export to PDF…",
        default_keys: &[],
    },
    Command {
        id: "rustnotes:export-html",
        name: "Export to HTML…",
        default_keys: &[],
    },
    Command {
        id: "rustnotes:about",
        name: "Help: About RustNotes",
        default_keys: &[],
    },
    Command {
        id: "rustnotes:open-extensions",
        name: "Extensions: Browse themes and plugins",
        default_keys: &[(&["Mod", "Shift"], "X")],
    },
    Command {
        id: "rustnotes:open-plugin-settings",
        name: "Plugins: Install and manage plugins",
        default_keys: &[],
    },
    Command {
        id: "rustnotes:open-theme-settings",
        name: "Themes: Make and edit themes",
        default_keys: &[],
    },
    Command {
        id: "rustnotes:check-for-updates",
        name: "RustNotes: Check for updates",
        default_keys: &[],
    },
    Command {
        id: "rustnotes:toggle-update-checks",
        name: "RustNotes: Turn automatic update checks on or off",
        default_keys: &[],
    },
    Command {
        id: "rustnotes:open-crash-reports",
        name: "RustNotes: Open crash reports folder",
        default_keys: &[],
    },
    Command {
        id: "file-recovery:open",
        name: "File recovery: Open local history",
        default_keys: &[],
    },
    Command {
        id: "zk-prefixer",
        name: "Unique note creator: Create new unique note",
        default_keys: &[],
    },
    Command {
        id: "outline:open",
        name: "Outline: Show outline",
        default_keys: &[],
    },
    Command {
        id: "backlink:open",
        name: "Backlinks: Show backlinks",
        default_keys: &[],
    },
    Command {
        id: "outgoing-links:open",
        name: "Outgoing links: Show outgoing links",
        default_keys: &[],
    },
    Command {
        id: "workspace:edit-file-title",
        name: "Rename file",
        default_keys: &[(&[], "F2")],
    },
    Command {
        id: "file-explorer:move-file",
        name: "Move current file to another folder",
        default_keys: &[],
    },
    Command {
        id: "app:delete-file",
        name: "Delete current file",
        default_keys: &[],
    },
    Command {
        id: "file-explorer:new-folder",
        name: "Create new folder",
        default_keys: &[],
    },
    Command {
        id: "file-explorer:reveal-active-file",
        name: "Reveal current file in navigation",
        default_keys: &[],
    },
    Command {
        id: "editor:toggle-bold",
        name: "Toggle bold",
        default_keys: &[(&["Mod"], "B")],
    },
    Command {
        id: "editor:toggle-italics",
        name: "Toggle italics",
        default_keys: &[(&["Mod"], "I")],
    },
    Command {
        id: "editor:toggle-strikethrough",
        name: "Toggle strikethrough",
        default_keys: &[],
    },
    Command {
        id: "editor:toggle-highlight",
        name: "Toggle highlight",
        default_keys: &[],
    },
    Command {
        id: "editor:toggle-code",
        name: "Toggle code",
        default_keys: &[],
    },
    Command {
        id: "editor:set-heading-1",
        name: "Set as heading 1",
        default_keys: &[],
    },
    Command {
        id: "editor:set-heading-2",
        name: "Set as heading 2",
        default_keys: &[],
    },
    Command {
        id: "editor:set-heading-3",
        name: "Set as heading 3",
        default_keys: &[],
    },
    Command {
        id: "editor:set-heading-4",
        name: "Set as heading 4",
        default_keys: &[],
    },
    Command {
        id: "editor:set-heading-5",
        name: "Set as heading 5",
        default_keys: &[],
    },
    Command {
        id: "editor:set-heading-6",
        name: "Set as heading 6",
        default_keys: &[],
    },
    Command {
        id: "editor:toggle-bullet-list",
        name: "Toggle bullet list",
        default_keys: &[],
    },
    Command {
        id: "editor:toggle-numbered-list",
        name: "Toggle numbered list",
        default_keys: &[],
    },
    Command {
        id: "editor:toggle-checklist-status",
        name: "Toggle checklist",
        default_keys: &[],
    },
    Command {
        id: "editor:toggle-blockquote",
        name: "Toggle blockquote",
        default_keys: &[],
    },
    Command {
        id: "editor:insert-codeblock",
        name: "Insert code block",
        default_keys: &[],
    },
    Command {
        id: "editor:insert-link",
        name: "Insert Markdown link",
        default_keys: &[(&["Mod"], "K")],
    },
    Command {
        id: "rustnotes:insert-external-image",
        name: "Insert external image",
        default_keys: &[],
    },
    Command {
        id: "editor:insert-wikilink",
        name: "Add internal link",
        default_keys: &[],
    },
    Command {
        id: "editor:follow-link",
        name: "Follow link under cursor",
        default_keys: &[(&["Alt"], "Enter")],
    },
    Command {
        id: "editor:open-link-in-new-leaf",
        name: "Open link under cursor in new tab",
        default_keys: &[(&["Mod"], "Enter")],
    },
    Command {
        id: "global-search:open",
        name: "Search: Search in all files",
        default_keys: &[(&["Mod", "Shift"], "F")],
    },
];

pub fn find(id: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.id == id)
}
