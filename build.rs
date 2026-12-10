// Windows only: embed the icon and version info from package/windows.rc.
fn main() {
    println!("cargo:rerun-if-changed=package/windows.rc");
    println!("cargo:rerun-if-changed=package/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("package/windows.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
