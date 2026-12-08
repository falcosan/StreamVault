use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const TARGET: &str = "apple-darwin";
pub const ARCHIVE: &str = "tar.gz";
pub const SCRIPT: &str = "";
pub const JDK_OS: &str = "mac";
pub const JDK_HOME: &str = "Contents/Home";
pub const ANDROID_OS: &str = "mac";
pub const CMDLINE_TOOLS_SHA256: &str =
    "a2253766e128f6d4ff594d23857b67f52028a7e8773b2634dcc3d3e60d13b290";
pub const JDK_SHA256: &str = if cfg!(target_arch = "aarch64") {
    "48067f2b7c958ed104a9d8a5749be7d25220b0a356b4d2d1bcfaab3e16ad0b14"
} else {
    "1b5eff1741bb83d32e2e19aade71452bb42e40f047c01d3e178d438304c9a26d"
};
pub const DX_SHA256: &str = if cfg!(target_arch = "aarch64") {
    "342c92bc33dca60dadd725ed5e249923f049ae2e1e50b7477f4968d56695b425"
} else {
    "e3edbba285fa23a834aa7ceb558c9d8088cb3fbdcb48fb8c619532ed4d91cab7"
};

pub fn android_home() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join("Library/Android/sdk")
}

pub fn system_java() -> Option<PathBuf> {
    let output = std::process::Command::new("/usr/libexec/java_home")
        .output()
        .ok()?;
    let home = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !home.is_empty()).then(|| PathBuf::from(home))
}

pub fn open(url: &str) -> Result<(), String> {
    let opened = std::process::Command::new("open").arg(url).status();
    opened
        .is_ok_and(|status| status.success())
        .then_some(())
        .ok_or_else(|| format!("Cannot open {url}"))
}

pub fn private(dir: &Path) -> Result<(), String> {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())
}
