const ICON: &str = "resources/desktop/windows/AppIcon.ico";

fn main() {
    println!("cargo::rerun-if-changed={ICON}");
    #[cfg(feature = "desktop")]
    windows_icon();
}

#[cfg(feature = "desktop")]
fn windows_icon() {
    use std::path::PathBuf;
    const IDI_APPLICATION: u16 = 32512;

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let root =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let resource = out.join("app.rc");
    let path = root.join(ICON).display().to_string().replace('\\', "/");
    std::fs::write(&resource, format!("{IDI_APPLICATION} ICON \"{path}\"\n"))
        .expect("the resource is writable");
    embed_resource::compile(&resource, embed_resource::NONE)
        .manifest_required()
        .expect("the Windows icon compiles");
}
