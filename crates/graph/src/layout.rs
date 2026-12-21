//! A force-directed layout: nodes repel each other (Barnes–Hut, so a tick
//! costs O(n log n)), links pull their ends to a set distance, a weak force
//! pulls everything to the centre, and the motion cools down until it
//! settles. [`Runner`] runs it on its own thread; the view only reads
//! positions and sends drags.

use crate::Graph;
use crate::settings::Settings;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

pub type Point = [f32; 2];

/// Force strengths in layout units (a node is a few units across).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Forces {
    pub center: f32,
    pub repel: f32,
    pub link: f32,
    pub distance: f32,
}

impl Forces {
    /// From Obsidian's sliders (centre 0–1, repel 0–20, link 0–1,
    /// distance 30–500).
    pub fn from_settings(s: &Settings) -> Forces {
        Forces {
            center: s.center_strength.max(0.0) * 0.04,
            repel: s.repel_strength.max(0.0) * 8.0,
            link: s.link_strength.max(0.0),
            distance: s.link_distance.max(1.0) * 0.12,
        }
    }
}

const ALPHA_MIN: f32 = 0.002;
const VELOCITY_DECAY: f32 = 0.4;
/// Barnes–Hut accuracy: a cell this far away (size/distance) counts as one
/// body.
const THETA2: f32 = 0.81;

pub struct Layout {
    pos: Vec<Point>,
    vel: Vec<Point>,
    fixed: Vec<Option<Point>>,
    edges: Vec<(u32, u32)>,
    /// Per link: strength and how much of the pull goes to the target end.
    link_strength: Vec<f32>,
    link_bias: Vec<f32>,
    forces: Forces,
    alpha: f32,
    alpha_target: f32,
    alpha_decay: f32,
}

/// Starting positions on a sunflower spiral: spread out evenly, the same
/// every time.
fn spiral(i: usize) -> Point {
    let r = 6.0 * (0.5 + i as f32).sqrt();
    let a = i as f32 * std::f32::consts::PI * (3.0 - 5f32.sqrt());
    [r * a.cos(), r * a.sin()]
}

impl Layout {
    /// A layout for `graph`; `start` gives known positions by node index
    /// (from an earlier layout of a similar graph), others start on a
    /// spiral.
    pub fn new(graph: &Graph, forces: Forces, start: impl Fn(usize) -> Option<Point>) -> Layout {
        let n = graph.nodes.len();
        let mut count = vec![0f32; n];
        for &(a, b) in &graph.edges {
            count[a as usize] += 1.0;
            count[b as usize] += 1.0;
        }
        let link_strength = graph
            .edges
            .iter()
            .map(|&(a, b)| 1.0 / count[a as usize].min(count[b as usize]).max(1.0))
            .collect();
        let link_bias = graph
            .edges
            .iter()
            .map(|&(a, b)| count[a as usize] / (count[a as usize] + count[b as usize]))
            .collect();
        Layout {
            pos: (0..n)
                .map(|i| start(i).unwrap_or_else(|| spiral(i)))
                .collect(),
            vel: vec![[0.0; 2]; n],
            fixed: vec![None; n],
            edges: graph.edges.clone(),
            link_strength,
            link_bias,
            forces,
            alpha: 1.0,
            alpha_target: 0.0,
            alpha_decay: 1.0 - ALPHA_MIN.powf(1.0 / 300.0),
        }
    }

    pub fn positions(&self) -> &[Point] {
        &self.pos
    }

    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    pub fn settled(&self) -> bool {
        self.alpha < ALPHA_MIN && self.alpha_target < ALPHA_MIN
    }

    /// Sets how much motion is left (1 at the start; a rebuilt graph that
    /// keeps most positions needs less).
    pub fn set_alpha(&mut self, alpha: f32) {
        self.alpha = alpha;
    }

    /// Warms the layout up again (after a change), to at least `alpha`.
    pub fn reheat(&mut self, alpha: f32) {
        self.alpha = self.alpha.max(alpha);
    }

    /// Keeps the motion going while something is dragged.
    pub fn set_target(&mut self, alpha: f32) {
        self.alpha_target = alpha;
    }

    /// Pins node `i` at `p`, or frees it.
    pub fn fix(&mut self, i: usize, p: Option<Point>) {
        if let Some(slot) = self.fixed.get_mut(i) {
            *slot = p;
            if let Some(p) = p {
                self.pos[i] = p;
                self.vel[i] = [0.0; 2];
            }
        }
    }

    pub fn set_forces(&mut self, forces: Forces) {
        self.forces = forces;
    }

