//! Panes, tabs and navigation history.
//!
//! Like Obsidian: opening a note replaces the active tab (unless it is
//! pinned); "open in new tab" adds one; each tab remembers its back/forward
//! history. Panes are side by side (split right).

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tab {
    /// The note shown, or `None` for an empty "new tab".
    pub path: Option<String>,
    pub pinned: bool,
    /// Reading view instead of the editor (Obsidian's "preview" mode). Kept
    /// when the tab navigates to another note.
    pub reading: bool,
    /// Shows the vault's graph (Obsidian's "Graph view"); `path` is `None`.
    pub graph: bool,
    back: Vec<String>,
    forward: Vec<String>,
}

impl Tab {
    fn navigate(&mut self, path: &str) {
        if self.path.as_deref() == Some(path) {
            return;
        }
        if let Some(old) = self.path.replace(path.to_string()) {
            self.back.push(old);
        }
        self.forward.clear();
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pane {
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// Obsidian's stacked tabs: every tab is shown, side by side, and the
    /// ones scrolled past fold into their title spines.
    pub stacked: bool,
}

impl Pane {
    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    /// Indexes of the tabs on screen: all of them when stacked, else the
    /// active one.
    pub fn shown(&self) -> Vec<usize> {
        if self.stacked {
            (0..self.tabs.len()).collect()
        } else if self.active < self.tabs.len() {
            vec![self.active]
        } else {
            Vec::new()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub panes: Vec<Pane>,
    pub active_pane: usize,
    /// Recently closed tabs that showed something, last closed at the end
    /// (at most [`MAX_CLOSED`]); not saved in the session.
    closed: Vec<Tab>,
}

/// How many closed tabs [`Workspace::reopen_closed_tab`] can bring back.
pub const MAX_CLOSED: usize = 20;

impl Default for Workspace {
    fn default() -> Self {
        Workspace {
            panes: vec![Pane {
                tabs: vec![Tab::default()],
                active: 0,
                stacked: false,
            }],
            active_pane: 0,
            closed: Vec::new(),
        }
    }
}

impl Workspace {
    pub fn pane(&self) -> &Pane {
        &self.panes[self.active_pane]
    }

    fn pane_mut(&mut self) -> &mut Pane {
        &mut self.panes[self.active_pane]
    }

    /// The note in the active tab of the active pane.
    pub fn active_path(&self) -> Option<&str> {
        self.pane().active_tab()?.path.as_deref()
    }

    /// Opens `path` in the active tab, or in a new tab if that one is pinned.
    pub fn open(&mut self, path: &str) {
        let pane = self.pane_mut();
        if pane.tabs.is_empty() {
            pane.tabs.push(Tab::default());
            pane.active = 0;
        }
        // A pinned tab, or the graph, stays: the note opens beside it.
        if pane.tabs[pane.active].pinned || pane.tabs[pane.active].graph {
            return self.open_in_new_tab(path);
        }
        let active = pane.active;
        pane.tabs[active].navigate(path);
    }

    /// Opens `path` in a new tab after the active one (or focuses the tab
    /// already showing it in this pane).
    pub fn open_in_new_tab(&mut self, path: &str) {
        let pane = self.pane_mut();
        if let Some(i) = pane
            .tabs
            .iter()
            .position(|t| t.path.as_deref() == Some(path))
        {
            pane.active = i;
            return;
        }
        let at = (pane.active + 1).min(pane.tabs.len());
        pane.tabs.insert(
            at,
            Tab {
                path: Some(path.to_string()),
                ..Tab::default()
            },
        );
        pane.active = at;
    }

    /// Shows the graph: focuses this pane's graph tab, or opens one after
    /// the active tab.
    pub fn open_graph(&mut self) {
        let pane = self.pane_mut();
        if let Some(i) = pane.tabs.iter().position(|t| t.graph) {
            pane.active = i;
            return;
        }
        let at = (pane.active + 1).min(pane.tabs.len());
        pane.tabs.insert(
            at,
            Tab {
                graph: true,
                ..Tab::default()
            },
        );
        pane.active = at;
    }

    /// Whether the active tab shows the graph.
    pub fn graph_active(&self) -> bool {
        self.pane().active_tab().is_some_and(|t| t.graph)
    }

    pub fn new_tab(&mut self) {
        let pane = self.pane_mut();
        let at = (pane.active + 1).min(pane.tabs.len());
        pane.tabs.insert(at, Tab::default());
        pane.active = at;
    }

    /// Closes the active tab; an emptied pane closes too (the last pane keeps
    /// one empty tab).
    pub fn close_active_tab(&mut self) {
        let (p, t) = (self.active_pane, self.pane().active);
        self.close_tab(p, t);
    }

    /// Closes tab `tab` of pane `pane`, with the same rules.
    pub fn close_tab(&mut self, pane_index: usize, tab: usize) {
        let Some(pane) = self.panes.get_mut(pane_index) else {
            return;
        };
        if tab >= pane.tabs.len() {
            return;
        }
        let removed = pane.tabs.remove(tab);
        if removed.path.is_some() || removed.graph {
            self.closed.push(removed);
            if self.closed.len() > MAX_CLOSED {
                self.closed.remove(0);
            }
        }
        let pane = &mut self.panes[pane_index];
        if tab < pane.active || pane.active >= pane.tabs.len() {
            pane.active = pane.active.saturating_sub(1);
        }
        if !pane.tabs.is_empty() {
            return;
        }
        if self.panes.len() > 1 {
            self.panes.remove(pane_index);
            if self.active_pane > pane_index || self.active_pane >= self.panes.len() {
                self.active_pane = self.active_pane.saturating_sub(1);
            }
        } else {
            self.panes[0].tabs.push(Tab::default());
            self.panes[0].active = 0;
        }
    }

    /// Moves a tab (dragged) to position `to_index` of pane `to_pane`, which
    /// may be the same pane. The moved tab becomes active there; a pane left
    /// empty is closed.
    pub fn move_tab(&mut self, from_pane: usize, from_tab: usize, to_pane: usize, to_index: usize) {
        if from_pane >= self.panes.len()
            || to_pane >= self.panes.len()
            || from_tab >= self.panes[from_pane].tabs.len()
        {
            return;
        }
        let tab = self.panes[from_pane].tabs.remove(from_tab);
        if from_pane == to_pane {
            let pane = &mut self.panes[to_pane];
            let at = if to_index > from_tab {
                to_index - 1
            } else {
                to_index
            }
            .min(pane.tabs.len());
            pane.tabs.insert(at, tab);
            pane.active = at;
            self.active_pane = to_pane;
            return;
        }
        let target = &mut self.panes[to_pane];
        let at = to_index.min(target.tabs.len());
        target.tabs.insert(at, tab);
        target.active = at;
        let mut to_pane = to_pane;
        let source = &mut self.panes[from_pane];
        if source.tabs.is_empty() {
            self.panes.remove(from_pane);
            if from_pane < to_pane {
                to_pane -= 1;
            }
        } else if from_tab < source.active || source.active >= source.tabs.len() {
            source.active = source.active.saturating_sub(1);
        }
        self.active_pane = to_pane;
    }

    /// Paths and pins of every tab, for [`Workspace::restore`] (history is
    /// not kept).
    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "active_pane": self.active_pane,
            "panes": self.panes.iter().map(|p| serde_json::json!({
                "active": p.active,
                "stacked": p.stacked,
                "tabs": p.tabs.iter().map(|t| serde_json::json!({
                    "path": t.path, "pinned": t.pinned, "reading": t.reading,
                    "graph": t.graph,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }

    /// Rebuilds a workspace from [`Workspace::snapshot`]; tabs whose note no
    /// longer `exists` are dropped, and empty panes with them.
    pub fn restore(v: &serde_json::Value, exists: impl Fn(&str) -> bool) -> Workspace {
        let mut panes = Vec::new();
        let mut active_pane = v["active_pane"].as_u64().unwrap_or(0) as usize;
        for (pi, p) in v["panes"].as_array().into_iter().flatten().enumerate() {
            let mut active = p["active"].as_u64().unwrap_or(0) as usize;
            let mut tabs = Vec::new();
            for (ti, t) in p["tabs"].as_array().into_iter().flatten().enumerate() {
                let path = t["path"].as_str().map(String::from);
                if path.as_deref().is_some_and(|p| !exists(p)) {
                    if ti < active {
                        active -= 1;
                    }
                    continue;
                }
                let graph = path.is_none() && t["graph"].as_bool().unwrap_or(false);
                tabs.push(Tab {
                    path,
                    pinned: t["pinned"].as_bool().unwrap_or(false),
                    reading: t["reading"].as_bool().unwrap_or(false),
                    graph,
                    ..Tab::default()
                });
            }
            if tabs.is_empty() {
                if pi < active_pane {
                    active_pane -= 1;
                }
                continue;
            }
            active = active.min(tabs.len() - 1);
            let stacked = p["stacked"].as_bool().unwrap_or(false);
            panes.push(Pane {
                tabs,
                active,
                stacked,
            });
        }
        if panes.is_empty() {
            return Workspace::default();
        }
        active_pane = active_pane.min(panes.len() - 1);
        Workspace {
            panes,
            active_pane,
            closed: Vec::new(),
        }
    }

    pub fn select_tab(&mut self, pane: usize, tab: usize) {
        if let Some(p) = self.panes.get_mut(pane)
            && tab < p.tabs.len()
        {
            p.active = tab;
            self.active_pane = pane;
        }
    }

    /// Reopens the tab closed last (with its history) after the active tab
    /// of the active pane, replacing that tab if it is an empty new tab.
    /// False when there is none to reopen.
    pub fn reopen_closed_tab(&mut self) -> bool {
        let Some(tab) = self.closed.pop() else {
            return false;
        };
        let pane = self.pane_mut();
        match pane.tabs.get(pane.active) {
            Some(t) if t.path.is_none() && !t.graph => pane.tabs[pane.active] = tab,
            Some(_) => {
                pane.active += 1;
                pane.tabs.insert(pane.active, tab);
            }
            None => {
                pane.tabs.push(tab);
                pane.active = pane.tabs.len() - 1;
            }
        }
        true
    }

    /// Activates tab `index` (0-based) of the active pane, if it exists.
    pub fn goto_tab(&mut self, index: usize) {
        let pane = self.pane_mut();
        if index < pane.tabs.len() {
            pane.active = index;
        }
    }

    /// Activates the last tab of the active pane.
    pub fn goto_last_tab(&mut self) {
        let pane = self.pane_mut();
        pane.active = pane.tabs.len().saturating_sub(1);
    }

    pub fn next_tab(&mut self) {
        let pane = self.pane_mut();
        if !pane.tabs.is_empty() {
            pane.active = (pane.active + 1) % pane.tabs.len();
        }
    }

    pub fn previous_tab(&mut self) {
        let pane = self.pane_mut();
        if !pane.tabs.is_empty() {
            pane.active = (pane.active + pane.tabs.len() - 1) % pane.tabs.len();
        }
    }

    /// Switches the active tab between editing and the reading view.
    pub fn toggle_reading(&mut self) {
        let pane = self.pane_mut();
        if let Some(t) = pane.tabs.get_mut(pane.active) {
            t.reading = !t.reading;
        }
    }

    /// Every tab shown (pane index, tab index), stacked panes included.
    pub fn shown_tabs(&self) -> Vec<(usize, usize)> {
        self.panes
            .iter()
            .enumerate()
            .flat_map(|(i, p)| p.shown().into_iter().map(move |t| (i, t)))
            .collect()
    }

    /// Stacks or unstacks the active pane's tabs.
    pub fn toggle_stacked(&mut self) {
        let pane = self.pane_mut();
        pane.stacked = !pane.stacked;
    }

    pub fn toggle_pin(&mut self) {
        let pane = self.pane_mut();
        if let Some(t) = pane.tabs.get_mut(pane.active) {
            t.pinned = !t.pinned;
        }
    }

    /// Splits right: a new pane showing the active note.
    pub fn split_right(&mut self) {
        let tab = Tab {
            path: self.active_path().map(str::to_string),
            ..Tab::default()
        };
        self.panes.insert(
            self.active_pane + 1,
            Pane {
                tabs: vec![tab],
                active: 0,
                stacked: false,
            },
        );
        self.active_pane += 1;
    }

    pub fn focus_pane(&mut self, pane: usize) {
        if pane < self.panes.len() {
            self.active_pane = pane;
        }
    }

    pub fn go_back(&mut self) {
        let pane = self.pane_mut();
        if let Some(tab) = pane.tabs.get_mut(pane.active)
            && let Some(prev) = tab.back.pop()
            && let Some(cur) = tab.path.replace(prev)
        {
            tab.forward.push(cur);
        }
    }

    pub fn go_forward(&mut self) {
        let pane = self.pane_mut();
        if let Some(tab) = pane.tabs.get_mut(pane.active)
            && let Some(next) = tab.forward.pop()
            && let Some(cur) = tab.path.replace(next)
        {
            tab.back.push(cur);
        }
    }

    /// A note was renamed or moved: every tab and history entry follows.
    pub fn rename(&mut self, old: &str, new: &str) {
        let open = self.panes.iter_mut().flat_map(|p| p.tabs.iter_mut());
        for tab in open.chain(self.closed.iter_mut()) {
            for p in tab
                .path
                .iter_mut()
                .chain(tab.back.iter_mut())
                .chain(tab.forward.iter_mut())
            {
                if p == old {
                    *p = new.to_string();
                }
            }
        }
    }

    /// A note was deleted: tabs showing it go back in history or become
    /// empty, and it leaves every history.
    pub fn remove(&mut self, path: &str) {
        for tab in self.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()) {
            tab.back.retain(|p| p != path);
            tab.forward.retain(|p| p != path);
            if tab.path.as_deref() == Some(path) {
                tab.path = tab.back.pop();
            }
        }
        for tab in &mut self.closed {
            tab.back.retain(|p| p != path);
            tab.forward.retain(|p| p != path);
            if tab.path.as_deref() == Some(path) {
                tab.path = tab.back.pop();
            }
        }
        self.closed.retain(|t| t.path.is_some() || t.graph);
    }

    /// Every note shown in some tab (each once).
    pub fn open_paths(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for p in self
            .panes
            .iter()
            .flat_map(|p| &p.tabs)
            .filter_map(|t| t.path.as_deref())
        {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn reopen_closed_tabs_and_goto() {
        let mut w = Workspace::default();
        w.open("a.md");
        w.open_in_new_tab("b.md");
        w.open_in_new_tab("c.md");
        w.goto_tab(0);
        assert_eq!(w.active_path(), Some("a.md"));
        w.goto_tab(7);
        assert_eq!(w.active_path(), Some("a.md"));
        w.goto_last_tab();
        assert_eq!(w.active_path(), Some("c.md"));
        w.close_active_tab();
        w.goto_tab(0);
        w.close_active_tab();
        assert_eq!(w.pane().tabs.len(), 1);
        // The last closed comes back first, after the active tab.
        assert!(w.reopen_closed_tab());
        assert_eq!(w.active_path(), Some("a.md"));
        assert_eq!(w.pane().active, 1);
        w.rename("c.md", "d.md");
        assert!(w.reopen_closed_tab());
        assert_eq!(w.active_path(), Some("d.md"));
        assert!(!w.reopen_closed_tab());
        // Deleted notes are not reopened; empty tabs are never kept.
        w.close_active_tab();
        w.remove("d.md");
        w.new_tab();
        w.close_active_tab();
        assert!(!w.reopen_closed_tab());
        // An empty new tab is replaced, not kept beside it.
        let mut w = Workspace::default();
        w.open("a.md");
        w.close_active_tab();
        assert!(w.reopen_closed_tab());
        assert_eq!(w.pane().tabs.len(), 1);
        assert_eq!(w.active_path(), Some("a.md"));
    }

    use super::*;

    #[test]
    fn stacked_panes_show_every_tab_and_are_saved() {
        let mut w = Workspace::default();
        w.open("a.md");
        w.open_in_new_tab("b.md");
        w.split_right();
        assert_eq!(w.shown_tabs(), [(0, 1), (1, 0)]);
        w.focus_pane(0);
        w.toggle_stacked();
        assert_eq!(w.shown_tabs(), [(0, 0), (0, 1), (1, 0)]);
        let back = Workspace::restore(&w.snapshot(), |_| true);
        assert!(back.panes[0].stacked && !back.panes[1].stacked);
        w.toggle_stacked();
        assert_eq!(w.pane().shown(), [1]);
    }

    #[test]
    fn open_replaces_active_tab_with_history() {
        let mut w = Workspace::default();
        w.open("a.md");
        w.open("b.md");
        assert_eq!(w.active_path(), Some("b.md"));
        assert_eq!(w.pane().tabs.len(), 1);
        w.go_back();
        assert_eq!(w.active_path(), Some("a.md"));
        w.go_forward();
        assert_eq!(w.active_path(), Some("b.md"));
        w.go_back();
        w.open("c.md"); // a new navigation clears forward history
        w.go_forward();
        assert_eq!(w.active_path(), Some("c.md"));
    }

    #[test]
    fn tabs_pins_and_closing() {
        let mut w = Workspace::default();
        w.open("a.md");
        w.toggle_pin();
        w.open("b.md"); // pinned tab: opens a new one
        assert_eq!(w.pane().tabs.len(), 2);
        w.open_in_new_tab("a.md"); // already open: focus it
        assert_eq!((w.pane().tabs.len(), w.active_path()), (2, Some("a.md")));
        w.next_tab();
        assert_eq!(w.active_path(), Some("b.md"));
        w.previous_tab();
        w.close_active_tab();
        assert_eq!(w.active_path(), Some("b.md"));
        w.close_active_tab();
        assert_eq!((w.pane().tabs.len(), w.active_path()), (1, None));
    }

    #[test]
    fn close_any_tab_keeps_the_right_one_active() {
        let mut w = Workspace::default();
        w.open("A.md");
        w.open_in_new_tab("B.md");
        w.open_in_new_tab("C.md");
        w.close_tab(0, 0);
        assert_eq!(w.active_path(), Some("C.md"));
        w.close_tab(0, 1);
        assert_eq!(w.active_path(), Some("B.md"));
        w.split_right();
        w.open("D.md");
        w.close_tab(0, 0);
        assert_eq!(w.panes.len(), 1);
        assert_eq!(w.active_path(), Some("D.md"));
        w.close_tab(0, 0);
        assert_eq!(w.panes[0].tabs.len(), 1);
        assert_eq!(w.active_path(), None);
    }

    #[test]
    fn dragged_tabs_move_within_and_between_panes() {
        let paths = |w: &Workspace, p: usize| -> Vec<String> {
            w.panes[p]
                .tabs
                .iter()
                .map(|t| t.path.clone().unwrap_or_default())
                .collect()
        };
        let mut w = Workspace::default();
        w.open("A.md");
        w.open_in_new_tab("B.md");
        w.open_in_new_tab("C.md");
        // Drag A after C (drop on the slot past the end).
        w.move_tab(0, 0, 0, 3);
        assert_eq!(paths(&w, 0), ["B.md", "C.md", "A.md"]);
        assert_eq!(w.active_path(), Some("A.md"));
        // Drag A before B.
        w.move_tab(0, 2, 0, 0);
        assert_eq!(paths(&w, 0), ["A.md", "B.md", "C.md"]);
        // Into another pane.
        w.split_right();
        w.open("D.md");
        w.move_tab(0, 1, 1, 0);
        assert_eq!(paths(&w, 0), ["A.md", "C.md"]);
        assert_eq!(paths(&w, 1), ["B.md", "D.md"]);
        assert_eq!((w.active_pane, w.active_path()), (1, Some("B.md")));
        // Emptying the first pane closes it.
        w.move_tab(0, 0, 1, 9);
        w.move_tab(0, 0, 1, 9);
        assert_eq!(w.panes.len(), 1);
        assert_eq!(paths(&w, 0), ["B.md", "D.md", "A.md", "C.md"]);
        assert_eq!(w.active_path(), Some("C.md"));
        // Out-of-range moves are ignored.
        w.move_tab(3, 0, 0, 0);
        assert_eq!(w.panes[0].tabs.len(), 4);
    }

    #[test]
    fn splits_rename_and_remove() {
        let mut w = Workspace::default();
        w.open("a.md");
        w.open("b.md");
        w.split_right();
        assert_eq!(
            (w.panes.len(), w.active_pane, w.active_path()),
            (2, 1, Some("b.md"))
        );
        w.open("c.md");
        assert_eq!(w.open_paths(), ["b.md", "c.md"]);
        w.rename("b.md", "x/b.md");
        assert_eq!(w.panes[0].tabs[0].path.as_deref(), Some("x/b.md"));
        w.remove("x/b.md");
        assert_eq!(w.panes[0].tabs[0].path.as_deref(), Some("a.md"));
        w.close_active_tab(); // closes pane 1
        assert_eq!((w.panes.len(), w.active_pane), (1, 0));
    }

    #[test]
    fn graph_tab_opens_once_keeps_notes_beside_it_and_is_saved() {
        let mut w = Workspace::default();
        w.open("A.md");
        w.open_graph();
        assert!(w.graph_active());
        assert_eq!(w.active_path(), None);
        w.open("B.md");
        assert_eq!(w.pane().tabs.len(), 3, "the note opened in a new tab");
        w.open_graph();
        assert!(w.graph_active());
        assert_eq!(w.pane().tabs.len(), 3);
        let back = Workspace::restore(&w.snapshot(), |_| true);
        assert_eq!(back.pane().tabs.iter().filter(|t| t.graph).count(), 1);
    }
}
