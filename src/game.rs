use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Instant;

pub const WORLD_SIZE: f32 = 2400.0;
pub const TARGET_PELLETS: usize = 300;
pub const START_MASS: f32 = 25.0;
pub const PELLET_MASS: f32 = 1.5;
pub const EJECT_MASS: f32 = 12.0;
pub const MIN_SPLIT_MASS: f32 = 36.0;
pub const MIN_EJECT_MASS: f32 = 32.0;
pub const MAX_CELLS_PER_PLAYER: usize = 8;

pub const PALETTE: [&str; 12] = [
    "#ff595e", "#ff924c", "#ffca3a", "#8ac926", "#1982c4", "#6a4c93",
    "#00bbf9", "#00f5d4", "#f15bb5", "#fee440", "#9b5de5", "#43aa8b",
];

#[inline]
pub fn mass_to_radius(mass: f32) -> f32 {
    (mass.max(1.0) * 12.0).sqrt()
}

#[derive(Debug, Clone)]
pub struct Cell {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub mass: f32,
    pub merge_timer: f32,
}

impl Cell {
    #[inline]
    pub fn radius(&self) -> f32 {
        mass_to_radius(self.mass)
    }
}

#[derive(Debug, Clone)]
pub struct Player {
    pub id: u64,
    pub name: String,
    pub color: &'static str,
    pub cells: Vec<Cell>,
    pub target_x: f32,
    pub target_y: f32,
    pub alive: bool,
    pub max_mass: f32,
    pub spawned_at: Instant,
}

