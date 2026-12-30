//! Frei belegbare Tasten, Maustasten und Mausrad-Kombinationen.
use crate::lang::tr;
use crate::shell::{get_setting, set_setting};
use windows::core::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// Eingabe als Zahl: untere 16 Bit Taste, darueber die Zusatztasten. 0 = nicht belegt.
pub type Input = u32;

pub const CTRL: Input = 1 << 16;
pub const SHIFT: Input = 2 << 16;
pub const ALT: Input = 4 << 16;
pub const WHEEL: Input = 0x100;
pub const MIDDLE: Input = 0x201;
pub const X1: Input = 0x202;
pub const X2: Input = 0x203;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    WheelBrowse,
    WheelVolume,
    WheelZoom,
    WheelSeek,
    Next,
    Prev,
    First,
    Last,
    NextFolder,
    PrevFolder,
    FolderSide,
    Forward,
    Back,
    Louder,
    Quieter,
    Mute,
    Pause,
    Repeat,
    ZoomIn,
    ZoomOut,
    Fullscreen,
    Delete,
    Close,
}

pub struct Def {
    pub action: Action,
    pub label: &'static str,
    /// Name in den gespeicherten Einstellungen, nicht mehr aendern.
    id: &'static str,
    default: [Input; 2],
}

const fn def(action: Action, label: &'static str, id: &'static str, a: Input, b: Input) -> Def {
    Def { action, label, id, default: [a, b] }
}

const fn k(v: VIRTUAL_KEY) -> Input {
    v.0 as Input
}

use Action::*;
pub const ACTIONS: [Def; 23] = [
    def(WheelBrowse, "Blättern", "WheelBrowse", WHEEL, 0),
    def(WheelVolume, "Lautstärke", "WheelVolume", SHIFT | WHEEL, 0),
    def(WheelZoom, "Zoom", "WheelZoom", CTRL | WHEEL, 0),
    def(WheelSeek, "Spulen", "WheelSeek", ALT | WHEEL, 0),
    def(Next, "Nächste Datei", "Next", k(VK_RIGHT), k(VK_D)),
    def(Prev, "Vorherige Datei", "Prev", k(VK_LEFT), k(VK_A)),
    def(First, "Erste Datei", "First", k(VK_HOME), 0),
    def(Last, "Letzte Datei", "Last", k(VK_END), 0),
    def(NextFolder, "Nächster Ordner", "NextFolder", k(VK_NEXT), 0),
    def(PrevFolder, "Vorheriger Ordner", "PrevFolder", k(VK_PRIOR), 0),
    def(FolderSide, "Ordnerleiste umschalten", "FolderSide", k(VK_O), 0),
    def(Forward, "Vorspulen", "Forward", k(VK_UP), k(VK_W)),
    def(Back, "Zurückspulen", "Back", k(VK_DOWN), k(VK_S)),
    def(Louder, "Lauter", "Louder", SHIFT | k(VK_UP), 0),
    def(Quieter, "Leiser", "Quieter", SHIFT | k(VK_DOWN), 0),
    def(Mute, "Ton aus", "Mute", k(VK_M), SHIFT | MIDDLE),
    def(Pause, "Pause", "Pause", k(VK_SPACE), 0),
    def(Repeat, "Wiederholung", "Repeat", k(VK_R), 0),
    def(ZoomIn, "Vergrößern", "ZoomIn", 0, 0),
    def(ZoomOut, "Verkleinern", "ZoomOut", 0, 0),
    def(Fullscreen, "Vollbild", "Fullscreen", k(VK_F11), k(VK_RETURN)),
    def(Delete, "Löschen", "Delete", k(VK_DELETE), 0),
    def(Close, "Schließen", "Close", MIDDLE, k(VK_ESCAPE)),
];

pub fn is_wheel(a: Action) -> bool {
    matches!(a, WheelBrowse | WheelVolume | WheelZoom | WheelSeek)
}

#[derive(Clone, PartialEq, Debug)]
pub struct Bindings(pub [[Input; 2]; ACTIONS.len()]);

impl Default for Bindings {
    fn default() -> Self {
        Bindings(std::array::from_fn(|i| ACTIONS[i].default))
    }
}

impl Bindings {
    pub fn load() -> Self {
        let mut b = Self::default();
        for (i, d) in ACTIONS.iter().enumerate() {
            for s in 0..2 {
                b.0[i][s] = get_setting(PCWSTR(name(d, s).as_ptr()), d.default[s]);
            }
        }
        let v = get_setting(VERSION, 1);
        if v < 2 {
            b.upgrade();
        }
        if v < 3 {
            b.upgrade_seek();
        }
        if v < 4 {
            b.yield_to_own(&[NextFolder, PrevFolder, FolderSide]);
        }
        if v < 5 {
            b.yield_to_own(&[Delete]);
        }
        b
    }

