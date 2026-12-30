//! Fensterhintergrund: Acryl, durchsichtig oder schwarz.
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Controls::MARGINS;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backdrop {
    Acrylic,
    Transparent,
    Black,
    /// Aeltere Windows-Schnittstelle, falls das offizielle Acryl auf einem Rechner nicht erscheint.
    AcrylicOld,
}

pub const BACKDROPS: [(Backdrop, &str); 4] =
    [
        (Backdrop::Acrylic, "Acryl"),
        (Backdrop::Transparent, "Transparent"),
        (Backdrop::Black, "Schwarz"),
        (Backdrop::AcrylicOld, "Acryl (Alternative)"),
    ];

impl Backdrop {
    /// Toenung ueber dem, was Windows hinter dem Fenster zeigt.
    pub fn tint(self) -> [f32; 4] {
        match self {
            Backdrop::Acrylic | Backdrop::AcrylicOld => [0.06, 0.06, 0.06, 0.30],
            Backdrop::Transparent => [0.0, 0.0, 0.0, 0.40],
            Backdrop::Black => [0.0, 0.0, 0.0, 1.0],
        }
    }
}

unsafe fn attr(hwnd: HWND, a: DWMWINDOWATTRIBUTE, v: u32) -> Result<()> {
    DwmSetWindowAttribute(hwnd, a, &v as *const _ as _, 4)
}

/// Einmalig: dunkle Darstellung, keine farbige Rahmenlinie.
pub fn init(hwnd: HWND) {
    unsafe {
        let _ = attr(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
        let _ = attr(hwnd, DWMWA_BORDER_COLOR, 0xFFFF_FFFE);
    }
}

pub fn round_corners(hwnd: HWND, on: bool) {
    let v = if on { DWMWCP_ROUND } else { DWMWCP_DONOTROUND };
    unsafe {
        let _ = attr(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, v.0 as u32);
    }
}

pub fn apply(hwnd: HWND, b: Backdrop) {
    unsafe {
        let on = b == Backdrop::Acrylic;
        let ty = if on { DWMSBT_TRANSIENTWINDOW } else { DWMSBT_NONE };
        let modern = attr(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, ty.0 as u32);
        let m = if on && modern.is_ok() { -1 } else { 0 };
        let _ = DwmExtendFrameIntoClientArea(
            hwnd,
            &MARGINS { cxLeftWidth: m, cxRightWidth: m, cyTopHeight: m, cyBottomHeight: m },
        );
        accent(hwnd, b == Backdrop::AcrylicOld || (on && modern.is_err()));
        crate::log(|| format!("Hintergrund {b:?}, DWM-Acryl {modern:?}"));
    }
}

/// Windows 10 und fruehe Windows-11-Staende kennen das offizielle Attribut noch nicht.
unsafe fn accent(hwnd: HWND, on: bool) {
    #[repr(C)]
    struct Policy {
        state: u32,
        flags: u32,
        color: u32,
        anim: u32,
    }
    #[repr(C)]
    struct Data {
        attr: u32,
        data: *mut Policy,
        size: usize,
    }
    let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return };
    let Some(f) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return };
    let f: extern "system" fn(HWND, *mut Data) -> BOOL = std::mem::transmute(f);
    let mut p = Policy { state: if on { 4 } else { 0 }, flags: 0, color: 0x0100_0000, anim: 0 };
    let _ = f(hwnd, &mut Data { attr: 19, data: &mut p, size: size_of::<Policy>() });
}
