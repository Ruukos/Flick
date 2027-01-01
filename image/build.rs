/// Das Symbol fuer Explorer und Taskleiste und die Erlaubnis fuer lange Pfade.
fn main() {
    println!("cargo:rerun-if-changed=res/image.ico");
    println!("cargo:rerun-if-changed=res/flick.manifest");
    let out = format!("{}/icon.o", std::env::var("OUT_DIR").unwrap());
    let rc = format!("{}/icon.rc", std::env::var("OUT_DIR").unwrap());
    let res = format!("{}/res", std::env::var("CARGO_MANIFEST_DIR").unwrap()).replace('\\', "/");
    std::fs::write(&rc, format!("1 ICON \"{res}/image.ico\"\n1 24 \"{res}/flick.manifest\"\n")).unwrap();
    let tool = std::env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let ok = std::process::Command::new(tool).args([&rc, "-O", "coff", "-o", &out]).status().is_ok_and(|s| s.success());
    assert!(ok, "windres fehlt oder ist gescheitert");
    println!("cargo:rustc-link-arg-bins={out}");
}
