//! The graph view without the drawing: which notes, tags, attachments and
//! unresolved links are nodes, which links join them ([`build`]), the
//! settings Obsidian keeps in `.obsidian/graph.json` ([`settings`]) and a
//! force-directed layout ([`layout`]).
//!
//! Follows the Obsidian Help page "Graph view": links and embeds both join
//! notes; tags and attachments are nodes only when turned on; "Existing
//! files only" hides unresolved links; orphans are nodes without links; the
//! search filter and colour groups use search syntax; a local graph shows
//! the notes within some links of one note.

pub mod layout;
pub mod settings;

use resolve::LinkTable;
use std::collections::HashMap;

/// What a node stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Note,
    Attachment,
    Tag,
    /// A link target with no file.
    Unresolved,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// Vault path for notes and attachments, `#tag` for tags, the target as
    /// written for unresolved links.
    pub id: String,
    pub label: String,
    pub kind: Kind,
    /// Index of the first colour group the note matches.
    pub group: Option<usize>,
    /// Links to and from this node.
    pub degree: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    /// `(from, to)` node indices, each pair once, no self links.
    pub edges: Vec<(u32, u32)>,
}

impl Graph {
    pub fn find(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.id == id)
    }

    /// For each node, the nodes linked to it (either way).
    pub fn neighbours(&self) -> Vec<Vec<u32>> {
        let mut out = vec![Vec::new(); self.nodes.len()];
        for &(a, b) in &self.edges {
            out[a as usize].push(b);
            out[b as usize].push(a);
        }
        out
    }
}

/// A Markdown note, parsed.
#[derive(Clone, Copy)]
pub struct NoteInput<'a> {
    pub path: &'a str,
    pub text: &'a str,
    pub doc: &'a ofm::Document,
}

/// A local graph: the notes within `depth` links of `center`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub center: String,
    pub depth: u32,
    /// Follow links into the notes reached (backlinks).
    pub incoming: bool,
    /// Follow links out of them.
    pub outgoing: bool,
    /// Also show links between the neighbours themselves.
    pub neighbour_links: bool,
}

impl Local {
    /// Obsidian's defaults: one step, both ways, no links between neighbours.
    pub fn around(center: impl Into<String>) -> Local {
        Local {
            center: center.into(),
            depth: 1,
            incoming: true,
            outgoing: true,
            neighbour_links: false,
        }
    }
}

/// How to build: from the settings (queries already parsed) and, for a
/// local graph, its centre.
pub struct Options<'a> {
    pub settings: &'a settings::Settings,
    /// The search filter, if any (parsed from `settings.search`).
    pub filter: Option<&'a search::Query>,
    /// Colour group queries, in the settings' order.
    pub groups: &'a [search::Query],
    pub local: Option<&'a Local>,
}

fn as_search<'a>(n: &NoteInput<'a>) -> search::Note<'a> {
    search::Note {
        path: n.path,
        text: Some(n.text),
        doc: Some(n.doc),
        modified: None,
        created: None,
    }
}

fn is_note(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".md")
}

fn label(path: &str) -> String {
    let name = resolve::basename(path);
    if is_note(name) {
        name[..name.len() - 3].to_string()
    } else {
        name.to_string()
    }
}

#[derive(Default)]
struct Builder {
    nodes: Vec<Node>,
    index: HashMap<(Kind, String), u32>,
    /// Each pair once, whatever the direction (what is drawn).
    edges: Vec<(u32, u32)>,
    /// Each direction once (what a local graph follows).
    directed: Vec<(u32, u32)>,
}

impl Builder {
    fn node(&mut self, kind: Kind, key: String, id: impl FnOnce() -> (String, String)) -> u32 {
        if let Some(&i) = self.index.get(&(kind, key.clone())) {
            return i;
        }
        let (id, label) = id();
        let i = self.nodes.len() as u32;
        self.nodes.push(Node {
            id,
            label,
            kind,
            group: None,
            degree: 0,
        });
        self.index.insert((kind, key), i);
        i
    }
}

