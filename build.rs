// Windows only: embed the icon and version info. package/windows.rc is a template; the version
// comes from Cargo.toml so a release only has to bump it there.
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=package/windows.rc");
    println!("cargo:rerun-if-changed=package/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let parts: Vec<&str> = version.split(['.', '-']).take(3).collect();
    let commas = format!("{},0", parts.join(","));
    let icon = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("package/icon.ico");

    let template = std::fs::read_to_string("package/windows.rc").unwrap();
    let rc = template
        .replace("@VERSION_COMMAS@", &commas)
        .replace("@VERSION@", &version)
        .replace("@ICON@", &icon.display().to_string().replace('\\', "\\\\"));
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("app.rc");
    std::fs::write(&out, rc).unwrap();
    embed_resource::compile(&out, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
