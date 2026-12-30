//! Frei belegbare Tasten, Maustasten und Mausrad-Kombinationen.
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
    Next,
    Prev,
    First,
    Last,
    Louder,
    Quieter,
    Mute,
    Pause,
    Repeat,
    ZoomIn,
    ZoomOut,
    Fullscreen,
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
pub const ACTIONS: [Def; 16] = [
    def(WheelBrowse, "Blättern", "WheelBrowse", WHEEL, 0),
    def(WheelVolume, "Lautstärke", "WheelVolume", SHIFT | WHEEL, 0),
    def(WheelZoom, "Zoom", "WheelZoom", CTRL | WHEEL, 0),
    def(Next, "Nächste Datei", "Next", k(VK_RIGHT), k(VK_NEXT)),
    def(Prev, "Vorherige Datei", "Prev", k(VK_LEFT), k(VK_PRIOR)),
    def(First, "Erste Datei", "First", k(VK_HOME), 0),
    def(Last, "Letzte Datei", "Last", k(VK_END), 0),
    def(Louder, "Lauter", "Louder", k(VK_UP), 0),
    def(Quieter, "Leiser", "Quieter", k(VK_DOWN), 0),
    def(Mute, "Ton aus", "Mute", k(VK_M), SHIFT | MIDDLE),
    def(Pause, "Pause", "Pause", k(VK_SPACE), 0),
    def(Repeat, "Wiederholung", "Repeat", k(VK_R), 0),
    def(ZoomIn, "Vergrößern", "ZoomIn", 0, 0),
    def(ZoomOut, "Verkleinern", "ZoomOut", 0, 0),
    def(Fullscreen, "Vollbild", "Fullscreen", k(VK_F11), k(VK_RETURN)),
    def(Close, "Schließen", "Close", MIDDLE, k(VK_ESCAPE)),
];

pub fn is_wheel(a: Action) -> bool {
    matches!(a, WheelBrowse | WheelVolume | WheelZoom)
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
        b
    }

    pub fn save(&self) {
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
    for (m, n) in [(CTRL, "Strg + "), (SHIFT, "Umschalt + "), (ALT, "Alt + ")] {
        if i & m != 0 {
            s += n;
        }
    }
    let c = i & 0xffff;
    let known = match c {
        WHEEL => "Mausrad",
        MIDDLE => "Mittelklick",
        X1 => "Maustaste 4",
        X2 => "Maustaste 5",
        _ => match VIRTUAL_KEY(c as u16) {
            VK_LEFT => "Pfeil links",
            VK_RIGHT => "Pfeil rechts",
            VK_UP => "Pfeil hoch",
            VK_DOWN => "Pfeil runter",
            VK_PRIOR => "Bild auf",
            VK_NEXT => "Bild ab",
            VK_HOME => "Pos1",
            VK_END => "Ende",
            VK_INSERT => "Einfg",
            VK_DELETE => "Entf",
            VK_BACK => "Rücktaste",
            VK_TAB => "Tab",
            VK_RETURN => "Eingabe",
            VK_ESCAPE => "Esc",
            VK_SPACE => "Leertaste",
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
                _ => format!("Taste {c}"),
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
        assert_eq!(b.assign(10, 1, k(VK_M)), Some("Ton aus"));
        assert_eq!(b.find(k(VK_M)), Some(Pause));
        assert_eq!(b.hint(Mute), "Umschalt + Mittelklick");
        // In derselben Zeile verschieben ist kein Konflikt.
        assert_eq!(b.assign(10, 0, k(VK_M)), None);
        assert_eq!(b.0[10], [k(VK_M), 0]);
        assert_eq!(b.assign(10, 0, 0), None);
        assert_eq!(b.find(k(VK_M)), None);
    }

    #[test]
    fn namen() {
        assert_eq!(text(CTRL | SHIFT | k(VK_S)), "Strg + Umschalt + S");
        assert_eq!(text(CTRL | WHEEL), "Strg + Mausrad");
        assert_eq!(text(k(VK_F11)), "F11");
        assert_eq!(text(ALT | X2), "Alt + Maustaste 5");
    }
}
