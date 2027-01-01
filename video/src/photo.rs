//! Speichert das gezeigte Videobild als PNG.
use crate::long::exact;
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;

pub struct Pixels {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

/// Holt die Pixel aus der Grafikkarte, ohne Deckkraft.
pub fn read(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D) -> Result<Pixels> {
    unsafe {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut d);
        let (w, h) = (d.Width, d.Height);
        (d.Usage, d.BindFlags, d.MiscFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, 0, D3D11_CPU_ACCESS_READ.0 as u32);
        let mut s = None;
        dev.CreateTexture2D(&d, None, Some(&mut s))?;
        let s: ID3D11Texture2D = s.ok_or(Error::from(E_FAIL))?;
        ctx.CopyResource(&s, tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&s, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let mut px = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            let row = std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), w as usize * 4);
            px.extend(row.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]));
        }
        ctx.Unmap(&s, 0);
        Ok(Pixels { w, h, px })
    }
}

/// Aus einem selbst dekodierten Bild.
pub fn from_bgra(w: u32, h: u32, px: &[u8]) -> Pixels {
    Pixels { w, h, px: px.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect() }
}

/// Schneidet einen Teil aus, angegeben in Anteilen.
pub fn cropped(p: Pixels, [l, t, r, b]: [f64; 4]) -> Pixels {
    let at = |v: f64, n: u32| (v * n as f64).round().clamp(0.0, n as f64) as u32;
    let (x0, y0, x1, y1) = (at(l, p.w), at(t, p.h), at(r, p.w), at(b, p.h));
    if x1 <= x0 || y1 <= y0 || (x1 - x0, y1 - y0) == (p.w, p.h) {
        return p;
    }
    let px = (y0..y1).flat_map(|y| p.px[((y * p.w + x0) * 3) as usize..((y * p.w + x1) * 3) as usize].iter().copied()).collect();
    Pixels { w: x1 - x0, h: y1 - y0, px }
}

/// Dreht im Uhrzeigersinn.
pub fn turned(p: Pixels, rot: u32) -> Pixels {
    if rot % 360 == 0 {
        return p;
    }
    let (w, h) = (p.w as usize, p.h as usize);
    let (nw, nh) = if rot % 180 == 0 { (w, h) } else { (h, w) };
    let mut px = vec![0u8; p.px.len()];
    for y in 0..nh {
        for x in 0..nw {
            let (sx, sy) = match rot % 360 {
                90 => (y, h - 1 - x),
                180 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            let (a, b) = ((y * nw + x) * 3, (sy * w + sx) * 3);
            px[a..a + 3].copy_from_slice(&p.px[b..b + 3]);
        }
    }
    Pixels { w: nw as u32, h: nh as u32, px }
}

pub fn save(p: &Pixels, to: &Path) -> Result<()> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let mem = StructuredStorage::CreateStreamOnHGlobal(Default::default(), true)?;
        let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&mem, WICBitmapEncoderNoCache)?;
        let (mut f, mut bag) = (None, None);
        enc.CreateNewFrame(&mut f, &mut bag)?;
        let f = f.ok_or(Error::from(E_FAIL))?;
        f.Initialize(bag.as_ref())?;
        f.SetSize(p.w, p.h)?;
        let mut fmt = GUID_WICPixelFormat24bppBGR;
        f.SetPixelFormat(&mut fmt)?;
        f.WritePixels(p.h, p.w * 3, &p.px)?;
        f.Commit()?;
        enc.Commit()?;
        let mut len = 0;
        mem.Seek(0, STREAM_SEEK_END, Some(&mut len))?;
        mem.Seek(0, STREAM_SEEK_SET, None)?;
        let mut b = vec![0u8; len as usize];
        let mut n = 0;
        mem.Read(b.as_mut_ptr() as _, len as u32, Some(&mut n)).ok()?;
        std::fs::write(exact(to), &b[..n as usize])?;
        Ok(())
    }
}

/// Erster freier Name: "a.mp4", "a (2).mp4", ...
pub fn free_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    (1..).map(|i| dir.join(if i == 1 { format!("{stem}.{ext}") } else { format!("{stem} ({i}).{ext}") }))
        .find(|p| !exact(p).exists()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drehen() {
        let p = || Pixels { w: 2, h: 1, px: vec![1, 1, 1, 2, 2, 2] };
        let t = turned(p(), 90);
        assert_eq!((t.w, t.h, t.px[0]), (1, 2, 1));
        assert_eq!(turned(p(), 270).px[0], 2);
        assert_eq!(turned(p(), 180).px[0], 2);
    }
}