/// Builds the graph of `notes` (every Markdown note) and `files` (every file
/// in the vault, for attachments), resolving links with `table`.
pub fn build(notes: &[NoteInput], files: &[String], table: &LinkTable, opts: &Options) -> Graph {
    let s = opts.settings;
    let mut b = Builder::default();
    let mut note_ids: Vec<u32> = Vec::with_capacity(notes.len());
    for n in notes {
        let i = b.node(Kind::Note, n.path.to_string(), || {
            (n.path.to_string(), label(n.path))
        });
        note_ids.push(i);
    }
    // A local graph shows attachments too when they are turned on, the
    // same as the global one.
    if s.show_attachments {
        for f in files.iter().filter(|f| !is_note(f)) {
            b.node(Kind::Attachment, f.clone(), || (f.clone(), label(f)));
        }
    }
    let mut raw: Vec<(u32, u32)> = Vec::new();
    for (n, &from) in notes.iter().zip(&note_ids) {
        for link in &n.doc.links {
            if link.target.is_empty() {
                continue;
            }
            let to = match table.resolve(&link.target, n.path) {
                Some(path) if is_note(path) => b.node(Kind::Note, path.to_string(), || {
                    (path.to_string(), label(path))
                }),
                Some(path) if s.show_attachments => {
                    b.node(Kind::Attachment, path.to_string(), || {
                        (path.to_string(), label(path))
                    })
                }
                Some(_) => continue,
                None if s.hide_unresolved => continue,
                None => {
                    let t = link.target.trim().to_string();
                    b.node(Kind::Unresolved, t.to_lowercase(), || {
                        (t.clone(), t.clone())
                    })
                }
            };
            raw.push((from, to));
        }
        if s.show_tags {
            let fm = n.doc.frontmatter.iter().flat_map(|f| f.tags.iter());
            for tag in fm.chain(n.doc.tags.iter().map(|t| &t.name)) {
                let to = b.node(Kind::Tag, tag.to_lowercase(), || {
                    (format!("#{tag}"), format!("#{tag}"))
                });
                raw.push((from, to));
            }
        }
    }

    // Which notes pass the search filter; colour groups.
    let mut keep = vec![true; b.nodes.len()];
    for (n, &i) in notes.iter().zip(&note_ids) {
        let note = as_search(n);
        if let Some(q) = opts.filter
            && !q.matches(&note)
        {
            keep[i as usize] = false;
        }
        b.nodes[i as usize].group = opts.groups.iter().position(|q| q.matches(&note));
    }
    if let Some(q) = opts.filter {
        // Attachments are files too: the filter sees their path.
        for (i, node) in b.nodes.iter().enumerate() {
            if node.kind == Kind::Attachment {
                keep[i] = q.matches(&search::Note::new(&node.id, None));
            }
        }
    }

    // Edges between kept nodes, once each way-independent pair.
    let mut seen = std::collections::HashSet::new();
    let mut seen_directed = std::collections::HashSet::new();
    let mut edges = Vec::new();
    let mut directed = Vec::new();
    for (a, c) in raw {
        if a == c || !keep[a as usize] || !keep[c as usize] {
            continue;
        }
        if seen_directed.insert((a, c)) {
            directed.push((a, c));
        }
        if seen.insert((a.min(c), a.max(c))) {
            edges.push((a, c));
        }
    }
    b.edges = edges;
    b.directed = directed;

    // Tags, unresolved links (and, with a filter, attachments) only show
    // when something kept links to them.
    let mut degree = vec![0u32; b.nodes.len()];
    for &(a, c) in &b.edges {
        degree[a as usize] += 1;
        degree[c as usize] += 1;
    }
    for (i, node) in b.nodes.iter().enumerate() {
        if matches!(node.kind, Kind::Tag | Kind::Unresolved) && degree[i] == 0 {
            keep[i] = false;
        }
    }

    if let Some(local) = opts.local {
        restrict_local(&b, &mut keep, local);
    } else if !s.show_orphans {
        for (i, k) in keep.iter_mut().enumerate() {
            if degree[i] == 0 {
                *k = false;
            }
        }
    }
    compact(b, &keep, opts.local)
}

