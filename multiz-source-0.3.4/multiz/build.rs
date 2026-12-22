use std::process::Command;
fn main() {
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/app.manifest");
    println!("cargo:rerun-if-changed=res/app.ico");
    // số phiên bản trong thông tin file exe (Properties > Details) lấy theo Cargo.toml
    println!("cargo:rerun-if-changed=Cargo.toml");
    let out = std::env::var("OUT_DIR").unwrap();
    let v = |k: &str| std::env::var(k).unwrap_or_else(|_| "0".into());
    let header = format!(
        "#define VER_MAJOR {}\n#define VER_MINOR {}\n#define VER_PATCH {}\n#define VER_STR \"{}\"\n",
        v("CARGO_PKG_VERSION_MAJOR"),
        v("CARGO_PKG_VERSION_MINOR"),
        v("CARGO_PKG_VERSION_PATCH"),
        v("CARGO_PKG_VERSION"),
    );
    std::fs::write(format!("{out}/version.h"), header).expect("version.h");
    let obj = format!("{}/app_res.o", out);
    let windres = std::env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let st = Command::new(windres)
        .args(["--input-format=rc", "-O", "coff", "-c", "65001", "--include-dir", &out, "-i", "res/app.rc", "-o", &obj])
        .status()
        .expect("windres");
    assert!(st.success());
    println!("cargo:rustc-link-arg-bins={}", obj);
}