    /// One tick of the simulation.
    pub fn step(&mut self) {
        self.alpha += (self.alpha_target - self.alpha) * self.alpha_decay;
        let alpha = self.alpha;
        self.apply_links(alpha);
        self.apply_repulsion(alpha);
        let center = self.forces.center * alpha;
        for i in 0..self.pos.len() {
            let v = &mut self.vel[i];
            v[0] -= self.pos[i][0] * center;
            v[1] -= self.pos[i][1] * center;
            if let Some(p) = self.fixed[i] {
                self.pos[i] = p;
                self.vel[i] = [0.0; 2];
            } else {
                v[0] *= 1.0 - VELOCITY_DECAY;
                v[1] *= 1.0 - VELOCITY_DECAY;
                self.pos[i][0] += v[0];
                self.pos[i][1] += v[1];
            }
        }
    }

    fn apply_links(&mut self, alpha: f32) {
        let f = self.forces;
        for (k, &(a, b)) in self.edges.iter().enumerate() {
            let (a, b) = (a as usize, b as usize);
            let mut dx = self.pos[b][0] + self.vel[b][0] - self.pos[a][0] - self.vel[a][0];
            let mut dy = self.pos[b][1] + self.vel[b][1] - self.pos[a][1] - self.vel[a][1];
            if dx == 0.0 && dy == 0.0 {
                dx = jiggle(k);
                dy = jiggle(k + 1);
            }
            let len = (dx * dx + dy * dy).sqrt();
            let pull = (len - f.distance) / len * alpha * f.link * self.link_strength[k];
            let (dx, dy) = (dx * pull, dy * pull);
            let bias = self.link_bias[k];
            self.vel[b][0] -= dx * bias;
            self.vel[b][1] -= dy * bias;
            self.vel[a][0] += dx * (1.0 - bias);
            self.vel[a][1] += dy * (1.0 - bias);
        }
    }

    fn apply_repulsion(&mut self, alpha: f32) {
        if self.pos.len() < 2 || self.forces.repel == 0.0 {
            return;
        }
        let tree = QuadTree::build(&self.pos);
        let strength = -self.forces.repel;
        for i in 0..self.pos.len() {
            let [fx, fy] = tree.force(&self.pos, i, strength * alpha);
            self.vel[i][0] += fx;
            self.vel[i][1] += fy;
        }
    }
}

/// A tiny deterministic nudge for nodes on the same spot.
fn jiggle(k: usize) -> f32 {
    ((k as f32 * 12.9898).sin() * 43758.547).fract() * 1e-3 + 1e-4
}

/// Cells of the Barnes–Hut tree: each holds the count and centre of mass of
/// the points inside it.
struct Cell {
    x0: f32,
    y0: f32,
    size: f32,
    count: f32,
    cx: f32,
    cy: f32,
    /// Children (0 = none), or the one point of a leaf.
    kids: [u32; 4],
    point: Option<u32>,
}

struct QuadTree {
    cells: Vec<Cell>,
}

