// Bindet FFmpeg und libass ein, gebaut mit native/build.sh.
fn main() {
    icon();
    println!("cargo:rerun-if-env-changed=FLICK_NATIVE");
    let dir = std::env::var("FLICK_NATIVE").unwrap_or_else(|_| format!("{}/native/out", std::env::var("CARGO_MANIFEST_DIR").unwrap()));
    println!("cargo:rerun-if-changed={dir}/lib/libflickmedia.a");
    println!("cargo:rustc-link-search=native={dir}/lib");
    for l in ["flickmedia", "ass", "avformat", "avcodec", "swresample", "avutil", "harfbuzz", "fribidi", "freetype", "webpdemux", "webpdecoder", "z"] {
        println!("cargo:rustc-link-lib=static={l}");
    }
    for l in ["gdi32", "user32", "ole32", "bcrypt"] {
        println!("cargo:rustc-link-lib={l}");
    }
}

/// Das Symbol fuer Explorer und Taskleiste und die Erlaubnis fuer lange Pfade.
fn icon() {
    println!("cargo:rerun-if-changed=res/flick.ico");
    let out = format!("{}/icon.o", std::env::var("OUT_DIR").unwrap());
    let rc = format!("{}/icon.rc", std::env::var("OUT_DIR").unwrap());
    let ico = format!("{}/res/flick.ico", std::env::var("CARGO_MANIFEST_DIR").unwrap()).replace('\\', "/");
    let man = ico.replace("flick.ico", "flick.manifest");
    println!("cargo:rerun-if-changed=res/flick.manifest");
    std::fs::write(&rc, format!("1 ICON \"{ico}\"\n1 24 \"{man}\"\n")).unwrap();
    let tool = std::env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let ok = std::process::Command::new(tool).args([&rc, "-O", "coff", "-o", &out]).status().is_ok_and(|s| s.success());
    assert!(ok, "windres fehlt oder ist gescheitert");
    println!("cargo:rustc-link-arg-bins={out}");
}
