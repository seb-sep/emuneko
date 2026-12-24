//! The launcher: what plain `emuneko` opens. The library as a tree, games
//! nested by console and snapshots by game, to pick what to play with the
//! arrow keys (or vim's j/k/h/l) and Enter.
//!
//! [`Tree`] is the model (rows, cursor, what's open) and knows nothing about
//! the terminal; [`Tree::draw`] turns it into screen text, and [`pick`] runs
//! the key loop on the same terminal session the game uses.

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;

use crate::input::keys::{Edge, KeyEvent, Mods, PhysKey, TermEvent};
use crate::library::{self, Game, Library, Snapshot};
use crate::term;
use emuneko_core::rom::Console;

/// What the user chose to play.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub game: Game,
    /// `None`: boot it (with its save).
    pub snapshot: Option<Snapshot>,
}

/// A game and what the launcher shows about it.
#[derive(Debug, Clone)]
struct GameNode {
    game: Game,
    /// Size and last write of its battery save, if it has one.
    save: Option<(u64, Option<SystemTime>)>,
    snapshots: Vec<Snapshot>,
    open: bool,
}

#[derive(Debug, Clone)]
struct ConsoleNode {
    console: Console,
    open: bool,
    games: Vec<GameNode>,
}

/// One visible line of the tree, by index into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Console(usize),
    Game(usize, usize),
    Snapshot(usize, usize, usize),
}

/// What a row is, independent of where it is (to keep the cursor on it
/// when the library is read again).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ident {
    Console(Console),
    Game(PathBuf),
    Snapshot(PathBuf),
}

/// What a key does in the launcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Top,
    Bottom,
    /// Enter: open/close a console, play a game or snapshot.
    Enter,
    /// l / Right: open (a console's games, a game's snapshots).
    Open,
    /// h / Left: close, or go up to the parent.
    Close,
    /// d: delete the game or snapshot at the cursor (with confirmation).
    Delete,
    /// s: sync the library with the configured bucket.
    Sync,
    Quit,
}

impl Key {
    /// The launcher's keys. Fixed (not from the config): the bindings there
    /// are for playing.
    pub fn of(ev: &KeyEvent) -> Option<Key> {
        let shift = ev.mods.contains(Mods::SHIFT);
        if ev.mods.contains(Mods::CTRL) {
            return match ev.key {
                PhysKey::Char('c') => Some(Key::Quit),
                PhysKey::Char('d') => Some(Key::PageDown),
                PhysKey::Char('u') => Some(Key::PageUp),
                PhysKey::Char('n') => Some(Key::Down),
                PhysKey::Char('p') => Some(Key::Up),
                _ => None,
            };
        }
        Some(match ev.key {
            PhysKey::Up | PhysKey::Char('k') => Key::Up,
            PhysKey::Down | PhysKey::Char('j') => Key::Down,
            PhysKey::PageUp => Key::PageUp,
            PhysKey::PageDown => Key::PageDown,
            PhysKey::Home => Key::Top,
            PhysKey::End => Key::Bottom,
            PhysKey::Char('g') if shift => Key::Bottom,
            PhysKey::Char('g') => Key::Top,
            PhysKey::Enter | PhysKey::KpEnter => Key::Enter,
            PhysKey::Right | PhysKey::Char('l') => Key::Open,
            PhysKey::Left | PhysKey::Char('h') => Key::Close,
            PhysKey::Char('d') => Key::Delete,
            PhysKey::Char('s') => Key::Sync,
            PhysKey::Escape | PhysKey::Char('q') => Key::Quit,
            _ => return None,
        })
    }

    /// Held down, does it repeat?
    fn repeats(self) -> bool {
        matches!(self, Key::Up | Key::Down | Key::PageUp | Key::PageDown)
    }
}

/// What a key press came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Stay,
    Play(Box<Pick>),
    Sync,
    Quit,
}

/// What the user chose to do when leaving the launcher screen.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Play(Box<Pick>),
    Sync,
    Quit,
}