impl QuadTree {
    fn build(pos: &[Point]) -> QuadTree {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in pos {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
        let size = (x1 - x0).max(y1 - y0).max(1.0) * 1.0001;
        let mut tree = QuadTree {
            cells: Vec::with_capacity(pos.len() * 2),
        };
        tree.cells.push(Cell::new(x0, y0, size));
        for i in 0..pos.len() {
            tree.insert(0, i as u32, pos, 0);
        }
        tree.summarize(0, pos);
        tree
    }

    fn insert(&mut self, cell: usize, i: u32, pos: &[Point], depth: u32) {
        let c = &mut self.cells[cell];
        c.count += 1.0;
        let is_leaf = c.kids == [0; 4];
        if is_leaf && c.point.is_none() && c.count == 1.0 {
            c.point = Some(i);
            return;
        }
        // Coincident points (or very deep): keep them in this leaf's count.
        if depth > 40 {
            return;
        }
        if let Some(old) = c.point.take() {
            let q = self.quadrant(cell, pos[old as usize]);
            let kid = self.kid(cell, q);
            self.insert(kid, old, pos, depth + 1);
        }
        let q = self.quadrant(cell, pos[i as usize]);
        let kid = self.kid(cell, q);
        self.insert(kid, i, pos, depth + 1);
    }

    fn quadrant(&self, cell: usize, p: Point) -> usize {
        let c = &self.cells[cell];
        let half = c.size / 2.0;
        (p[0] >= c.x0 + half) as usize + 2 * (p[1] >= c.y0 + half) as usize
    }

    fn kid(&mut self, cell: usize, q: usize) -> usize {
        if self.cells[cell].kids[q] == 0 {
            let c = &self.cells[cell];
            let half = c.size / 2.0;
            let (x0, y0) = (c.x0 + half * (q & 1) as f32, c.y0 + half * (q >> 1) as f32);
            self.cells.push(Cell::new(x0, y0, half));
            let new = (self.cells.len() - 1) as u32;
            self.cells[cell].kids[q] = new;
        }
        self.cells[cell].kids[q] as usize
    }

    /// Fills in each cell's centre of mass.
    fn summarize(&mut self, cell: usize, pos: &[Point]) -> (f32, f32, f32) {
        let kids = self.cells[cell].kids;
        let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
        if let Some(p) = self.cells[cell].point {
            let p = pos[p as usize];
            let count = self.cells[cell].count;
            (sx, sy, n) = (p[0] * count, p[1] * count, count);
        }
        for k in kids {
            if k != 0 {
                let (x, y, m) = self.summarize(k as usize, pos);
                sx += x;
                sy += y;
                n += m;
            }
        }
        let c = &mut self.cells[cell];
        if n > 0.0 {
            c.cx = sx / n;
            c.cy = sy / n;
        }
        (sx, sy, n)
    }

    /// The repulsion on point `i`.
    fn force(&self, pos: &[Point], i: usize, strength: f32) -> Point {
        let p = pos[i];
        let mut f = [0.0f32; 2];
        let mut stack = vec![0u32];
        while let Some(cell) = stack.pop() {
            let c = &self.cells[cell as usize];
            if c.count == 0.0 {
                continue;
            }
            let (mut dx, mut dy) = (c.cx - p[0], c.cy - p[1]);
            let mut d2 = dx * dx + dy * dy;
            let leaf = c.kids == [0; 4];
            if leaf || c.size * c.size < THETA2 * d2 {
                // Skip the point itself (alone in its leaf).
                let own = leaf && c.point == Some(i as u32);
                let count = if own { c.count - 1.0 } else { c.count };
                if count <= 0.0 {
                    continue;
                }
                if d2 < 1e-6 {
                    dx = jiggle(i);
                    dy = jiggle(i + 7);
                    d2 = dx * dx + dy * dy;
                }
                // Closer than one unit counts as one unit (no blow-ups).
                let d2 = d2.max(1.0);
                let w = strength * count / d2;
                f[0] += dx * w;
                f[1] += dy * w;
            } else {
                stack.extend(c.kids.iter().copied().filter(|&k| k != 0));
            }
        }
        f
    }
}

impl Cell {
    fn new(x0: f32, y0: f32, size: f32) -> Cell {
        Cell {
            x0,
            y0,
            size,
            count: 0.0,
            cx: 0.0,
            cy: 0.0,
            kids: [0; 4],
            point: None,
        }
    }
}

enum Command {
    Drag(usize, Point),
    Release(usize),
    Reheat(f32),
    Forces(Forces),
}

struct Shared {
    positions: RwLock<Arc<Vec<Point>>>,
    generation: AtomicU64,
    running: AtomicBool,
}

/// Runs a [`Layout`] on its own thread until it settles, and again after
/// each drag or reheat. Dropping the runner stops the thread.
pub struct Runner {
    tx: Sender<Command>,
    shared: Arc<Shared>,
}

impl Runner {
    pub fn start(layout: Layout) -> Runner {
        let (tx, rx) = channel();
        let shared = Arc::new(Shared {
            positions: RwLock::new(Arc::new(layout.positions().to_vec())),
            generation: AtomicU64::new(0),
            running: AtomicBool::new(true),
        });
        let thread_shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name("graph-layout".into())
            .spawn(move || run(layout, rx, thread_shared));
        Runner { tx, shared }
    }

    /// The latest positions, by node index.
    pub fn positions(&self) -> Arc<Vec<Point>> {
        self.shared.positions.read().unwrap().clone()
    }

    /// Bumped whenever positions change.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::Acquire)
    }

    /// Pins node `i` under the pointer and keeps the layout moving.
    pub fn drag(&self, i: usize, p: Point) {
        self.shared.running.store(true, Ordering::Release);
        let _ = self.tx.send(Command::Drag(i, p));
    }

    pub fn release(&self, i: usize) {
        let _ = self.tx.send(Command::Release(i));
    }

    pub fn reheat(&self, alpha: f32) {
        self.shared.running.store(true, Ordering::Release);
        let _ = self.tx.send(Command::Reheat(alpha));
    }

    pub fn set_forces(&self, forces: Forces) {
        self.reheat(0.5);
        let _ = self.tx.send(Command::Forces(forces));
    }
}

