use std::path::{Path, PathBuf};

pub const TARGET: &str = "pc-windows-msvc";
pub const ARCHIVE: &str = "zip";
pub const SCRIPT: &str = ".bat";
pub const JDK_OS: &str = "windows";
pub const JDK_HOME: &str = "";
pub const ANDROID_OS: &str = "win";
pub const CMDLINE_TOOLS_SHA256: &str =
    "f911b4f03fbee117e2d22edb5f51a5efeae4e8c8aa78bb6bd3de4862ae299da6";
pub const JDK_SHA256: &str = "bbebea1469996b276683c9299c227b294f85c847039c82633218186a4ad4fbf2";
pub const DX_SHA256: &str = "45eb4f87b7f86fdba8508ee7e0ef1f9e13cf8f2ffcc6a2d5858d0e8ea7dd1531";

pub fn android_home() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_default()
        .join(r"Android\Sdk")
}

pub fn system_java() -> Option<PathBuf> {
    None
}

pub fn open(url: &str) -> Result<(), String> {
    std::process::Command::new("rundll32")
        .arg("url.dll,FileProtocolHandler")
        .arg(url)
        .spawn()
        .map(drop)
        .map_err(|e| format!("Cannot open {url}: {e}"))
}

pub fn private(_: &Path) -> Result<(), String> {
    Ok(())
}