/// A game or snapshot awaiting delete confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DeleteTarget {
    Game { name: String, dir: PathBuf },
    Snapshot { stamp: String, path: PathBuf },
}

impl DeleteTarget {
    fn label(&self) -> &str {
        match self {
            DeleteTarget::Game { name, .. } => name,
            DeleteTarget::Snapshot { stamp, .. } => stamp,
        }
    }
}

/// The library as the launcher shows it.
#[derive(Debug, Clone)]
pub struct Tree {
    consoles: Vec<ConsoleNode>,
    cursor: usize,
    /// First row on screen.
    top: usize,
    /// Rows the list had on screen last time it was drawn.
    page: usize,
    /// Pending `d` delete confirmation, shown in bold red on the footer.
    confirm: Option<DeleteTarget>,
    /// A line for the bottom of the screen (why the last game didn't start).
    pub message: Option<String>,
    /// A non-error status line for the bottom of the screen (e.g. after sync).
    pub status: Option<String>,
}

impl Tree {
    /// Read the library (only `console`'s games, if given), keeping what
    /// was open in `prev` and the cursor on the same thing.
    pub fn read(lib: &Library, console: Option<Console>, prev: Option<&Tree>) -> Result<Tree> {
        let mut games = Vec::new();
        for g in lib.games()? {
            if console.is_some_and(|c| c != g.console) {
                continue;
            }
            let snapshots = g.snapshots()?;
            games.push((g, snapshots));
        }
        Ok(Tree::new(games, prev))
    }

    /// The tree for `games` (by console then name, as
    /// [`Library::games`] gives them), each with its snapshots.
    fn new(games: Vec<(Game, Vec<Snapshot>)>, prev: Option<&Tree>) -> Tree {
        let mut consoles: Vec<ConsoleNode> = Vec::new();
        for (game, snapshots) in games {
            let save = std::fs::metadata(game.save())
                .ok()
                .map(|m| (m.len(), m.modified().ok()));
            let node = GameNode {
                open: prev.is_some_and(|p| p.game_open(&game.dir)),
                game,
                save,
                snapshots,
            };
            match consoles.last_mut() {
                Some(c) if c.console == node.game.console => c.games.push(node),
                _ => consoles.push(ConsoleNode {
                    console: node.game.console,
                    // Consoles start open: the point is to see the games.
                    open: prev.is_none_or(|p| p.console_open(node.game.console)),
                    games: vec![node],
                }),
            }
        }
        let mut t = Tree {
            consoles,
            cursor: 0,
            top: prev.map_or(0, |p| p.top),
            page: prev.map_or(20, |p| p.page),
            confirm: None,
            message: None,
            status: None,
        };
        if let Some(want) = prev.and_then(|p| p.ident(p.cursor)) {
            t.cursor = t.find(&want).unwrap_or(prev.map_or(0, |p| p.cursor));
        } else {
            // First time in: the first game, not its console.
            t.cursor = usize::from(t.rows().len() > 1);
        }
        t.clamp();
        t
    }

    pub fn is_empty(&self) -> bool {
        self.consoles.is_empty()
    }

    fn console_open(&self, c: Console) -> bool {
        // A console that's new since last time starts open.
        self.consoles
            .iter()
            .find(|n| n.console == c)
            .is_none_or(|n| n.open)
    }

    fn game_open(&self, dir: &std::path::Path) -> bool {
        self.consoles
            .iter()
            .flat_map(|c| &c.games)
            .any(|g| g.open && g.game.dir == dir)
    }