/// Keeps only the nodes within `local.depth` links of the centre.
fn restrict_local(b: &Builder, keep: &mut [bool], local: &Local) {
    let center = b.nodes.iter().position(|n| n.id == local.center);
    let mut dist = vec![u32::MAX; b.nodes.len()];
    let Some(center) = center else {
        keep.iter_mut().for_each(|k| *k = false);
        return;
    };
    let mut out: Vec<Vec<u32>> = vec![Vec::new(); b.nodes.len()];
    let mut inc: Vec<Vec<u32>> = vec![Vec::new(); b.nodes.len()];
    for &(a, c) in &b.directed {
        out[a as usize].push(c);
        inc[c as usize].push(a);
    }
    dist[center] = 0;
    let mut frontier = vec![center as u32];
    for d in 1..=local.depth {
        let mut next = Vec::new();
        for &n in &frontier {
            let n = n as usize;
            let outs = local.outgoing.then_some(&out[n]).into_iter().flatten();
            let ins = local.incoming.then_some(&inc[n]).into_iter().flatten();
            for &m in outs.chain(ins) {
                if keep[m as usize] && dist[m as usize] == u32::MAX {
                    dist[m as usize] = d;
                    next.push(m);
                }
            }
        }
        frontier = next;
    }
    for (i, k) in keep.iter_mut().enumerate() {
        *k = *k && dist[i] != u32::MAX;
    }
    keep[center] = true;
}

/// Drops nodes not kept, renumbering edges, and counts degrees.
fn compact(b: Builder, keep: &[bool], local: Option<&Local>) -> Graph {
    let mut map = vec![u32::MAX; b.nodes.len()];
    let mut nodes = Vec::new();
    for (i, node) in b.nodes.into_iter().enumerate() {
        if keep[i] {
            map[i] = nodes.len() as u32;
            nodes.push(node);
        }
    }
    let center = local.and_then(|l| nodes.iter().position(|n| n.id == l.center));
    let mut edges = Vec::new();
    for (a, c) in b.edges {
        let (a, c) = (map[a as usize], map[c as usize]);
        if a == u32::MAX || c == u32::MAX {
            continue;
        }
        // Without neighbour links, a local graph shows only the centre's
        // own links at depth 1 (deeper levels need the links between).
        if let Some(l) = local
            && !l.neighbour_links
            && l.depth == 1
            && center.is_some_and(|ctr| a as usize != ctr && c as usize != ctr)
        {
            continue;
        }
        edges.push((a, c));
    }
    for &(a, c) in &edges {
        nodes[a as usize].degree += 1;
        nodes[c as usize].degree += 1;
    }
    Graph { nodes, edges }
}

#[cfg(test)]
mod tests {
    use super::*;
    use settings::Settings;

    struct Vault {
        notes: Vec<(String, String, ofm::Document)>,
        files: Vec<String>,
    }

    fn vault(notes: &[(&str, &str)], other: &[&str]) -> Vault {
        let notes: Vec<_> = notes
            .iter()
            .map(|(p, t)| (p.to_string(), t.to_string(), ofm::parse(t)))
            .collect();
        let mut files: Vec<String> = notes.iter().map(|n| n.0.clone()).collect();
        files.extend(other.iter().map(|s| s.to_string()));
        Vault { notes, files }
    }

