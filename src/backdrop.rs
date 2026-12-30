//! Fensterhintergrund: Acryl, durchsichtig oder schwarz.
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::Effects::*;
use windows::System::{DispatcherQueue, DispatcherQueueController};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::WinRT::Composition::*;
use windows::Win32::System::WinRT::Graphics::Direct2D::*;
use windows::Win32::System::WinRT::*;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows_numerics::Vector2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backdrop {
    /// SetWindowCompositionAttribute: undokumentiert, lief bei 0.3 bis 0.6 auf Windows 11.
    Acrylic,
    Transparent,
    Black,
    /// Offizielle Schnittstelle Windows.UI.Composition als eigene Ebene hinter dem Bild.
    Layered,
}

pub const BACKDROPS: [(Backdrop, &str); 4] =
    [
        (Backdrop::Acrylic, "Acryl"),
        (Backdrop::Transparent, "Transparent"),
        (Backdrop::Black, "Schwarz"),
        (Backdrop::Layered, "Acryl (Windows-Komposition)"),
    ];

impl Backdrop {
    /// Toenung ueber dem, was Windows hinter dem Fenster zeigt.
    pub fn tint(self) -> [f32; 4] {
        match self {
            Backdrop::Acrylic | Backdrop::Layered => [0.06, 0.06, 0.06, 0.30],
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

/// Versuche, siehe `probe`.
pub fn probes(hwnd: HWND) {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::Controls::MARGINS;
    unsafe {
        if crate::probe("bb") {
            let rgn = CreateRectRgn(0, 0, -1, -1);
            let b = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION, fEnable: true.into(), hRgnBlur: rgn, ..Default::default() };
            crate::log(|| format!("bb {:?}", DwmEnableBlurBehindWindow(hwnd, &b)));
        }
        if let Some(v) = crate::probe_val("sb") {
            crate::log(|| format!("sb {:?}", attr(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, v.parse().unwrap_or(0))));
        }
        if let Some(v) = crate::probe_val("nc") {
            crate::log(|| format!("nc {:?}", attr(hwnd, DWMWA_NCRENDERING_POLICY, v.parse().unwrap_or(0))));
        }
        if crate::probe("cc") {
            crate::log(|| format!("cc {:?}", attr(hwnd, DWMWA_CAPTION_COLOR, 0xFFFF_FFFE)));
        }
        if crate::probe("ef") {
            let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
            crate::log(|| format!("ef {:?}", DwmExtendFrameIntoClientArea(hwnd, &m)));
        }
    }
}

pub fn round_corners(hwnd: HWND, on: bool) {
    let v = if on { DWMWCP_ROUND } else { DWMWCP_DONOTROUND };
    unsafe {
        let _ = attr(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, v.0 as u32);
    }
}

/// Ohne Accent legt Windows 11 (26H2 gemessen) eine deckende dunkle Flaeche hinter das Fenster, und
/// DWMWA_SYSTEMBACKDROP_TYPE bleibt hinter DirectComposition-Inhalten unsichtbar. Deshalb hat das
/// Fenster immer einen Accent: Weichzeichner oder voll durchsichtig, nie "aus".
pub fn apply(hwnd: HWND, b: Backdrop, layer: &mut Option<Layer>) {
    let state = if b == Backdrop::Acrylic { Accent::Blur } else { Accent::Clear };
    if b != Backdrop::Layered {
        leave(hwnd, layer, state);
    } else {
        // Der Accent zuerst: Er nimmt sonst den Host-Hintergrund der Ebene wieder weg.
        if !crate::probe("np") {
            unsafe { accent(hwnd, Accent::Clear) };
        }
        if layer.is_none() {
            match Layer::new(hwnd) {
                Ok(l) => *layer = Some(l),
                Err(e) => {
                    crate::log(|| format!("Acryl-Ebene nicht verfuegbar: {e}"));
                    unsafe { accent(hwnd, Accent::Blur) };
                }
            }
        }
        if let Some(l) = layer {
            let _ = l.visual.SetIsVisible(true);
            let _ = unsafe { attr(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, 1) };
        }
    }
    crate::log(|| format!("Hintergrund {b:?}, Ebene: {}", layer.is_some()));
}

fn leave(hwnd: HWND, layer: &mut Option<Layer>, state: Accent) {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let had = layer.is_some();
    unsafe {
        if !had {
            accent(hwnd, state);
        } else if crate::probe("v1") {
            accent(hwnd, state);
            layer.take();
        } else if crate::probe("v2") {
            layer.take();
            accent(hwnd, state);
        } else if crate::probe("v3") {
            layer.take();
            let _ = attr(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, 0);
            accent(hwnd, Accent::Off);
            accent(hwnd, state);
        } else if crate::probe("v4") {
            if let Some(l) = layer {
                let _ = l.visual.SetIsVisible(false);
            }
            accent(hwnd, state);
        } else if crate::probe("v5") {
            layer.take();
            let _ = attr(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, 0);
            accent(hwnd, state);
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        } else {
            layer.take();
            let _ = attr(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, 0);
            accent(hwnd, state);
        }
    }
}

/// Die Acryl-Ebene. Die Felder halten die Verbindung zum Fenster.
pub struct Layer {
    visual: SpriteVisual,
    target: DesktopWindowTarget,
    compositor: Compositor,
}

impl Drop for Layer {
    fn drop(&mut self) {
        let _ = self.target.Close();
        let _ = self.compositor.Close();
    }
}

impl Layer {
    fn new(hwnd: HWND) -> Result<Layer> {
        unsafe {
            dispatcher_queue()?;
            let compositor = Compositor::new()?;
            // false: hinter dem eigentlichen Inhalt, der sein eigenes Ziel davor hat.
            let target = compositor.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false)?;
            let visual = compositor.CreateSpriteVisual()?;
            visual.SetRelativeSizeAdjustment(Vector2 { x: 1.0, y: 1.0 })?;
            let host = compositor.CreateHostBackdropBrush()?;
            match blurred(&compositor, &host) {
                Ok(b) => visual.SetBrush(&b)?,
                Err(e) => {
                    crate::log(|| format!("Acryl ohne zusaetzliche Unschaerfe: {e}"));
                    visual.SetBrush(&host)?;
                }
            }
            target.SetRoot(&visual)?;
            crate::log(|| "Acryl-Ebene bereit".into());
            Ok(Layer { visual, target, compositor })
        }
    }

    pub fn set_opacity(&self, o: f32) {
        let _ = self.visual.SetOpacity(o);
    }
}

/// Der Compositor braucht eine Warteschlange auf diesem Thread. Zur Laufzeit geladen,
/// damit das Programm auch ohne coremessaging.dll startet.
/// Pro Thread nur eine, deshalb bleibt sie bis zum Programmende bestehen.
unsafe fn dispatcher_queue() -> Result<()> {
    if DispatcherQueue::GetForCurrentThread().is_ok() {
        return Ok(());
    }
    let dll = LoadLibraryExW(w!("coremessaging.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
    let f = GetProcAddress(dll, s!("CreateDispatcherQueueController")).ok_or(Error::from(E_NOTIMPL))?;
    let f: extern "system" fn(DispatcherQueueOptions, *mut *mut core::ffi::c_void) -> HRESULT = std::mem::transmute(f);
    let o = DispatcherQueueOptions {
        dwSize: size_of::<DispatcherQueueOptions>() as u32,
        threadType: DQTYPE_THREAD_CURRENT,
        apartmentType: DQTAT_COM_NONE,
    };
    let mut p = std::ptr::null_mut();
    f(o, &mut p).ok()?;
    std::mem::forget(DispatcherQueueController::from_raw(p));
    Ok(())
}

/// Hintergrund stark weichgezeichnet (Radius wie beim Acryl von Windows 11), auf dunklem Grund,
/// falls Windows die Transparenz abgeschaltet hat.
fn blurred(c: &Compositor, host: &CompositionBackdropBrush) -> Result<CompositionEffectBrush> {
    let name = HSTRING::from("Hinten");
    let src: IGraphicsEffectSource = CompositionEffectSourceParameter::Create(&name)?.cast()?;
    let floor = effect(CLSID_D2D1Flood, vec![Prop::Color([0.17, 0.17, 0.17, 1.0])], vec![])?;
    let both = effect(CLSID_D2D1Composite, vec![Prop::Int(D2D1_COMPOSITE_MODE_SOURCE_OVER.0 as u32)], vec![floor.cast()?, src])?;
    let blur = effect(
        CLSID_D2D1GaussianBlur,
        vec![
            Prop::Num(30.0),
            Prop::Int(D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32),
            Prop::Int(D2D1_BORDER_MODE_HARD.0 as u32),
        ],
        vec![both.cast()?],
    )?;
    let brush = c.CreateEffectFactory(&blur)?.CreateBrush()?;
    brush.SetSourceParameter(&name, host)?;
    Ok(brush)
}

enum Prop {
    Num(f32),
    Int(u32),
    Color([f32; 4]),
}

/// Beschreibt dem Compositor einen Direct2D-Effekt.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Effect {
    id: GUID,
    props: Vec<Prop>,
    inputs: Vec<AgileReference<IGraphicsEffectSource>>,
}

fn effect(id: GUID, props: Vec<Prop>, inputs: Vec<IGraphicsEffectSource>) -> Result<IGraphicsEffect> {
    let inputs = inputs.iter().map(AgileReference::new).collect::<Result<_>>()?;
    Ok(Effect { id, props, inputs }.into())
}

impl IGraphicsEffect_Impl for Effect_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(HSTRING::new())
    }
    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectSource_Impl for Effect_Impl {}

impl IGraphicsEffectD2D1Interop_Impl for Effect_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(self.id)
    }
    fn GetNamedPropertyMapping(&self, _: &PCWSTR, _: *mut u32, _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING) -> Result<()> {
        Err(E_INVALIDARG.into())
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(self.props.len() as u32)
    }
    fn GetProperty(&self, i: u32) -> Result<IPropertyValue> {
        match self.props.get(i as usize).ok_or(Error::from(E_INVALIDARG))? {
            Prop::Num(v) => PropertyValue::CreateSingle(*v)?,
            Prop::Int(v) => PropertyValue::CreateUInt32(*v)?,
            Prop::Color(v) => PropertyValue::CreateSingleArray(v)?,
        }
        .cast()
    }
    fn GetSource(&self, i: u32) -> Result<IGraphicsEffectSource> {
        self.inputs.get(i as usize).ok_or(Error::from(E_INVALIDARG))?.resolve()
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(self.inputs.len() as u32)
    }
}