    /// The visible rows, top to bottom.
    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (ci, c) in self.consoles.iter().enumerate() {
            rows.push(Row::Console(ci));
            if !c.open {
                continue;
            }
            for (gi, g) in c.games.iter().enumerate() {
                rows.push(Row::Game(ci, gi));
                if g.open {
                    rows.extend((0..g.snapshots.len()).map(|si| Row::Snapshot(ci, gi, si)));
                }
            }
        }
        rows
    }

    fn ident(&self, at: usize) -> Option<Ident> {
        Some(match *self.rows().get(at)? {
            Row::Console(c) => Ident::Console(self.consoles[c].console),
            Row::Game(c, g) => Ident::Game(self.consoles[c].games[g].game.dir.clone()),
            Row::Snapshot(c, g, s) => {
                Ident::Snapshot(self.consoles[c].games[g].snapshots[s].path.clone())
            }
        })
    }

    fn find(&self, want: &Ident) -> Option<usize> {
        let rows = self.rows();
        let at = |i| self.ident(i).as_ref() == Some(want);
        (0..rows.len()).find(|&i| at(i)).or_else(|| match want {
            // A snapshot that's gone: its game, if that's still here.
            Ident::Snapshot(p) => {
                let dir = p.parent()?.parent()?.to_path_buf();
                self.find(&Ident::Game(dir))
            }
            _ => None,
        })
    }

    fn clamp(&mut self) {
        let n = self.rows().len();
        self.cursor = self.cursor.min(n.saturating_sub(1));
    }

    /// Move the cursor by `d` rows, stopping at the ends.
    fn step(&mut self, d: isize) {
        let n = self.rows().len();
        self.cursor = self
            .cursor
            .saturating_add_signed(d)
            .min(n.saturating_sub(1));
    }

    /// Open or close the row at the cursor; true if it changed.
    fn set_open(&mut self, open: bool) -> bool {
        let Some(&row) = self.rows().get(self.cursor) else {
            return false;
        };
        let flag = match row {
            Row::Console(c) => &mut self.consoles[c].open,
            Row::Game(c, g) if !self.consoles[c].games[g].snapshots.is_empty() => {
                &mut self.consoles[c].games[g].open
            }
            _ => return false,
        };
        let changed = *flag != open;
        *flag = open;
        changed
    }

    /// Put the cursor on the row's parent.
    fn up_to_parent(&mut self) {
        let rows = self.rows();
        let parent = match rows.get(self.cursor) {
            Some(Row::Game(c, _)) => Row::Console(*c),
            Some(Row::Snapshot(c, g, _)) => Row::Game(*c, *g),
            _ => return,
        };
        if let Some(i) = rows.iter().position(|r| *r == parent) {
            self.cursor = i;
        }
    }

    pub fn confirming(&self) -> bool {
        self.confirm.is_some()
    }

    /// Handle a key while the delete confirmation prompt is open.
    /// `y` / `Y` deletes the target; Ctrl+C quits; bare modifiers are ignored;
    /// any other key cancels.
    pub fn confirm_key(&mut self, ev: &KeyEvent) -> Outcome {
        if ev.key == PhysKey::Char('c') && ev.mods.contains(Mods::CTRL) {
            self.confirm = None;
            return Outcome::Quit;
        }
        if matches!(
            ev.key,
            PhysKey::LeftShift
                | PhysKey::RightShift
                | PhysKey::LeftCtrl
                | PhysKey::RightCtrl
                | PhysKey::LeftAlt
                | PhysKey::RightAlt
                | PhysKey::LeftSuper
                | PhysKey::RightSuper
                | PhysKey::CapsLock
        ) {
            return Outcome::Stay;
        }
        let Some(target) = self.confirm.take() else {
            return Outcome::Stay;
        };
        if ev.key == PhysKey::Char('y') && !ev.mods.contains(Mods::CTRL) {
            self.delete_target(target);
        }
        Outcome::Stay
    }

    fn delete_target(&mut self, target: DeleteTarget) {
        match target {
            DeleteTarget::Snapshot { stamp, path } => {
                if let Err(e) = std::fs::remove_file(&path) {
                    self.message = Some(format!("can't delete {stamp}: {e}"));
                    return;
                }
                if let Some(dir) = path.parent() {
                    let _ = std::fs::remove_dir(dir);
                }
                for c in &mut self.consoles {
                    for g in &mut c.games {
                        g.snapshots.retain(|s| s.path != path);
                        if g.snapshots.is_empty() {
                            g.open = false;
                        }
                    }
                }
                self.clamp();
            }
            DeleteTarget::Game { name, dir } => {
                if let Err(e) = std::fs::remove_dir_all(&dir) {
                    self.message = Some(format!("can't delete {name}: {e}"));
                    return;
                }
                for c in &mut self.consoles {
                    c.games.retain(|g| g.game.dir != dir);
                }
                self.consoles.retain(|c| !c.games.is_empty());
                self.clamp();
            }
        }
    }

    pub fn press(&mut self, key: Key) -> Outcome {
        self.message = None;
        self.status = None;
        self.confirm = None;
        let page = self.page.max(1) as isize;
        match key {
            Key::Up => self.step(-1),
            Key::Down => self.step(1),
            Key::PageUp => self.step(-page),
            Key::PageDown => self.step(page),
            Key::Top => self.cursor = 0,
            Key::Bottom => self.cursor = self.rows().len().saturating_sub(1),
            Key::Sync => return Outcome::Sync,
            Key::Quit => return Outcome::Quit,
            Key::Open => {
                self.set_open(true);
            }
            Key::Close => {
                if !self.set_open(false) {
                    self.up_to_parent();
                }
            }
            Key::Delete => {
                self.confirm = match self.rows().get(self.cursor) {
                    Some(&Row::Game(c, g)) => {
                        let game = &self.consoles[c].games[g].game;
                        Some(DeleteTarget::Game {
                            name: game.name.clone(),
                            dir: game.dir.clone(),
                        })
                    }
                    Some(&Row::Snapshot(c, g, s)) => {
                        let snap = &self.consoles[c].games[g].snapshots[s];
                        Some(DeleteTarget::Snapshot {
                            stamp: snap.stamp.clone(),
                            path: snap.path.clone(),
                        })
                    }
                    Some(&Row::Console(_)) | None => None,
                };
            }
            Key::Enter => match self.rows().get(self.cursor) {
                Some(&Row::Console(c)) => {
                    let open = !self.consoles[c].open;
                    self.set_open(open);
                }
                Some(&Row::Game(c, g)) => {
                    return Outcome::Play(Box::new(Pick {
                        game: self.consoles[c].games[g].game.clone(),
                        snapshot: None,
                    }));
                }
                Some(&Row::Snapshot(c, g, s)) => {
                    let node = &self.consoles[c].games[g];
                    return Outcome::Play(Box::new(Pick {
                        game: node.game.clone(),
                        snapshot: Some(node.snapshots[s].clone()),
                    }));
                }
                None => {}
            },
        }
        Outcome::Stay
    }

    /// The screen, `cols` x `rows` cells, as text with escapes (positioned
    /// line by line, so it can be written over the last one).
    pub fn draw(&mut self, cols: usize, rows: usize, root: &str) -> String {
        const HEAD: usize = 2; // title, blank
        const FOOT: usize = 2; // blank, keys (or the message)
        let list = self.rows();
        self.page = rows.saturating_sub(HEAD + FOOT).max(1);
        // Scroll just enough to keep the cursor on screen.
        if self.cursor < self.top {
            self.top = self.cursor;
        } else if self.cursor >= self.top + self.page {
            self.top = self.cursor + 1 - self.page;
        }
        self.top = self.top.min(list.len().saturating_sub(self.page));

        let names = self
            .consoles
            .iter()
            .flat_map(|c| &c.games)
            .map(|g| g.game.name.chars().count())
            .max()
            .unwrap_or(0)
            .min(cols.saturating_sub(30).max(16));

        let mut out = String::new();
        let mut line = |row: usize, text: &str, style: &str| {
            let fit: String = text.chars().take(cols).collect();
            out += &term::move_to(0, row as u16);
            out += term::SGR_RESET;
            out += term::CLEAR_LINE;
            out += style;
            out += &fit;
            if !style.is_empty() {
                // Highlight the whole width, not just the text.
                let pad = cols.saturating_sub(fit.chars().count());
                out += &" ".repeat(pad);
                out += term::SGR_RESET;
            }
        };
        line(0, &format!(" emuneko  {root}"), BOLD);
        line(1, "", "");
        for i in 0..self.page {
            let at = self.top + i;
            let (text, style) = match list.get(at) {
                Some(&r) => {
                    let text = self.row_text(r, names);
                    let style = if at == self.cursor {
                        CURSOR
                    } else if matches!(r, Row::Console(_)) {
                        BOLD
                    } else if matches!(r, Row::Snapshot(..)) {
                        DIM
                    } else {
                        ""
                    };
                    (text, style)
                }
                None => (String::new(), ""),
            };
            line(HEAD + i, &text, style);
        }
        let foot = rows.saturating_sub(1).max(HEAD);
        line(foot.saturating_sub(1), "", "");
        if let Some(target) = &self.confirm {
            line(
                foot,
                &format!(" are you sure you want to delete {}? [y/N]", target.label()),
                BOLD_RED,
            );
        } else if let Some(m) = &self.message {
            line(foot, &format!(" {}", m.replace('\n', " ")), ERROR);
        } else if let Some(s) = &self.status {
            line(foot, &format!(" {}", s.replace('\n', " ")), STATUS);
        } else {
            line(foot, &self.hint(&list), DIM);
        }
        out
    }

    fn row_text(&self, r: Row, names: usize) -> String {
        match r {
            Row::Console(c) => {
                let n = &self.consoles[c];
                let count = n.games.len();
                format!(
                    " {} {}  ({count} game{})",
                    if n.open { '▾' } else { '▸' },
                    n.console.label(),
                    if count == 1 { "" } else { "s" }
                )
            }
            Row::Game(c, g) => {
                let n = &self.consoles[c].games[g];
                let mark = match (n.snapshots.is_empty(), n.open) {
                    (true, _) => ' ',
                    (false, true) => '▾',
                    (false, false) => '▸',
                };
                let name: String = n.game.name.chars().take(names).collect();
                let save = match n.save {
                    Some((len, t)) => format!(
                        "save {}{}",
                        library::size(len),
                        t.map(|t| format!(", {}", library::ago(t)))
                            .unwrap_or_default()
                    ),
                    None => "no save".into(),
                };
                let snaps = match n.snapshots.len() {
                    0 => String::new(),
                    1 => "  ·  1 snapshot".into(),
                    k => format!("  ·  {k} snapshots"),
                };
                format!("   {mark} {name:names$}  {save}{snaps}")
            }
            Row::Snapshot(c, g, s) => {
                let all = &self.consoles[c].games[g].snapshots;
                let snap = &all[s];
                format!(
                    "       {}  {:>8}  {}{}",
                    snap.stamp,
                    library::size(snap.size),
                    snap.modified.map(library::ago).unwrap_or_default(),
                    if s == 0 { "  (latest)" } else { "" }
                )
            }
        }
    }

    /// The keys that do something on the cursor's row.
    fn hint(&self, list: &[Row]) -> String {
        let what = match list.get(self.cursor) {
            Some(Row::Console(c)) if self.consoles[*c].open => "enter close",
            Some(Row::Console(_)) => "enter open",
            Some(Row::Game(c, g)) => {
                let n = &self.consoles[*c].games[*g];
                match (n.snapshots.is_empty(), n.open) {
                    (true, _) => "enter play · d delete",
                    (false, false) => "enter play · l snapshots · d delete",
                    (false, true) => "enter play · h hide snapshots · d delete",
                }
            }
            Some(Row::Snapshot(..)) => "enter play from this snapshot · d delete",
            None => "",
        };
        format!(" {what} · j/k ↑/↓ move · h/l ←/→ close/open · s sync · q quit")
    }
}