impl Player {
    pub fn total_mass(&self) -> f32 {
        self.cells.iter().map(|c| c.mass).sum()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Pellet {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    pub color_idx: u8,
}

#[derive(Debug, Clone)]
pub struct EjectedMass {
    pub id: u64,
    pub owner_id: u64,
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub mass: f32,
    pub color: &'static str,
    pub grace: f32,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientMsg {
    Join { name: String },
    Input { x: f32, y: f32 },
    Split,
    Eject,
}

#[derive(Debug, Serialize, Clone)]
pub struct PlayerView {
    pub id: u64,
    pub name: String,
    pub color: &'static str,
    /// [cell_id, x, y, radius]
    pub cells: Vec<(u64, f32, f32, f32)>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerMsg {
    Init {
        id: u64,
        world: f32,
        /// [id, x, y, color_idx]
        pellets: Vec<(u64, f32, f32, u8)>,
    },
    Tick {
        players: Vec<PlayerView>,
        /// [id, x, y, radius, color]
        ejected: Vec<(u64, f32, f32, f32, &'static str)>,
        /// Newly spawned pellets since last tick
        added: Vec<(u64, f32, f32, u8)>,
        /// Removed pellet IDs since last tick
        removed: Vec<u64>,
        /// Top 10 leaderboard: [name, mass]
        lb: Vec<(String, u32)>,
        online: usize,
    },
    Dead {
        killer: String,
        max_mass: u32,
        survived_secs: u64,
    },
}

#[derive(Debug, Clone)]
pub struct DeathNotice {
    pub player_id: u64,
    pub killer: String,
    pub max_mass: u32,
    pub survived_secs: u64,
}

pub struct GameWorld {
    next_id: u64,
    pub players: HashMap<u64, Player>,
    pub pellets: HashMap<u64, Pellet>,
    pub ejected: Vec<EjectedMass>,
    pending_added: Vec<(u64, f32, f32, u8)>,
    pending_removed: Vec<u64>,
}

impl GameWorld {
    pub fn new() -> Self {
        let mut world = Self {
            next_id: 1,
            players: HashMap::new(),
            pellets: HashMap::new(),
            ejected: Vec::new(),
            pending_added: Vec::new(),
            pending_removed: Vec::new(),
        };
        world.refill_pellets();
        world.pending_added.clear();
        world
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn register_connection(&mut self) -> u64 {
        self.alloc_id()
    }

    pub fn init_message(&self, player_id: u64) -> ServerMsg {
        let pellets = self
            .pellets
            .values()
            .map(|p| (p.id, round1(p.x), round1(p.y), p.color_idx))
            .collect();
        ServerMsg::Init {
            id: player_id,
            world: WORLD_SIZE,
            pellets,
        }
    }

    pub fn spawn_player(&mut self, player_id: u64, raw_name: &str) {
        let mut rng = rand::thread_rng();
        let name = sanitize_name(raw_name);
        let color = PALETTE[rng.gen_range(0..PALETTE.len())];
        let (x, y) = self.pick_safe_spawn();
        let cell_id = self.alloc_id();

        let player = Player {
            id: player_id,
            name,
            color,
            cells: vec![Cell {
                id: cell_id,
                x,
                y,
                vx: 0.0,
                vy: 0.0,
                mass: START_MASS,
                merge_timer: 0.0,
            }],
            target_x: x,
            target_y: y,
            alive: true,
            max_mass: START_MASS,
            spawned_at: Instant::now(),
        };
        self.players.insert(player_id, player);
    }

    pub fn remove_player(&mut self, player_id: u64) {
        self.players.remove(&player_id);
    }

    pub fn set_input(&mut self, player_id: u64, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        if let Some(p) = self.players.get_mut(&player_id) {
            if p.alive {
                p.target_x = x.clamp(0.0, WORLD_SIZE);
                p.target_y = y.clamp(0.0, WORLD_SIZE);
            }
        }
    }

    pub fn split_player(&mut self, player_id: u64) {
        let Some(p) = self.players.get(&player_id) else {
            return;
        };
        if !p.alive || p.cells.len() >= MAX_CELLS_PER_PLAYER {
            return;
        }
        let target_x = p.target_x;
        let target_y = p.target_y;
        let existing_count = p.cells.len();

        // Collect indices eligible to split
        let mut new_cells = Vec::new();
        let mut updates: Vec<(usize, f32, f32)> = Vec::new();
        let mut slots = MAX_CELLS_PER_PLAYER - existing_count;

        for (idx, cell) in p.cells.iter().enumerate() {
            if slots == 0 {
                break;
            }
            if cell.mass < MIN_SPLIT_MASS {
                continue;
            }
            let half = cell.mass * 0.5;
            let dx = target_x - cell.x;
            let dy = target_y - cell.y;
            let dist = (dx * dx + dy * dy).sqrt();
            let (nx, ny) = if dist > 1.0 {
                (dx / dist, dy / dist)
            } else {
                (1.0, 0.0)
            };
            let r = mass_to_radius(half);
            let merge_t = 10.0 + half * 0.02;
            updates.push((idx, half, merge_t));
            let new_id = {
                let id = self.next_id;
                self.next_id += 1;
                id
            };
            new_cells.push(Cell {
                id: new_id,
                x: (cell.x + nx * r).clamp(r, WORLD_SIZE - r),
                y: (cell.y + ny * r).clamp(r, WORLD_SIZE - r),
                vx: nx * 740.0,
                vy: ny * 740.0,
                mass: half,
                merge_timer: merge_t,
            });
            slots -= 1;
        }

        if let Some(p) = self.players.get_mut(&player_id) {
            for (idx, half, merge_t) in updates {
                p.cells[idx].mass = half;
                p.cells[idx].merge_timer = p.cells[idx].merge_timer.max(merge_t);
            }
            p.cells.extend(new_cells);
        }
    }

    pub fn eject_mass(&mut self, player_id: u64) {
        let Some(p) = self.players.get(&player_id) else {
            return;
        };
        if !p.alive {
            return;
        }
        let target_x = p.target_x;
        let target_y = p.target_y;
        let color = p.color;

        let mut spawned = Vec::new();
        let mut decrements = Vec::new();

        for (idx, cell) in p.cells.iter().enumerate() {
            if cell.mass < MIN_EJECT_MASS {
                continue;
            }
            let dx = target_x - cell.x;
            let dy = target_y - cell.y;
            let dist = (dx * dx + dy * dy).sqrt();
            let (nx, ny) = if dist > 1.0 {
                (dx / dist, dy / dist)
            } else {
                (1.0, 0.0)
            };
            let r = cell.radius();
            let id = {
                let nid = self.next_id;
                self.next_id += 1;
                nid
            };
            decrements.push(idx);
            spawned.push(EjectedMass {
                id,
                owner_id: player_id,
                x: (cell.x + nx * (r + 8.0)).clamp(8.0, WORLD_SIZE - 8.0),
                y: (cell.y + ny * (r + 8.0)).clamp(8.0, WORLD_SIZE - 8.0),
                vx: nx * 640.0,
                vy: ny * 640.0,
                mass: EJECT_MASS,
                color,
                grace: 0.25,
            });
        }

        if let Some(p) = self.players.get_mut(&player_id) {
            for idx in decrements {
                p.cells[idx].mass -= EJECT_MASS;
            }
        }
        self.ejected.extend(spawned);
    }

    fn pick_safe_spawn(&self) -> (f32, f32) {
        let mut rng = rand::thread_rng();
        let margin = 120.0;
        let mut best = (
            rng.gen_range(margin..WORLD_SIZE - margin),
            rng.gen_range(margin..WORLD_SIZE - margin),
        );
        let mut best_min_dist = -1.0f32;

        for _ in 0..12 {
            let x = rng.gen_range(margin..WORLD_SIZE - margin);
            let y = rng.gen_range(margin..WORLD_SIZE - margin);
            let mut min_d = f32::MAX;
            for p in self.players.values().filter(|p| p.alive) {
                for c in &p.cells {
                    let d = ((c.x - x).powi(2) + (c.y - y).powi(2)).sqrt() - c.radius();
                    if d < min_d {
                        min_d = d;
                    }
                }
            }
            if min_d > best_min_dist {
                best_min_dist = min_d;
                best = (x, y);
            }
        }
        best
    }

    fn refill_pellets(&mut self) {
        let mut rng = rand::thread_rng();
        while self.pellets.len() < TARGET_PELLETS {
            let id = {
                let nid = self.next_id;
                self.next_id += 1;
                nid
            };
            let x = rng.gen_range(24.0..WORLD_SIZE - 24.0);
            let y = rng.gen_range(24.0..WORLD_SIZE - 24.0);
            let color_idx = rng.gen_range(0..PALETTE.len()) as u8;
            self.pellets.insert(id, Pellet { id, x, y, color_idx });
            self.pending_added.push((id, round1(x), round1(y), color_idx));
        }
    }

    /// Advance the game simulation by `dt` seconds and return the broadcast tick message
    /// along with any death notifications.
    pub fn step(&mut self, dt: f32) -> (ServerMsg, Vec<DeathNotice>) {
        // 1. Move players' cells & handle passive decay + sibling separation/merging
        for player in self.players.values_mut() {
            if !player.alive {
                continue;
            }
            let tx = player.target_x;
            let ty = player.target_y;

            for cell in &mut player.cells {
                let r = cell.radius();
                let dx = tx - cell.x;
                let dy = ty - cell.y;
                let dist = (dx * dx + dy * dy).sqrt();
                let max_speed = 310.0 / (r / 17.0).powf(0.42);
                if dist > 2.0 {
                    let factor = (dist / 60.0).min(1.0);
                    let speed = max_speed * factor;
                    cell.x += (dx / dist) * speed * dt;
                    cell.y += (dy / dist) * speed * dt;
                }

                // Apply split velocity impulse with exponential drag
                cell.x += cell.vx * dt;
                cell.y += cell.vy * dt;
                let drag = (-5.5 * dt).exp();
                cell.vx *= drag;
                cell.vy *= drag;
                if cell.vx.abs() < 1.0 {
                    cell.vx = 0.0;
                }
                if cell.vy.abs() < 1.0 {
                    cell.vy = 0.0;
                }

                // Gentle passive decay for large cells
                if cell.mass > 150.0 {
                    cell.mass -= cell.mass * 0.002 * dt;
                }

                cell.merge_timer = (cell.merge_timer - dt).max(0.0);

                // Clamp inside arena
                let r = cell.radius();
                cell.x = cell.x.clamp(r, WORLD_SIZE - r);
                cell.y = cell.y.clamp(r, WORLD_SIZE - r);
            }

            // Sibling push-apart or re-merge
            let mut merged_away = vec![false; player.cells.len()];
            for i in 0..player.cells.len() {
                if merged_away[i] {
                    continue;
                }
                for j in (i + 1)..player.cells.len() {
                    if merged_away[j] {
                        continue;
                    }
                    let dx = player.cells[j].x - player.cells[i].x;
                    let dy = player.cells[j].y - player.cells[i].y;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let ri = player.cells[i].radius();
                    let rj = player.cells[j].radius();
                    let min_dist = ri + rj;

                    let can_merge =
                        player.cells[i].merge_timer <= 0.0 && player.cells[j].merge_timer <= 0.0;

                    if can_merge && dist < min_dist * 0.65 {
                        // Merge smaller into larger
                        if player.cells[i].mass >= player.cells[j].mass {
                            player.cells[i].mass += player.cells[j].mass;
                            merged_away[j] = true;
                        } else {
                            player.cells[j].mass += player.cells[i].mass;
                            merged_away[i] = true;
                            break;
                        }
                    } else if !can_merge && dist < min_dist && dist > 0.001 {
                        let overlap = (min_dist - dist) * 0.5;
                        let nx = dx / dist;
                        let ny = dy / dist;
                        player.cells[i].x = (player.cells[i].x - nx * overlap).clamp(ri, WORLD_SIZE - ri);
                        player.cells[i].y = (player.cells[i].y - ny * overlap).clamp(ri, WORLD_SIZE - ri);
                        player.cells[j].x = (player.cells[j].x + nx * overlap).clamp(rj, WORLD_SIZE - rj);
                        player.cells[j].y = (player.cells[j].y + ny * overlap).clamp(rj, WORLD_SIZE - rj);
                    }
                }
            }
            if merged_away.iter().any(|&m| m) {
                let mut idx = 0;
                player.cells.retain(|_| {
                    let keep = !merged_away[idx];
                    idx += 1;
                    keep
                });
            }
        }

        // 2. Move ejected mass pellets
        for ej in &mut self.ejected {
            ej.x += ej.vx * dt;
            ej.y += ej.vy * dt;
            let drag = (-4.5 * dt).exp();
            ej.vx *= drag;
            ej.vy *= drag;
            ej.grace = (ej.grace - dt).max(0.0);
            let r = mass_to_radius(ej.mass);
            ej.x = ej.x.clamp(r, WORLD_SIZE - r);
            ej.y = ej.y.clamp(r, WORLD_SIZE - r);
        }

        // 3. Eat food pellets
        let mut eaten_pellets = Vec::new();
        for player in self.players.values_mut().filter(|p| p.alive) {
            for cell in &mut player.cells {
                let r_sq = cell.radius().powi(2);
                for pellet in self.pellets.values() {
                    let dx = pellet.x - cell.x;
                    let dy = pellet.y - cell.y;
                    if dx * dx + dy * dy < r_sq {
                        cell.mass += PELLET_MASS;
                        eaten_pellets.push(pellet.id);
                    }
                }
            }
        }
        for pid in eaten_pellets {
            if self.pellets.remove(&pid).is_some() {
                self.pending_removed.push(pid);
            }
        }

        // 4. Eat ejected mass
        let mut eaten_ejected = vec![false; self.ejected.len()];
        for player in self.players.values_mut().filter(|p| p.alive) {
            for cell in &mut player.cells {
                let r = cell.radius();
                for (ei, ej) in self.ejected.iter().enumerate() {
                    if eaten_ejected[ei] {
                        continue;
                    }
                    if ej.owner_id == player.id && ej.grace > 0.0 {
                        continue;
                    }
                    let dx = ej.x - cell.x;
                    let dy = ej.y - cell.y;
                    if dx * dx + dy * dy < r * r {
                        cell.mass += ej.mass;
                        eaten_ejected[ei] = true;
                    }
                }
            }
        }
        if eaten_ejected.iter().any(|&e| e) {
            let mut idx = 0;
            self.ejected.retain(|_| {
                let keep = !eaten_ejected[idx];
                idx += 1;
                keep
            });
        }

        // 5. Player vs Player cell eating
        let alive_ids: Vec<u64> = self
            .players
            .values()
            .filter(|p| p.alive)
            .map(|p| p.id)
            .collect();

        // Snapshot (player_id, cell_idx, x, y, mass, radius)
        let mut snaps: Vec<(u64, usize, f32, f32, f32, f32)> = Vec::new();
        for &pid in &alive_ids {
            if let Some(p) = self.players.get(&pid) {
                for (ci, c) in p.cells.iter().enumerate() {
                    snaps.push((pid, ci, c.x, c.y, c.mass, c.radius()));
                }
            }
        }

        let mut eaten_cells: Vec<(u64, usize, u64, usize, f32)> = Vec::new();
        let mut consumed_victim: HashMap<(u64, usize), bool> = HashMap::new();

        for i in 0..snaps.len() {
            for j in 0..snaps.len() {
                let (pa, ca, xa, ya, ma, ra) = snaps[i];
                let (pb, cb, xb, yb, mb, rb) = snaps[j];
                if pa == pb {
                    continue;
                }
                if consumed_victim.contains_key(&(pb, cb)) || consumed_victim.contains_key(&(pa, ca))
                {
                    continue;
                }
                if ma > mb * 1.15 {
                    let dx = xa - xb;
                    let dy = ya - yb;
                    let dist = (dx * dx + dy * dy).sqrt();
                    if dist < (ra - rb * 0.35).max(ra * 0.4) {
                        consumed_victim.insert((pb, cb), true);
                        eaten_cells.push((pa, ca, pb, cb, mb));
                    }
                }
            }
        }

        let mut last_killer: HashMap<u64, String> = HashMap::new();
        for (pa, ca, pb, _cb, gained) in &eaten_cells {
            if let Some(killer_name) = self.players.get(pa).map(|p| p.name.clone()) {
                last_killer.insert(*pb, killer_name);
            }
            if let Some(attacker) = self.players.get_mut(pa) {
                if let Some(cell) = attacker.cells.get_mut(*ca) {
                    cell.mass += gained;
                }
            }
        }

        let mut deaths = Vec::new();
        if !consumed_victim.is_empty() {
            for player in self.players.values_mut() {
                if !player.alive {
                    continue;
                }
                let pid = player.id;
                let mut idx = 0;
                player.cells.retain(|_| {
                    let dead_cell = consumed_victim.contains_key(&(pid, idx));
                    idx += 1;
                    !dead_cell
                });
                if player.cells.is_empty() {
                    player.alive = false;
                    deaths.push(DeathNotice {
                        player_id: pid,
                        killer: last_killer
                            .remove(&pid)
                            .unwrap_or_else(|| "Inconnu".to_string()),
                        max_mass: player.max_mass.round() as u32,
                        survived_secs: player.spawned_at.elapsed().as_secs(),
                    });
                }
            }
        }

        // Update max_mass for living players
        for player in self.players.values_mut().filter(|p| p.alive) {
            let tm = player.total_mass();
            if tm > player.max_mass {
                player.max_mass = tm;
            }
        }

        // 6. Refill pellets
        self.refill_pellets();

        // 7. Build broadcast snapshot
        let mut lb: Vec<(String, u32)> = self
            .players
            .values()
            .filter(|p| p.alive)
            .map(|p| (p.name.clone(), p.total_mass().round() as u32))
            .collect();
        lb.sort_by(|a, b| b.1.cmp(&a.1));
        lb.truncate(10);

        let online = self.players.values().filter(|p| p.alive).count();

        let players_view: Vec<PlayerView> = self
            .players
            .values()
            .filter(|p| p.alive)
            .map(|p| PlayerView {
                id: p.id,
                name: p.name.clone(),
                color: p.color,
                cells: p
                    .cells
                    .iter()
                    .map(|c| (c.id, round1(c.x), round1(c.y), round1(c.radius())))
                    .collect(),
            })
            .collect();

        let ejected_view: Vec<(u64, f32, f32, f32, &'static str)> = self
            .ejected
            .iter()
            .map(|e| (e.id, round1(e.x), round1(e.y), round1(mass_to_radius(e.mass)), e.color))
            .collect();

        let added = std::mem::take(&mut self.pending_added);
        let removed = std::mem::take(&mut self.pending_removed);

        (
            ServerMsg::Tick {
                players: players_view,
                ejected: ejected_view,
                added,
                removed,
                lb,
                online,
            },
            deaths,
        )
    }
}

fn sanitize_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(18)
        .collect();
    if cleaned.is_empty() {
        "Anonyme".to_string()
    } else {
        cleaned
    }
}

#[inline]
fn round1(v: f32) -> f32 {
    (v * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_bots_on_startup() {
        let world = GameWorld::new();
        assert!(world.players.is_empty());
        assert_eq!(world.pellets.len(), TARGET_PELLETS);
    }

    #[test]
    fn spawn_move_split_and_eat() {
        let mut world = GameWorld::new();
        let p1 = world.register_connection();
        let p2 = world.register_connection();
        world.spawn_player(p1, "Robin");
        world.spawn_player(p2, "Cible");

        // Place p1 (large) directly on top of p2 (small)
        world.players.get_mut(&p1).unwrap().cells[0].x = 1000.0;
        world.players.get_mut(&p1).unwrap().cells[0].y = 1000.0;
        world.players.get_mut(&p1).unwrap().cells[0].mass = 120.0;
        world.players.get_mut(&p1).unwrap().target_x = 1200.0;
        world.players.get_mut(&p1).unwrap().target_y = 1000.0;

        world.players.get_mut(&p2).unwrap().cells[0].x = 1005.0;
        world.players.get_mut(&p2).unwrap().cells[0].y = 1000.0;
        world.players.get_mut(&p2).unwrap().cells[0].mass = 25.0;

        let (_tick, deaths) = world.step(1.0 / 30.0);
        assert_eq!(deaths.len(), 1);
        assert_eq!(deaths[0].player_id, p2);
        assert_eq!(deaths[0].killer, "Robin");
        assert!(!world.players.get(&p2).unwrap().alive);

        // Split p1
        world.split_player(p1);
        assert_eq!(world.players.get(&p1).unwrap().cells.len(), 2);

        // Eject mass
        world.eject_mass(p1);
        assert_eq!(world.ejected.len(), 2);
    }
}