    fn run(v: &Vault, s: &Settings, local: Option<&Local>) -> Graph {
        let inputs: Vec<NoteInput> = v
            .notes
            .iter()
            .map(|(p, t, d)| NoteInput {
                path: p,
                text: t,
                doc: d,
            })
            .collect();
        let table = LinkTable::new(v.files.iter().cloned());
        let filter =
            (!s.search.is_empty()).then(|| search::Query::parse(&s.search, false).unwrap());
        let groups: Vec<search::Query> = s
            .color_groups
            .iter()
            .map(|g| search::Query::parse(&g.query, false).unwrap())
            .collect();
        build(
            &inputs,
            &v.files,
            &table,
            &Options {
                settings: s,
                filter: filter.as_ref(),
                groups: &groups,
                local,
            },
        )
    }

    fn ids(g: &Graph) -> Vec<&str> {
        let mut v: Vec<&str> = g.nodes.iter().map(|n| n.id.as_str()).collect();
        v.sort();
        v
    }

    fn sample() -> Vault {
        vault(
            &[
                ("A.md", "[[B]] [[B]] ![[pic.png]] [[Missing]] #idea"),
                ("B.md", "back to [[A]] and [[C|see c]]"),
                ("C.md", "---\ntags: [idea]\n---\nalone"),
                ("Lonely.md", "nothing"),
                ("Sub/D.md", "[[C]]"),
            ],
            &["pic.png", "unused.pdf"],
        )
    }

    #[test]
    fn default_graph() {
        let g = run(&sample(), &Settings::default(), None);
        assert_eq!(
            ids(&g),
            ["A.md", "B.md", "C.md", "Lonely.md", "Missing", "Sub/D.md"]
        );
        // A–B once (both directions), B–C, A–Missing, D–C.
        assert_eq!(g.edges.len(), 4);
        let a = g.find("A.md").unwrap();
        assert_eq!(g.nodes[a].degree, 2);
        assert_eq!(g.nodes[a].label, "A");
        assert_eq!(g.nodes[g.find("Missing").unwrap()].kind, Kind::Unresolved);
    }

    #[test]
    fn toggles() {
        let v = sample();
        let s = Settings {
            show_tags: true,
            show_attachments: true,
            hide_unresolved: true,
            show_orphans: false,
            ..Settings::default()
        };
        let g = run(&v, &s, None);
        // Orphans hidden: Lonely.md and the unused attachment.
        assert_eq!(
            ids(&g),
            ["#idea", "A.md", "B.md", "C.md", "Sub/D.md", "pic.png"]
        );
        let tag = g.find("#idea").unwrap();
        assert_eq!(g.nodes[tag].degree, 2, "inline in A, frontmatter in C");
    }

    #[test]
    fn filter_and_groups() {
        let v = sample();
        let s = Settings {
            search: "-path:Sub".into(),
            color_groups: vec![settings::ColorGroup {
                query: "tag:#idea".into(),
                rgb: 0xff0000,
                alpha: 1.0,
            }],
            ..Settings::default()
        };
        let g = run(&v, &s, None);
        assert!(g.find("Sub/D.md").is_none());
        assert_eq!(g.nodes[g.find("A.md").unwrap()].group, Some(0));
        assert_eq!(g.nodes[g.find("C.md").unwrap()].group, Some(0));
        assert_eq!(g.nodes[g.find("B.md").unwrap()].group, None);
    }

    #[test]
    fn local_graph() {
        let v = sample();
        let s = Settings::default();
        let g = run(&v, &s, Some(&Local::around("C.md")));
        assert_eq!(ids(&g), ["B.md", "C.md", "Sub/D.md"]);
        assert_eq!(g.edges.len(), 2);
        let two = Local {
            depth: 2,
            ..Local::around("C.md")
        };
        let g = run(&v, &s, Some(&two));
        assert_eq!(ids(&g), ["A.md", "B.md", "C.md", "Sub/D.md"]);
        let out_only = Local {
            incoming: false,
            ..Local::around("B.md")
        };
        let g = run(&v, &s, Some(&out_only));
        assert_eq!(ids(&g), ["A.md", "B.md", "C.md"]);
        assert!(
            run(&v, &s, Some(&Local::around("Nope.md")))
                .nodes
                .is_empty()
        );
    }
}