    /// Bis 0.6 waren Bild auf/ab Standard. Selbst gewaehlte Tasten bleiben, wie sie sind.
    fn upgrade(&mut self) {
        for (a, old) in [(Next, k(VK_NEXT)), (Prev, k(VK_PRIOR))] {
            let i = ACTIONS.iter().position(|d| d.action == a).unwrap_or(0);
            let new = ACTIONS[i].default[1];
            if self.0[i][1] == old {
                self.0[i][1] = 0;
            }
            let others = self.0.iter().flatten().filter(|&&x| x == new).count();
            if self.0[i][1] == 0 && others == 0 {
                self.0[i][1] = new;
            } else if self.0[i][1] == new && others > 1 {
                // Schon anders vergeben: die eigene Belegung geht vor.
                self.0[i][1] = 0;
            }
        }
    }

    /// Bis 0.7 lag die Lautstaerke auf Pfeil hoch/runter, seit 0.8 wird damit gespult.
    fn upgrade_seek(&mut self) {
        let row = |a: Action| ACTIONS.iter().position(|d| d.action == a).unwrap_or(0);
        for (a, old) in [(Louder, k(VK_UP)), (Quieter, k(VK_DOWN))] {
            for s in 0..2 {
                if self.0[row(a)][s] == old {
                    let new = ACTIONS[row(a)].default[0];
                    self.0[row(a)][s] = if self.find(new).is_none() { new } else { 0 };
                }
            }
        }
        self.yield_to_own(&[WheelSeek, Forward, Back]);
    }

    /// Neue Funktionen nehmen keine Taste weg, die schon anders vergeben ist.
    fn yield_to_own(&mut self, new: &[Action]) {
        let row = |a: Action| ACTIONS.iter().position(|d| d.action == a).unwrap_or(0);
        for &a in new {
            for s in 0..2 {
                let x = self.0[row(a)][s];
                if self.0.iter().flatten().filter(|&&y| y == x).count() > 1 {
                    self.0[row(a)][s] = 0;
                }
            }
        }
    }

    pub fn save(&self) {
        set_setting(VERSION, 5);
        for (i, d) in ACTIONS.iter().enumerate() {
            for s in 0..2 {
                set_setting(PCWSTR(name(d, s).as_ptr()), self.0[i][s]);
            }
        }
    }

    pub fn find(&self, input: Input) -> Option<Action> {
        let i = self.0.iter().position(|b| input != 0 && b.contains(&input))?;
        Some(ACTIONS[i].action)
    }

    /// Belegt einen Platz neu. Jede Eingabe gibt es nur einmal, liefert den bisherigen Besitzer.
    pub fn assign(&mut self, row: usize, slot: usize, input: Input) -> Option<&'static str> {
        let mut old = None;
        for (i, b) in self.0.iter_mut().enumerate() {
            for x in b.iter_mut().filter(|x| input != 0 && **x == input) {
                *x = 0;
                if i != row {
                    old = Some(ACTIONS[i].label);
                }
            }
        }
        self.0[row][slot] = input;
        old
    }

    /// Text fuer das Kontextmenue, z. B. "M".
    pub fn hint(&self, a: Action) -> String {
        let i = ACTIONS.iter().position(|d| d.action == a).unwrap_or(0);
        self.0[i].iter().find(|&&x| x != 0).map(|&x| text(x)).unwrap_or_default()
    }
}

const VERSION: PCWSTR = w!("KeyVersion");

fn name(d: &Def, slot: usize) -> HSTRING {
    HSTRING::from(format!("Key.{}.{}", d.id, slot + 1))
}

pub fn mods() -> Input {
    let down = |v: VIRTUAL_KEY| unsafe { GetKeyState(v.0 as i32) } < 0;
    let on = |v, m| if down(v) { m } else { 0 };
    on(VK_CONTROL, CTRL) | on(VK_SHIFT, SHIFT) | on(VK_MENU, ALT)
}

/// Zusatztasten allein sind keine Belegung.
pub fn is_modifier(vk: u16) -> bool {
    matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0xA0..=0xA5 | 0x90 | 0x91)
}