fn run(mut layout: Layout, rx: Receiver<Command>, shared: Arc<Shared>) {
    let apply = |layout: &mut Layout, cmd: Command| match cmd {
        Command::Drag(i, p) => {
            layout.fix(i, Some(p));
            layout.set_target(0.3);
            layout.reheat(0.3);
        }
        Command::Release(i) => {
            layout.fix(i, None);
            layout.set_target(0.0);
        }
        Command::Reheat(a) => layout.reheat(a),
        Command::Forces(f) => layout.set_forces(f),
    };
    loop {
        if layout.settled() {
            shared.running.store(false, Ordering::Release);
            // Sleep until told to move again; the view is gone when the
            // channel closes.
            match rx.recv() {
                Ok(cmd) => apply(&mut layout, cmd),
                Err(_) => return,
            }
            shared.running.store(true, Ordering::Release);
        }
        loop {
            match rx.try_recv() {
                Ok(cmd) => apply(&mut layout, cmd),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            }
        }
        // About one frame's worth of ticks, then publish.
        let start = Instant::now();
        while !layout.settled() && start.elapsed() < Duration::from_millis(12) {
            layout.step();
            // Small graphs: one tick per frame is plenty and looks smooth.
            if layout.positions().len() < 2000 {
                break;
            }
        }
        *shared.positions.write().unwrap() = Arc::new(layout.positions().to_vec());
        shared.generation.fetch_add(1, Ordering::AcqRel);
        let spent = start.elapsed();
        if spent < Duration::from_millis(16) {
            std::thread::sleep(Duration::from_millis(16) - spent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, Node};

    fn graph(n: usize, edges: &[(u32, u32)]) -> Graph {
        Graph {
            nodes: (0..n)
                .map(|i| Node {
                    id: i.to_string(),
                    label: i.to_string(),
                    kind: Kind::Note,
                    group: None,
                    degree: 0,
                })
                .collect(),
            edges: edges.to_vec(),
        }
    }

    fn dist(a: Point, b: Point) -> f32 {
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
    }

    #[test]
    fn linked_nodes_end_closer_than_unlinked_ones() {
        // Two clusters of five, joined by nothing.
        let mut edges = Vec::new();
        for c in [0u32, 5] {
            for i in 0..5 {
                for j in i + 1..5 {
                    edges.push((c + i, c + j));
                }
            }
        }
        let g = graph(10, &edges);
        let mut l = Layout::new(&g, Forces::from_settings(&Settings::default()), |_| None);
        let mut ticks = 0;
        while !l.settled() {
            l.step();
            ticks += 1;
        }
        assert!(ticks < 400, "settles ({ticks} ticks)");
        let p = l.positions();
        assert!(p.iter().all(|q| q[0].is_finite() && q[1].is_finite()));
        let within = dist(p[0], p[1]);
        let across = dist(p[0], p[5]);
        assert!(within < across, "within {within} across {across}");
    }

    #[test]
    fn coincident_points_and_pins() {
        let g = graph(3, &[(0, 1)]);
        let mut l = Layout::new(&g, Forces::from_settings(&Settings::default()), |_| {
            Some([0.0, 0.0])
        });
        l.fix(2, Some([50.0, 50.0]));
        for _ in 0..50 {
            l.step();
        }
        let p = l.positions();
        assert!(p.iter().all(|q| q[0].is_finite() && q[1].is_finite()));
        assert!(dist(p[0], p[1]) > 1.0, "pushed apart");
        assert_eq!(p[2], [50.0, 50.0]);
    }

    #[test]
    fn barnes_hut_close_to_exact() {
        let pos: Vec<Point> = (0..300).map(spiral).collect();
        let tree = QuadTree::build(&pos);
        for i in [0usize, 77, 299] {
            let approx = tree.force(&pos, i, -1.0);
            let mut exact = [0.0f32; 2];
            // The size of the forces involved, so near-cancelling sums (at
            // the spiral's centre) are judged fairly.
            let mut scale = 0.0f32;
            for (j, q) in pos.iter().enumerate() {
                if j == i {
                    continue;
                }
                let (dx, dy) = (q[0] - pos[i][0], q[1] - pos[i][1]);
                let d2 = (dx * dx + dy * dy).max(1.0);
                exact[0] -= dx / d2;
                exact[1] -= dy / d2;
                scale += d2.sqrt() / d2;
            }
            let err = dist(approx, exact) / scale;
            assert!(err < 0.05, "node {i}: error {err}");
        }
    }

    #[test]
    fn runner_settles_and_follows_drags() {
        let g = graph(30, &(1..30).map(|i| (0, i)).collect::<Vec<_>>());
        let r = Runner::start(Layout::new(
            &g,
            Forces::from_settings(&Settings::default()),
            |_| None,
        ));
        // About 300 frames of 16 ms; shared CI machines (macOS especially)
        // oversleep a lot, so the limits are generous.
        let deadline = Instant::now() + Duration::from_secs(120);
        while r.is_running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!r.is_running(), "settles");
        r.drag(3, [500.0, 500.0]);
        let g0 = r.generation();
        let deadline = Instant::now() + Duration::from_secs(30);
        while r.generation() < g0 + 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(r.positions()[3], [500.0, 500.0]);
        r.release(3);
    }
}
