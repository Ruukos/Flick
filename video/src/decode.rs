//! Kleine Helfer fuer Media Foundation und Pfade.
use std::path::Path;
use std::sync::OnceLock;
use windows::Win32::Media::MediaFoundation::*;

pub fn ensure_mf() {
    static MF: OnceLock<()> = OnceLock::new();
    MF.get_or_init(|| unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    });
}

pub fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}
