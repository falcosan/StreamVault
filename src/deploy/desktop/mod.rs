#[cfg(not(windows))]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(not(windows))]
use macos as os;
#[cfg(windows)]
use windows as os;

use super::{Session, VERSION, asset, binary, copy, find, read, say};
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub async fn deploy() -> Result<(), String> {
    os::install(&Session::new("desktop")?).await
}

async fn app(session: &Session) -> Result<PathBuf, String> {
    let Some(root) = &session.source else {
        say(format!("Downloading StreamVault {VERSION}…"));
        return session.download(&asset(os::APP), os::APP).await;
    };
    say(format!("Building StreamVault {VERSION}…"));
    session
        .run(
            Command::new("cargo")
                .args(["build", "--release"])
                .current_dir(root),
        )
        .await?;
    Ok(binary(
        &session.target_dir(root).await?.join("release"),
        "streamvault",
    ))
}

async fn tools(
    session: &Session,
    installed: &Path,
) -> Result<[(PathBuf, &'static str); 2], String> {
    let (platform, downloader_sha256) = os::DOWNLOADER;
    let downloader = format!(
        "https://github.com/nilaoda/N_m3u8DL-RE/releases/download/v0.6.0-beta/N_m3u8DL-RE_v0.6.0-beta_{platform}_20260629.{}",
        os::DOWNLOADER_ARCHIVE
    );
    let (ffmpeg, downloader) = tokio::try_join!(
        tool(session, os::FFMPEG, "ffmpeg", installed),
        tool(
            session,
            (&downloader, downloader_sha256),
            "N_m3u8DL-RE",
            installed
        )
    )?;
    Ok([(ffmpeg, os::FFMPEG.1), (downloader, downloader_sha256)])
}

fn stamp(tool: &Path) -> PathBuf {
    tool.with_added_extension("sha256")
}

async fn tool(
    session: &Session,
    (url, pinned): (&str, &str),
    name: &str,
    installed: &Path,
) -> Result<PathBuf, String> {
    let current = binary(installed, name);
    if current.is_file() && read(&stamp(&current)).is_ok_and(|stamp| stamp == pinned) {
        return Ok(current);
    }
    say(format!("Installing {name}…"));
    let archive = url.rsplit_once('/').map_or(url, |(_, file)| file);
    let archive = session.download_pinned(url, archive, pinned).await?;
    let dir = session.scratch.join(name);
    let wanted = binary(&dir, name);
    if archive.extension().is_none() {
        copy(&archive, &wanted)?;
    } else {
        session.unpack(&archive, &dir, &[]).await?;
    }
    let file = wanted.file_name().unwrap_or_default();
    find(&dir, &|found| file == found).ok_or_else(|| format!("{url} has no {}.", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{scratch_dir, serve};
    use crate::deploy::{remove, sha256, write};

    #[test]
    fn a_download_is_checked_by_its_sha256() {
        let dir = scratch_dir("deploy_sha256");
        write(&dir.join("abc"), "abc").unwrap();
        assert_eq!(
            sha256(&dir.join("abc")).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(sha256(&dir.join("missing")).is_err());
        remove(&dir);
    }

    #[tokio::test]
    async fn a_download_that_is_not_the_pinned_file_is_refused() {
        let (site, _) = serve(&[(200, "abc"), (200, "abc")]).await;
        let session = Session::new("deploy_pin").unwrap();
        let url = format!("{site}/tool.zip");
        let installed = session.scratch.join("installed");
        let refused = tool(&session, (&url, "other"), "ffmpeg", &installed)
            .await
            .unwrap_err();
        assert!(refused.contains("is not the file"), "{refused}");
        let pinned = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let unpacked = tool(&session, (&url, pinned), "ffmpeg", &installed)
            .await
            .unwrap_err();
        assert!(!unpacked.contains("is not the file"), "{unpacked}");
        remove(&session.out);
        remove(&session.log);
    }

    #[tokio::test]
    async fn a_download_without_an_extension_is_the_program_itself() {
        let (site, _) = serve(&[(200, "abc")]).await;
        let session = Session::new("deploy_program").unwrap();
        let url = format!("{site}/ffmpeg-darwin-arm64");
        let pinned = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let installed = session.scratch.join("installed");
        let program = tool(&session, (&url, pinned), "ffmpeg", &installed)
            .await
            .unwrap();
        assert_eq!(program, binary(&session.scratch.join("ffmpeg"), "ffmpeg"));
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "abc");
        remove(&session.out);
        remove(&session.log);
    }

    #[tokio::test]
    async fn an_installed_tool_of_the_pinned_build_is_kept() {
        let (site, requests) = serve(&[(200, "abc")]).await;
        let session = Session::new("deploy_kept").unwrap();
        let url = format!("{site}/ffmpeg-darwin-arm64");
        let pinned = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let installed = session.scratch.join("installed");
        let current = binary(&installed, "ffmpeg");
        write(&current, "old").unwrap();
        write(&stamp(&current), pinned).unwrap();
        let kept = tool(&session, (&url, pinned), "ffmpeg", &installed).await;
        assert_eq!(kept.unwrap(), current);
        assert!(requests.lock().unwrap().is_empty());
        write(&stamp(&current), "an older pin").unwrap();
        let fresh = tool(&session, (&url, pinned), "ffmpeg", &installed).await;
        assert_eq!(std::fs::read_to_string(fresh.unwrap()).unwrap(), "abc");
        remove(&session.out);
        remove(&session.log);
    }
}