#[derive(Clone, Copy)]
enum Accent {
    #[allow(dead_code)]
    Off,
    /// ACCENT_ENABLE_TRANSPARENTGRADIENT mit eigener Farbe (Flag 2) und Deckkraft 0.
    Clear,
    /// ACCENT_ENABLE_ACRYLICBLURBEHIND.
    Blur,
}

/// Ohne offizielle Dokumentation. Wird nur beim Wechsel gesetzt, nie waehrend der Blende.
unsafe fn accent(hwnd: HWND, a: Accent) -> bool {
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
    let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return false };
    let Some(f) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return false };
    let f: extern "system" fn(HWND, *mut Data) -> BOOL = std::mem::transmute(f);
    let (state, flags, color) = match a {
        Accent::Off => (0, 0, 0),
        Accent::Clear => (2, 2, 0),
        Accent::Blur => (4, 0, 0x0100_0000),
    };
    let mut p = Policy { state, flags, color, anim: 0 };
    f(hwnd, &mut Data { attr: 19, data: &mut p, size: size_of::<Policy>() }).as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::*;

    // Verkettete Effekte brauchen RoGetAgileReference, das Wine nicht hat, Zahlenwerte PropertyValue.
    #[test]
    fn effekt_ist_lesbar() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let e = effect(CLSID_D2D1GaussianBlur, vec![Prop::Num(30.0), Prop::Int(1)], vec![]).unwrap();
            let e: IGraphicsEffectD2D1Interop = e.cast().unwrap();
            assert_eq!(e.GetEffectId().unwrap(), CLSID_D2D1GaussianBlur);
            assert_eq!((e.GetPropertyCount().unwrap(), e.GetSourceCount().unwrap()), (2, 0));
            assert!(e.GetSource(0).is_err() && e.GetProperty(2).is_err());
        }
    }
}
