//! Einstellungen, die der Editor mit Flick teilt, und die Auswahl einer Datei.
use crate::lang::tr;
use std::path::PathBuf;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;

const KEY: PCWSTR = w!("Software\\Flick");

const TYPES: &str = "*.jpg;*.jpeg;*.jpe;*.jfif;*.png;*.webp;*.gif;*.bmp;*.dib;*.tif;*.tiff;*.ico;*.heic;*.heif;*.hif;*.avif;\
    *.jxl;*.jxr;*.wdp;*.hdp;*.dds;*.dng;*.cr2;*.cr3;*.nef;*.arw;*.orf;*.rw2;*.raf;*.pef;*.srw";

pub fn pick_file() -> Option<PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let (pat, name) = (HSTRING::from(TYPES), HSTRING::from(tr("Bilder")));
        let spec = [Common::COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(pat.as_ptr()) }];
        d.SetFileTypes(&spec).ok()?;
        d.Show(None).ok()?;
        let n = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = n.to_string().ok();
        CoTaskMemFree(Some(n.0 as _));
        s.map(PathBuf::from)
    }
}

pub fn get_setting(name: PCWSTR, default: u32) -> u32 {
    let (mut v, mut n) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, KEY, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n))
    };
    if r == ERROR_SUCCESS { v } else { default }
}

pub fn set_setting(name: PCWSTR, v: u32) {
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, KEY, name, REG_DWORD.0, Some(&v as *const _ as _), 4);
    }
}
