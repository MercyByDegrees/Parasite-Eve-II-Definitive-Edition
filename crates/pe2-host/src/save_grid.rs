//! Memory-card selector. Directory indices go back to mc.c; the grid only
//! owns navigation and preview copies, never a writable reference to a card.
use crate::runtime::{irq, memcard};
use std::sync::{Mutex, atomic::Ordering};

const SLOTS: usize = 15;
const WAIT: i32 = -2;
const MOVED: i32 = -3;
const CANCEL: i32 = -1;

/// Mirrors PcGridRow in main/mc.c. A zero point means a bad preview.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[repr(C)]
pub(crate) struct Row {
    pub block: i32,
    pub point: i32,
    pub minutes: i32,
    pub number: i32,
    pub exp: i32,
    pub bp: i32,
    pub mode: i32,
    pub clears: i32,
    name: [u8; 20],
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tile {
    Empty,
    Other,
    Damaged,
    New(i32),
    Save(i32, Row),
}
impl Tile {
    fn index(self) -> Option<i32> {
        match self {
            Self::New(i) | Self::Save(i, _) => Some(i),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Grid {
    pub tiles: [Tile; SLOTS],
    pub selected: Option<usize>,
    pub saving: bool,
}

impl Grid {
    fn new(rows: &[Row], free: u16, saving: bool, preferred: i32, allow_new: bool, last: &[u8]) -> Self {
        let mut tiles = std::array::from_fn(|b| if free & (1 << b) != 0 { Tile::Empty } else { Tile::Other });
        let mut selected = None;
        for (i, &row) in rows.iter().enumerate() {
            let Some(slot) = tiles.get_mut(row.block as usize) else { continue };
            if !(1..=16).contains(&row.point) {
                *slot = Tile::Damaged;
                continue;
            }
            *slot = Tile::Save(i as i32, row);
            if row.name == last {
                selected = Some(row.block as usize);
            }
        }
        // Card::create allocates the first free block, even on a fragmented card.
        if saving
            && allow_new
            && rows.len() < SLOTS
            && let Some(slot) = tiles.iter_mut().find(|t| **t == Tile::Empty)
        {
            *slot = Tile::New(rows.len() as i32);
        }
        let selected = selected
            .or_else(|| tiles.iter().position(|t| t.index() == Some(preferred)))
            .or_else(|| tiles.iter().position(|t| t.index().is_some()));
        Self { tiles, selected, saving }
    }

    fn input(&mut self, key: i32) -> i32 {
        if key == 2 {
            return CANCEL;
        }
        let Some(cur) = self.selected else { return WAIT };
        if key == 1 {
            return self.tiles[cur].index().unwrap_or(WAIT);
        }
        // Horizontal steps visit every usable tile in card order. Vertical
        // steps keep the same column, falling back to the nearest usable tile.
        let next = match key {
            5 | 6 => (1..SLOTS)
                .map(|n| (cur + if key == 6 { n } else { SLOTS - n }) % SLOTS)
                .find(|&i| self.tiles[i].index().is_some()),
            3 | 4 => (1..5).find_map(|n| {
                let row = (cur / 3 + if key == 4 { n } else { 5 - n }) % 5;
                (row * 3..row * 3 + 3)
                    .filter(|&i| self.tiles[i].index().is_some())
                    .min_by_key(|i| (i % 3).abs_diff(cur % 3))
            }),
            _ => None,
        };
        if let Some(i) = next {
            self.selected = Some(i);
            MOVED
        } else {
            WAIT
        }
    }
}

struct Session {
    grid: Grid,
    stick: i32,
}
static ACTIVE: Mutex<Option<Session>> = Mutex::new(None);

pub(crate) fn snapshot() -> Option<Grid> {
    ACTIVE.lock().unwrap().as_ref().map(|s| s.grid)
}

fn stick_key(raw: u32) -> i32 {
    let [_, _, x, y] = raw.to_le_bytes();
    let (x, y) = (x as i32 - 128, y as i32 - 128);
    if x.abs().max(y.abs()) < 68 {
        0
    } else if x.abs() > y.abs() {
        if x < 0 { 5 } else { 6 }
    } else if y < 0 {
        3
    } else {
        4
    }
}

// The New Game panel shares the card selector's stick and button conventions.
static MODE: Mutex<Option<(usize, i32)>> = Mutex::new(None);

pub(crate) fn selected_mode() -> Option<usize> {
    MODE.lock().unwrap().map(|(row, _)| row)
}

fn mode_input(active: &mut Option<(usize, i32)>, key: i32, stick: i32) -> i32 {
    let Some((row, prev)) = active else {
        if key != 1 {
            return -4; // Pass through to the title menu.
        }
        *active = Some((0, stick));
        return MOVED;
    };
    let key = if key == 0 && *prev != stick { stick } else { key };
    *prev = stick;
    match key {
        1 | 2 => {
            let result = if key == 1 { *row as i32 } else { CANCEL };
            *active = None;
            result
        }
        3 | 4 => {
            *row = (*row + if key == 3 { 4 } else { 1 }) % 5;
            MOVED
        }
        _ => WAIT,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_title_mode_step(key: i32) -> i32 {
    let _guard = irq::guard();
    let stick = stick_key(crate::gamepad::STICKS.load(Ordering::Relaxed));
    mode_input(&mut MODE.lock().unwrap(), key, stick)
}

#[test]
fn title_modes_wrap_cancel_and_accept_each_choice() {
    let mut active = None;
    assert_eq!(mode_input(&mut active, 4, 0), -4);
    assert_eq!(mode_input(&mut active, 1, 4), MOVED);
    assert_eq!(mode_input(&mut active, 0, 4), WAIT);
    assert_eq!(mode_input(&mut active, 3, 0), MOVED);
    assert_eq!(active, Some((4, 0)));
    assert_eq!(mode_input(&mut active, 2, 0), CANCEL);
    for row in 0..5 {
        assert_eq!(mode_input(&mut active, 1, 0), MOVED);
        for _ in 0..row {
            assert_eq!(mode_input(&mut active, 4, 0), MOVED);
        }
        assert_eq!(mode_input(&mut active, 1, 0), row);
        assert!(active.is_none());
    }
}

fn cursor_path() -> std::path::PathBuf {
    crate::paths::user_dir().join("settings/last-card-save.txt")
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_grid_enabled() -> i32 {
    let _guard = irq::guard();
    i32::from(!crate::settings::flag(crate::settings::Id::ClassicSaveList))
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_grid_close() {
    let _guard = irq::guard();
    *ACTIVE.lock().unwrap() = None;
}

/// Called only after a successful card operation, never on mere selection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pc_grid_remember(name: *const u8) {
    let _guard = irq::guard();
    // SAFETY: mc.c passes its 20-byte SDK filename followed by NUL.
    let name = unsafe { std::slice::from_raw_parts(name, 20) };
    let _ = std::fs::write(cursor_path(), name);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pc_grid_step(
    rows: *const Row,
    count: i32,
    saving: i32,
    preferred: i32,
    allow_new: i32,
    key: i32,
) -> i32 {
    let _guard = irq::guard();
    let stick = stick_key(crate::gamepad::STICKS.load(Ordering::Relaxed));
    let mut active = ACTIVE.lock().unwrap();
    let Some(session) = active.as_mut() else {
        // SAFETY: _mcGridSelect supplies count initialized rows (0..=15).
        let rows = unsafe { std::slice::from_raw_parts(rows, count as usize) };
        let last = std::fs::read(cursor_path()).unwrap_or_default();
        let grid = Grid::new(rows, memcard::free_blocks(), saving != 0, preferred, allow_new != 0, &last);
        *active = Some(Session { grid, stick });
        return WAIT;
    };
    let key = if key == 0 && session.stick != stick { stick } else { key };
    session.stick = stick;
    let result = session.grid.input(key);
    if result >= CANCEL {
        *active = None
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(block: i32) -> Row {
        Row { block, point: 1, name: [block as u8; 20], ..Row::default() }
    }
    #[test]
    fn full_card() {
        let rows: Vec<_> = (0..15).map(row).collect();
        let mut g = Grid::new(&rows, 0, true, 0, true, &[14; 20]);
        assert_eq!(g.input(1), 14);
        for expected in 0..15 {
            assert_eq!(g.input(6), MOVED);
            assert_eq!(g.input(1), expected);
        }
        g.input(4);
        assert_eq!(g.input(1), 2);
        g.input(3);
        assert_eq!(g.input(1), 14);
        assert_eq!(g.input(2), CANCEL);
    }
    #[test]
    fn fragmented_card() {
        let rows = [row(1), Row { block: 3, ..Row::default() }, row(7)];
        let mut load = Grid::new(&rows, 0b10100, false, 0, false, &[]);
        assert_eq!(load.tiles[0], Tile::Other);
        assert_eq!(load.tiles[3], Tile::Damaged);
        assert_eq!(load.tiles[2], Tile::Empty);
        load.input(4);
        assert_eq!(load.input(1), 2);
        load.input(6);
        assert_eq!(load.input(1), 0);
        let mut save = Grid::new(&rows, 0b10100, true, 0, true, &[7; 20]);
        save.input(5);
        assert_eq!(save.input(1), 3);
        assert_eq!(save.tiles[2], Tile::New(3));
        assert_eq!(save.tiles[4], Tile::Empty);
    }
    #[test]
    fn damaged_or_empty() {
        let mut g = Grid::new(&[Row::default()], 0, false, 0, false, &[]);
        assert_eq!(g.input(1), WAIT);
        assert_eq!(g.input(2), CANCEL);
        assert_eq!(Grid::new(&[], 0x7fff, true, 0, true, &[]).input(1), 0);
        assert_eq!(Grid::new(&[], 0x7fff, true, 0, false, &[]).input(1), WAIT);
    }
}