const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const CURSOR: &str = "\x1b[7m";
const ERROR: &str = "\x1b[31m";
const BOLD_RED: &str = "\x1b[1;31m";
const STATUS: &str = "\x1b[32m";

/// Held this long, a movement key starts repeating, this often.
const REPEAT_AFTER: Duration = Duration::from_millis(300);
const REPEAT_EVERY: Duration = Duration::from_millis(40);

/// Run the launcher on `session` until the user picks something to play,
/// asks to sync, or quits. The kitty decoder drops the terminal's own key
/// repeats, so held movement keys repeat here.
pub fn pick(session: &mut crate::Session, tree: &mut Tree, root: &str) -> Result<Action> {
    let mut stdout = std::io::stdout().lock();
    let mut bytes = Vec::new();
    let mut events = Vec::new();
    let mut held: Option<(PhysKey, Key, Instant)> = None;
    let mut size = (0, 0);
    let mut dirty = true;
    loop {
        let now_size = term::size();
        if now_size != size {
            size = now_size;
            write!(stdout, "{}{}", term::SGR_RESET, term::CLEAR_SCREEN)?;
            dirty = true;
        }
        if dirty {
            let screen = tree.draw(size.0 as usize, size.1 as usize, root);
            stdout.write_all(screen.as_bytes())?;
            stdout.flush()?;
            dirty = false;
        }

        // Sleep until a key, the next repeat, or a look at the size.
        let wait = held.map_or(Duration::from_millis(250), |(_, _, at)| {
            at.saturating_duration_since(Instant::now())
        });
        session.term.tty.wait(wait)?;
        bytes.clear();
        if !session.term.tty.read_available(&mut bytes)? {
            return Ok(Action::Quit); // the terminal went away
        }
        events.clear();
        session.keyboard.decode(&bytes, Instant::now(), &mut events);
        for ev in &events {
            let k = match ev {
                TermEvent::Focus(_) => {
                    held = None;
                    continue;
                }
                TermEvent::Mouse(_) => continue,
                TermEvent::Key(k) => k,
            };
            if k.edge == Edge::Up {
                if held.is_some_and(|(p, _, _)| p == k.key) {
                    held = None;
                }
                continue;
            }
            if tree.confirming() {
                held = None;
                dirty = true;
                if matches!(tree.confirm_key(k), Outcome::Quit) {
                    return Ok(Action::Quit);
                }
                continue;
            }
            let Some(key) = Key::of(k) else { continue };
            held = key
                .repeats()
                .then(|| (k.key, key, Instant::now() + REPEAT_AFTER));
            dirty = true;
            match tree.press(key) {
                Outcome::Stay => {}
                Outcome::Play(p) => return Ok(Action::Play(p)),
                Outcome::Sync => return Ok(Action::Sync),
                Outcome::Quit => return Ok(Action::Quit),
            }
        }
        if let Some((p, key, at)) = held
            && Instant::now() >= at
        {
            tree.press(key);
            held = Some((p, key, Instant::now() + REPEAT_EVERY));
            dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emuneko_core::rom::Rom;
    use std::fs;

    fn tmpdir(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("emuneko-launcher-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A library with two SNES games (one with two snapshots) and a GBA one.
    fn library(name: &str) -> Library {
        let d = tmpdir(name);
        let lib = Library::at(d.join("roms"));
        for (console, file, data) in [
            (Console::Snes, "Mega Man X.sfc", &b"snes rom 1"[..]),
            (Console::Snes, "Super Mario World.sfc", b"snes rom 2"),
            (Console::Gba, "Minish Cap.gba", b"gba rom"),
        ] {
            let rom = Rom {
                console,
                file: None,
                name: file.into(),
                data: data.to_vec(),
            };
            let g = lib.import(&rom, &d.join(file)).unwrap().game;
            if file.starts_with("Mega") {
                let dir = g.snapshot_dir();
                fs::create_dir_all(&dir).unwrap();
                for t in ["2026-11-07T10:00:00Z", "2026-11-08T04:45:35Z"] {
                    let at = t.parse().unwrap();
                    fs::write(library::new_snapshot_path(&dir, at, false), b"x").unwrap();
                }
            }
        }
        lib
    }

    fn names(t: &Tree) -> Vec<String> {
        t.rows()
            .into_iter()
            .map(|r| t.row_text(r, 20).trim().to_string())
            .map(|s| s.split("  ").next().unwrap().to_string())
            .collect()
    }

    fn played(o: Outcome) -> (String, Option<String>) {
        match o {
            Outcome::Play(p) => (p.game.name, p.snapshot.map(|s| s.stamp)),
            o => panic!("expected a pick, got {o:?}"),
        }
    }

    #[test]
    fn nested_by_console_with_snapshots_under_games() {
        let lib = library("tree");
        let mut t = Tree::read(&lib, None, None).unwrap();
        assert_eq!(
            names(&t),
            [
                "▾ GBA",
                "Minish Cap",
                "▾ SNES",
                "▸ Mega Man X",
                "Super Mario World"
            ]
        );
        // Starts on the first game.
        assert_eq!(t.cursor, 1);
        assert_eq!(played(t.press(Key::Enter)), ("Minish Cap".into(), None));

        // Down to Mega Man X, open its snapshots (newest first), play one.
        t.press(Key::Down);
        t.press(Key::Down);
        t.press(Key::Open);
        assert_eq!(
            names(&t)[4..6],
            ["2026-11-08T04-45-35Z", "2026-11-07T10-00-00Z"]
        );
        t.press(Key::Down);
        t.press(Key::Down);
        assert_eq!(
            played(t.press(Key::Enter)),
            ("Mega Man X".into(), Some("2026-11-07T10-00-00Z".into()))
        );

        // h from a snapshot goes up to its game; h again closes it; h again
        // goes up to the console, and Enter there closes that.
        t.press(Key::Close);
        assert_eq!(t.ident(t.cursor), t.ident(3));
        t.press(Key::Close);
        assert_eq!(names(&t).len(), 5);
        t.press(Key::Close);
        assert_eq!(t.cursor, 2);
        t.press(Key::Enter);
        assert_eq!(names(&t), ["▾ GBA", "Minish Cap", "▸ SNES"]);
        // Movement stops at the ends.
        t.press(Key::Down);
        assert_eq!(t.cursor, 2);
        t.press(Key::Top);
        t.press(Key::Up);
        assert_eq!(t.cursor, 0);
        assert_eq!(t.press(Key::Quit), Outcome::Quit);
    }

    #[test]
    fn reading_again_keeps_the_cursor_and_whats_open() {
        let lib = library("reread");
        let mut t = Tree::read(&lib, None, None).unwrap();
        t.press(Key::Bottom); // Super Mario World
        t.press(Key::Up); // Mega Man X
        t.press(Key::Open);
        t.press(Key::Down); // its latest snapshot
        let before = t.ident(t.cursor);

        // A new snapshot appears (taken while playing): still on the same one.
        let g = lib.lookup("mega man x", None).unwrap();
        let at = "2026-11-09T00:00:00Z".parse().unwrap();
        fs::write(
            library::new_snapshot_path(&g.snapshot_dir(), at, false),
            b"x",
        )
        .unwrap();
        let t2 = Tree::read(&lib, None, Some(&t)).unwrap();
        assert_eq!(t2.ident(t2.cursor), before);
        assert_eq!(names(&t2)[4], "2026-11-09T00-00-00Z");

        // Only one console's games.
        let gba = Tree::read(&lib, Some(Console::Gba), None).unwrap();
        assert_eq!(names(&gba), ["▾ GBA", "Minish Cap"]);
    }

    #[test]
    fn draw_fits_the_screen_and_scrolls_to_the_cursor() {
        let lib = library("draw");
        let mut t = Tree::read(&lib, None, None).unwrap();
        t.press(Key::Bottom);
        // 6 rows: title, blank, 2 list rows, blank, keys.
        let screen = t.draw(60, 6, "~/.emuneko/roms");
        assert_eq!(t.top, 3);
        assert!(screen.contains("Super Mario World"));
        assert!(!screen.contains("Minish Cap"));
        assert!(screen.contains("enter play"));
        t.message = Some("can't start: broken".into());
        assert!(t.draw(60, 6, "").contains("can't start: broken"));
    }

    #[test]
    fn keys() {
        let ev = |key, mods| KeyEvent {
            key,
            edge: Edge::Down,
            mods,
        };
        assert_eq!(
            Key::of(&ev(PhysKey::Char('j'), Mods::NONE)),
            Some(Key::Down)
        );
        assert_eq!(Key::of(&ev(PhysKey::Up, Mods::NONE)), Some(Key::Up));
        assert_eq!(
            Key::of(&ev(PhysKey::Char('g'), Mods::SHIFT)),
            Some(Key::Bottom)
        );
        assert_eq!(
            Key::of(&ev(PhysKey::Char('c'), Mods::CTRL)),
            Some(Key::Quit)
        );
        assert_eq!(Key::of(&ev(PhysKey::Enter, Mods::NONE)), Some(Key::Enter));
        assert_eq!(
            Key::of(&ev(PhysKey::Char('d'), Mods::NONE)),
            Some(Key::Delete)
        );
        assert_eq!(
            Key::of(&ev(PhysKey::Char('d'), Mods::CTRL)),
            Some(Key::PageDown)
        );
        assert_eq!(Key::of(&ev(PhysKey::Char('x'), Mods::NONE)), None);
    }

    #[test]
    fn delete_snapshot_and_game_with_confirmation() {
        let ev = |key, mods| KeyEvent {
            key,
            edge: Edge::Down,
            mods,
        };
        let lib = library("delete");
        let mut t = Tree::read(&lib, None, None).unwrap();

        // Pressing d on a console header does nothing.
        t.press(Key::Top);
        t.press(Key::Delete);
        assert!(!t.confirming());

        // Move to Mega Man X, open snapshots, select newest snapshot.
        t.press(Key::Down); // Minish Cap
        t.press(Key::Down); // SNES
        t.press(Key::Down); // Mega Man X
        t.press(Key::Open);
        t.press(Key::Down); // 2026-11-08T04-45-35Z
        let snap_dir = lib.lookup("mega man x", None).unwrap().snapshot_dir();

        // d opens a bold red confirmation prompt; Enter defaults to No.
        t.press(Key::Delete);
        assert!(t.confirming());
        let screen = t.draw(100, 12, "~/.emuneko/roms");
        assert!(screen.contains("\x1b[1;31m are you sure you want to delete 2026-11-08T04-45-35Z? [y/N]"));
        t.confirm_key(&ev(PhysKey::Enter, Mods::NONE));
        assert!(!t.confirming());
        assert_eq!(names(&t)[4..6], ["2026-11-08T04-45-35Z", "2026-11-07T10-00-00Z"]);

        // d then y deletes the snapshot file and removes it from the tree.
        t.press(Key::Delete);
        t.confirm_key(&ev(PhysKey::Char('y'), Mods::NONE));
        assert!(!t.confirming());
        assert_eq!(names(&t)[4], "2026-11-07T10-00-00Z");
        assert!(!snap_dir.join("2026-11-08T04-45-35Z.ens").exists());

        // Deleting the last snapshot closes the game's snapshot list and prunes snapshots/.
        t.press(Key::Delete);
        t.confirm_key(&ev(PhysKey::Char('y'), Mods::SHIFT));
        assert!(!snap_dir.exists());
        assert_eq!(
            names(&t),
            ["▾ GBA", "Minish Cap", "▾ SNES", "Mega Man X", "Super Mario World"]
        );

        // Delete the only GBA game: removes its folder and the emptied GBA header.
        t.press(Key::Top);
        t.press(Key::Down); // Minish Cap
        let gba_dir = lib.lookup("minish cap", None).unwrap().dir;
        t.press(Key::Delete);
        let screen = t.draw(100, 12, "~/.emuneko/roms");
        assert!(screen.contains("\x1b[1;31m are you sure you want to delete Minish Cap? [y/N]"));
        t.confirm_key(&ev(PhysKey::Char('y'), Mods::NONE));
        assert!(!gba_dir.exists());
        assert_eq!(names(&t), ["▾ SNES", "Mega Man X", "Super Mario World"]);
    }
}