pub fn text(i: Input) -> String {
    if i == 0 {
        return String::new();
    }
    let mut s = String::new();
    for (m, n) in [(CTRL, tr("Strg + ")), (SHIFT, tr("Umschalt + ")), (ALT, tr("Alt + "))] {
        if i & m != 0 {
            s += n;
        }
    }
    let c = i & 0xffff;
    let known = match c {
        WHEEL => tr("Mausrad"),
        MIDDLE => tr("Mittelklick"),
        X1 => tr("Maustaste 4"),
        X2 => tr("Maustaste 5"),
        _ => match VIRTUAL_KEY(c as u16) {
            VK_LEFT => tr("Pfeil links"),
            VK_RIGHT => tr("Pfeil rechts"),
            VK_UP => tr("Pfeil hoch"),
            VK_DOWN => tr("Pfeil runter"),
            VK_PRIOR => tr("Bild auf"),
            VK_NEXT => tr("Bild ab"),
            VK_HOME => tr("Pos1"),
            VK_END => tr("Ende"),
            VK_INSERT => tr("Einfg"),
            VK_DELETE => tr("Entf"),
            VK_BACK => tr("Rücktaste"),
            VK_TAB => tr("Tab"),
            VK_RETURN => tr("Eingabe"),
            VK_ESCAPE => tr("Esc"),
            VK_SPACE => tr("Leertaste"),
            VK_OEM_PLUS => "+",
            VK_OEM_MINUS => "-",
            VK_OEM_COMMA => ",",
            VK_OEM_PERIOD => ".",
            VK_ADD => "Num +",
            VK_SUBTRACT => "Num -",
            VK_MULTIPLY => "Num *",
            VK_DIVIDE => "Num /",
            _ => "",
        },
    };
    if !known.is_empty() {
        return s + known;
    }
    s + &match c {
        0x30..=0x39 | 0x41..=0x5A => (c as u8 as char).to_string(),
        0x60..=0x69 => format!("Num {}", c - 0x60),
        0x70..=0x87 => format!("F{}", c - 0x6F),
        _ => unsafe {
            let sc = MapVirtualKeyW(c, MAPVK_VK_TO_VSC_EX);
            let mut b = [0u16; 40];
            let l = ((sc & 0xff) << 16 | ((sc >> 8 != 0) as u32) << 24) as i32;
            match GetKeyNameTextW(l, &mut b) {
                n if n > 0 => String::from_utf16_lossy(&b[..n as usize]),
                _ => format!("{} {c}", tr("Taste")),
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_ist_eindeutig() {
        let b = Bindings::default();
        let mut all: Vec<_> = b.0.iter().flatten().filter(|&&x| x != 0).collect();
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
        assert_eq!(b.find(SHIFT | WHEEL), Some(WheelVolume));
        assert_eq!(b.find(CTRL | WHEEL), Some(WheelZoom));
        assert_eq!(b.find(MIDDLE), Some(Close));
        assert_eq!(b.find(SHIFT | MIDDLE), Some(Mute));
        assert_eq!(b.find(0), None);
        assert_eq!(b.find(CTRL | k(VK_M)), None);
    }

    #[test]
    fn neue_belegung_nimmt_sie_der_alten_weg() {
        let mut b = Bindings::default();
        assert_eq!(b.assign(16, 1, k(VK_M)), Some("Ton aus"));
        assert_eq!(b.find(k(VK_M)), Some(Pause));
        assert_eq!(b.hint(Mute), text(SHIFT | MIDDLE));
        // In derselben Zeile verschieben ist kein Konflikt.
        assert_eq!(b.assign(16, 0, k(VK_M)), None);
        assert_eq!(b.0[16], [k(VK_M), 0]);
        assert_eq!(b.assign(16, 0, 0), None);
        assert_eq!(b.find(k(VK_M)), None);
    }

    #[test]
    fn umstieg_von_0_6() {
        let row = |a: Action| ACTIONS.iter().position(|d| d.action == a).unwrap();
        let mut b = Bindings::default();
        b.0[row(Next)][1] = k(VK_NEXT);
        b.0[row(Prev)][1] = k(VK_PRIOR);
        b.upgrade();
        b.yield_to_own(&[NextFolder, PrevFolder, FolderSide]);
        assert_eq!(b, Bindings::default());
        // Eigene Tasten bleiben, eine schon vergebene D-Taste wird nicht weggenommen.
        b.0[row(Next)][1] = k(VK_NEXT);
        b.0[row(Prev)][1] = k(VK_N);
        b.0[row(Mute)][0] = k(VK_D);
        b.upgrade();
        assert_eq!((b.0[row(Next)][1], b.0[row(Prev)][1]), (0, k(VK_N)));
        assert_eq!(b.find(k(VK_D)), Some(Mute));
    }

    #[test]
    fn umstieg_von_0_7() {
        let row = |a: Action| ACTIONS.iter().position(|d| d.action == a).unwrap();
        let mut b = Bindings::default();
        b.0[row(Louder)][0] = k(VK_UP);
        b.0[row(Quieter)][0] = k(VK_DOWN);
        b.upgrade_seek();
        assert_eq!(b, Bindings::default());
        // Eigene Belegungen von S und Pfeil hoch bleiben.
        b.0[row(Mute)][0] = k(VK_S);
        b.0[row(Pause)][1] = k(VK_UP);
        b.upgrade_seek();
        assert_eq!(b.find(k(VK_S)), Some(Mute));
        assert_eq!(b.find(k(VK_UP)), Some(Pause));
        assert_eq!(b.0[row(Back)], [k(VK_DOWN), 0]);
        assert_eq!(b.0[row(Forward)], [0, k(VK_W)]);
    }

    #[test]
    fn namen() {
        if !crate::lang::german() {
            assert_eq!(text(CTRL | SHIFT | k(VK_S)), "Ctrl + Shift + S");
            assert_eq!(text(CTRL | WHEEL), "Ctrl + Mouse wheel");
            return;
        }
        assert_eq!(text(CTRL | SHIFT | k(VK_S)), "Strg + Umschalt + S");
        assert_eq!(text(CTRL | WHEEL), "Strg + Mausrad");
        assert_eq!(text(k(VK_F11)), "F11");
        assert_eq!(text(ALT | X2), "Alt + Maustaste 5");
    }
}
