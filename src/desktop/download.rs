use super::config::{AppConfig, missing_ok};
use super::os;
use crate::app::Subtitle;
use crate::providers::{Episode, MediaEntry, StreamUrl, same_place};
use dioxus::logger::tracing::warn;
use regex::bytes::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env::consts::EXE_SUFFIX;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::LazyLock;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use uuid::Uuid;

const ERROR_LINES: usize = 5;
const MAX_ROW: usize = 4096;
const DONE: &[u8] = b"INFO : Done";
const TRACK: &str = "track";
const SAVE_PATTERN: &str = "<SaveName>.<Language>.<Id>";
const ASSETS: &str = "assets";
const SUBTITLES: &str = "subtitles";
const SYSTEM_FILES: [&str; 3] = [".DS_Store", "Thumbs.db", "desktop.ini"];

enum Pass {
    Media,
    Subtitles,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Status {
    Queued,
    Downloading(u8),
    Muxing,
    Completed,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub id: Uuid,
    pub file: PathBuf,
    pub entry: MediaEntry,
    pub season: Option<u32>,
    pub episode: Option<Episode>,
    pub status: Status,
    pub size: Option<u64>,
}

impl Status {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Downloading(_) | Self::Muxing)
    }
}

impl Download {
    pub fn new(
        config: &AppConfig,
        entry: &MediaEntry,
        season: Option<u32>,
        episode: Option<&Episode>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            file: target(config, entry, season, episode),
            entry: entry.clone(),
            season,
            episode: episode.cloned(),
            status: Status::Queued,
            size: None,
        }
    }

    pub fn is_for(
        &self,
        entry: &MediaEntry,
        season: Option<u32>,
        episode: Option<&Episode>,
    ) -> bool {
        same_place(
            (&self.entry, self.season, self.episode.as_ref()),
            (entry, season, episode),
        )
    }

    pub fn apart_from(mut self, others: &[Self]) -> Self {
        let (Some(folder), Some(name)) = (self.file.parent(), self.file.file_name()) else {
            return self;
        };
        if others
            .iter()
            .any(|other| other.file.parent() == Some(folder))
        {
            let id = self.episode.as_ref().map_or(self.entry.key().1, |e| e.id);
            let own = format!("{} {id}", folder.file_name().unwrap_or_default().display());
            self.file = folder.with_file_name(own).join(name);
        }
        self
    }

    pub fn restored(self, root: &Path) -> Option<Self> {
        match self.status {
            Status::Completed => (self.file.is_file() || !root.is_dir()).then_some(self),
            Status::Failed(_) => Some(self),
            _ => Some(Self {
                status: Status::Queued,
                ..self
            }),
        }
    }
}

pub fn status(
    downloads: &[Download],
    entry: &MediaEntry,
    season: Option<u32>,
    episode: Option<&Episode>,
) -> Option<Status> {
    latest(downloads, entry, season, episode).map(|d| d.status.clone())
}

pub fn saved_file(
    downloads: &[Download],
    entry: &MediaEntry,
    season: Option<u32>,
    episode: Option<&Episode>,
) -> Option<PathBuf> {
    latest(downloads, entry, season, episode)
        .filter(|d| d.status == Status::Completed)
        .map(|d| d.file.clone())
}

fn latest<'a>(
    downloads: &'a [Download],
    entry: &MediaEntry,
    season: Option<u32>,
    episode: Option<&Episode>,
) -> Option<&'a Download> {
    downloads
        .iter()
        .rev()
        .find(|d| d.is_for(entry, season, episode))
        .filter(|d| d.status != Status::Completed || d.file.is_file())
}

pub fn local_file(
    config: &AppConfig,
    downloads: &[Download],
    entry: &MediaEntry,
    season: Option<u32>,
    episode: Option<&Episode>,
) -> Option<PathBuf> {
    targets(config, entry, season, episode)
        .into_iter()
        .find(|file| {
            file.is_file()
                && downloads
                    .iter()
                    .all(|d| d.file != *file || d.is_for(entry, season, episode))
        })
}

pub fn subtitles(video: &Path) -> Vec<Subtitle> {
    let (Some(dir), Some(name)) = (video.parent(), video.file_stem().and_then(OsStr::to_str))
    else {
        return Vec::new();
    };
    let mut subtitles: Vec<(u32, Subtitle)> = [subtitle_dir(video), dir.to_path_buf()]
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|file| file.extension().is_some_and(|ext| ext == "vtt"))
        .filter_map(|file| {
            let (language, id) = sidecar(name, &file)?;
            Some((id, Subtitle { file, language }))
        })
        .collect();
    subtitles.sort_by_key(|(id, _)| *id);
    subtitles
        .into_iter()
        .map(|(_, subtitle)| subtitle)
        .collect()
}

fn subtitle_dir(video: &Path) -> PathBuf {
    video.with_file_name(ASSETS).join(SUBTITLES)
}

fn sidecar(name: &str, file: &Path) -> Option<(String, u32)> {
    let tags = file
        .file_stem()?
        .to_str()?
        .strip_prefix(name)?
        .strip_prefix('.')?;
    let (language, id) = tags.rsplit_once('.').unwrap_or(("", tags));
    if language.contains('.') {
        return None;
    }
    Some((language.to_owned(), id.parse().ok()?))
}

fn target(
    config: &AppConfig,
    entry: &MediaEntry,
    season: Option<u32>,
    episode: Option<&Episode>,
) -> PathBuf {
    targets(config, entry, season, episode).swap_remove(0)
}

fn targets(
    config: &AppConfig,
    entry: &MediaEntry,
    season: Option<u32>,
    episode: Option<&Episode>,
) -> Vec<PathBuf> {
    if let (Some(season), Some(episode)) = (season, episode) {
        let title = config
            .output
            .map_episode_name
            .replace("%(episode_name)", &episode.name)
            .replace("%(season)", &format!("{season:02}"))
            .replace(
                "%(episode)",
                &format!("{:02}{}", episode.number, episode.fraction()),
            )
            .replace("%(show_name)", &entry.name);
        let file = format!("{}.{}", sanitize_filename(&title), config.process.extension);
        let season_dir = |show: &str| {
            config
                .serie_dir()
                .join(sanitize_filename(show))
                .join(format!("S{season:02}"))
        };
        let named = season_dir(&entry.name);
        vec![
            season_dir(&entry.display_title())
                .join(sanitize_filename(&title))
                .join(&file),
            named.join(sanitize_filename(&title)).join(&file),
            named.join(file),
        ]
    } else {
        let title = sanitize_filename(&entry.display_title());
        let file = config
            .movie_dir()
            .join(&title)
            .join(format!("{title}.{}", config.process.extension));
        vec![file]
    }
}

pub async fn run(
    config: &AppConfig,
    download: &Download,
    stream: &StreamUrl,
    mut report: impl FnMut(Status),
) {
    report(Status::Downloading(0));
    let work = work_dir(download.id);
    let result = fetch(config, download, stream, &work, &mut report).await;
    remove_leftovers(&work, &download.file).await;
    report(match result {
        Ok(()) => Status::Completed,
        Err(e) => Status::Failed(e),
    });
}

async fn fetch(
    config: &AppConfig,
    download: &Download,
    stream: &StreamUrl,
    work: &Path,
    report: &mut impl FnMut(Status),
) -> Result<(), String> {
    if !stream.url.starts_with("http") {
        return Err(format!("Not a stream address: {}", stream.url));
    }
    let (Some(dir), Some(file)) = (download.file.parent(), download.file.file_name()) else {
        return Err(format!("Invalid output path: {}", download.file.display()));
    };
    let tmp = work.join("tmp");
    tokio::fs::create_dir_all(&tmp)
        .await
        .map_err(|e| format!("Cannot create tmp dir: {e}"))?;
    let tracks = work.join("tracks");
    reset_dir(&tracks)
        .await
        .map_err(|e| format!("Cannot create tracks dir: {e}"))?;
    let ffmpeg = find_binary("ffmpeg");
    let mut child = downloader(config, stream, &tracks, &tmp, &ffmpeg, Pass::Media)
        .spawn()
        .map_err(|e| format!("Failed to start N_m3u8DL-RE: {e}"))?;

    let mut progress = Progress::default();
    let mut errors = Vec::new();
    tokio::join!(
        each_chunk(child.stdout.take(), |output| {
            if let Some(percent) = progress.update(output) {
                report(Status::Downloading(percent));
            }
        }),
        each_line(child.stderr.take(), |line| {
            if errors.len() < ERROR_LINES && is_meaningful(line) {
                errors.push(line.to_owned());
            }
        }),
        async {
            if let Some(status) = download_subtitles(config, stream, &tracks, work, &ffmpeg).await
                && !status.as_ref().is_ok_and(ExitStatus::success)
            {
                warn!("subtitle download failed: {status:?}");
            }
        },
    );

    let exit = child
        .wait()
        .await
        .map_err(|e| format!("Process error: {e}"))?;
    let errors = [progress.errors.as_slice(), &errors].concat();
    if !exit.success() {
        return Err(exit_message(exit, &errors));
    }
    if !progress.finished() {
        return Err(with_errors(
            "N_m3u8DL-RE could not download every track".into(),
            &errors,
        ));
    }
    let (media, subtitles) = scan_tracks(&tracks).await;
    report(Status::Muxing);
    let muxed = work.join(file);
    mux(&ffmpeg, &muxed, &media)
        .await
        .map_err(|e| format!("Mux failed: {e}"))?;
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| format!("Cannot create output dir: {e}"))?;
    save_subtitles(&subtitles, &download.file)
        .await
        .map_err(|e| format!("Cannot save subtitles: {e}"))?;
    move_file(&muxed, &download.file)
        .await
        .map_err(|e| format!("Cannot save output: {e}"))
}

#[derive(Default)]
struct Progress {
    pending: Vec<u8>,
    streams: HashMap<String, (u64, u64)>,
    percent: u8,
    errors: Vec<String>,
}

impl Progress {
    fn update(&mut self, output: impl AsRef<[u8]>) -> Option<u8> {
        static ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?:Vid|Aud|Sub) ").unwrap());
        static ERROR: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"ERROR\s*:\s*([^\x1b\r\n]+)[\x1b\r\n]").unwrap());
        self.pending.extend_from_slice(output.as_ref());
        for found in ERROR.captures_iter(&self.pending) {
            let error = String::from_utf8_lossy(&found[1]).trim().to_owned();
            if self.errors.len() < ERROR_LINES && !self.errors.contains(&error) {
                self.errors.push(error);
            }
        }
        let starts: Vec<usize> = ROW
            .find_iter(&self.pending)
            .map(|row| row.start())
            .collect();
        let ends = starts.iter().skip(1).copied().chain([self.pending.len()]);
        for (start, end) in starts.iter().copied().zip(ends) {
            if let Some((stream, segments)) = segments(&self.pending[start..end]) {
                self.streams.insert(stream, segments);
            }
        }
        let unfinished = starts.last().copied().unwrap_or_default();
        self.pending
            .drain(..unfinished.max(self.pending.len().saturating_sub(MAX_ROW)));
        let (done, total) = self
            .streams
            .values()
            .fold((0, 0), |(done, total), (d, t)| (done + d, total + t));
        let percent = u8::try_from((done * 100 / total.max(1)).min(100)).ok()?;
        (percent != self.percent).then(|| {
            self.percent = percent;
            percent
        })
    }

    fn finished(&self) -> bool {
        self.pending.windows(DONE.len()).any(|bytes| bytes == DONE)
    }
}

fn segments(row: &[u8]) -> Option<(String, (u64, u64))> {
    static SEGMENTS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d+)/(\d+)\s*\d+(?:[.,]\d+)?\s*%").unwrap());
    let counts = SEGMENTS.captures(row)?;
    let number = |group: usize| std::str::from_utf8(&counts[group]).ok()?.parse().ok();
    let stream = String::from_utf8_lossy(&row[..counts.get(0)?.start()])
        .split_whitespace()
        .filter(|token| token.chars().any(char::is_alphanumeric))
        .collect::<Vec<_>>()
        .join(" ");
    Some((stream, (number(1)?, number(2)?)))
}

async fn each_chunk(source: Option<impl AsyncRead + Unpin>, mut handle: impl FnMut(&[u8])) {
    let Some(source) = source else { return };
    let mut reader = BufReader::new(source);
    while let Ok(chunk) = reader.fill_buf().await
        && !chunk.is_empty()
    {
        handle(chunk);
        let read = chunk.len();
        reader.consume(read);
    }
}

async fn each_line(source: Option<impl AsyncRead + Unpin>, mut handle: impl FnMut(&str)) {
    let Some(source) = source else { return };
    let mut reader = BufReader::new(source);
    let mut buffer = Vec::new();
    while reader
        .read_until(b'\n', &mut buffer)
        .await
        .is_ok_and(|read| read > 0)
    {
        for line in buffer.split(|b| matches!(b, b'\r' | b'\n')) {
            handle(&String::from_utf8_lossy(line));
        }
        buffer.clear();
    }
}

async fn download_subtitles(
    config: &AppConfig,
    stream: &StreamUrl,
    tracks: &Path,
    work: &Path,
    ffmpeg: &Path,
) -> Option<std::io::Result<ExitStatus>> {
    if !config.process.merge_subtitle {
        return None;
    }
    let tmp = work.join("subtitles");
    let mut command = downloader(config, stream, tracks, &tmp, ffmpeg, Pass::Subtitles);
    Some(
        command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await,
    )
}

fn downloader(
    config: &AppConfig,
    stream: &StreamUrl,
    tracks: &Path,
    tmp: &Path,
    ffmpeg: &Path,
    pass: Pass,
) -> Command {
    let settings = &config.download;
    let mut cmd = os::command(find_binary("N_m3u8DL-RE"));
    cmd.kill_on_drop(true)
        .arg(&stream.url)
        .arg("--save-name")
        .arg(TRACK)
        .arg("--save-pattern")
        .arg(SAVE_PATTERN)
        .arg("--save-dir")
        .arg(tracks)
        .arg("--tmp-dir")
        .arg(tmp)
        .args([
            "--no-log",
            "--binary-merge",
            "--del-after-done",
            "--auto-subtitle-fix",
            "false",
            "--check-segments-count",
            "true",
            "--force-ansi-console",
            "--no-ansi-color",
        ]);
    if ffmpeg.is_absolute() {
        cmd.arg("--ffmpeg-binary-path").arg(ffmpeg);
    }
    if settings.concurrent_download {
        cmd.arg("--concurrent-download");
    }
    cmd.arg("--thread-count")
        .arg(settings.thread_count.to_string())
        .arg("--download-retry-count")
        .arg(settings.retry_count.to_string());
    if !settings.max_speed.is_empty() {
        cmd.arg("--max-speed").arg(&settings.max_speed);
    }
    match pass {
        Pass::Media => {
            cmd.arg("--select-video")
                .arg(&settings.select_video)
                .arg("--select-audio")
                .arg(&settings.select_audio);
            if !config.process.merge_audio {
                cmd.args(["--drop-audio", "all"]);
            }
        }
        Pass::Subtitles => {
            cmd.arg("--select-subtitle").arg(&settings.select_subtitle);
        }
    }
    for (key, value) in &stream.headers {
        cmd.arg("--header").arg(format!("{key}: {value}"));
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

async fn mux(ffmpeg: &Path, output: &Path, media: &[PathBuf]) -> Result<(), String> {
    if media.is_empty() {
        return Err("No media files found after download".into());
    }
    let result = muxer(ffmpeg, output, media)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if result.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&result.stderr);
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim().starts_with("frame="))
        .collect();
    let tail = lines[lines.len().saturating_sub(ERROR_LINES)..].join("\n");
    Err(format!("ffmpeg exited: {}\n{tail}", result.status))
}

fn muxer(ffmpeg: &Path, output: &Path, media: &[PathBuf]) -> Command {
    let mut cmd = os::command(ffmpeg);
    cmd.kill_on_drop(true).arg("-y");
    for input in media {
        cmd.arg("-i").arg(input);
    }
    for i in 0..media.len() {
        cmd.arg("-map")
            .arg(format!("{i}:v?"))
            .arg("-map")
            .arg(format!("{i}:a?"));
    }
    cmd.args(["-c:v", "copy", "-c:a", "copy"]).arg(output);
    cmd
}

pub async fn discard(download: &Download) {
    remove_leftovers(&work_dir(download.id), &download.file).await;
}

async fn remove_leftovers(work: &Path, video: &Path) {
    let partial = video.with_extension("part");
    let removed = [
        (work, tokio::fs::remove_dir_all(work).await),
        (partial.as_path(), tokio::fs::remove_file(&partial).await),
    ];
    for (path, result) in removed {
        if let Err(e) = missing_ok(result) {
            warn!("{} remove error: {e}", path.display());
        }
    }
}

pub fn sweep(downloads: &[Download]) {
    let kept: Vec<Uuid> = downloads.iter().map(|d| d.id).collect();
    let orphans = orphans(&work_root(), &kept);
    std::thread::spawn(move || {
        for orphan in orphans {
            if let Err(e) = std::fs::remove_dir_all(&orphan) {
                warn!("{} remove error: {e}", orphan.display());
            }
        }
    });
}

fn orphans(root: &Path, kept: &[Uuid]) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| Uuid::parse_str(name).ok())
                .is_some_and(|id| !kept.contains(&id))
        })
        .map(|entry| entry.path())
        .collect()
}

fn work_root() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("StreamVault")
}

fn work_dir(id: Uuid) -> PathBuf {
    work_root().join(id.to_string())
}

async fn reset_dir(dir: &Path) -> std::io::Result<()> {
    missing_ok(tokio::fs::remove_dir_all(dir).await)?;
    tokio::fs::create_dir_all(dir).await
}

async fn scan_tracks(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut media = Vec::new();
    let mut subtitles = Vec::new();
    if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            match path.extension().and_then(|x| x.to_str()) {
                Some("ts" | "mp4" | "m4a") => {
                    let size = entry.metadata().await.map_or(0, |m| m.len());
                    media.push((path, size));
                }
                Some("vtt") => subtitles.push(path),
                _ => {}
            }
        }
    }
    media.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    (media.into_iter().map(|(path, _)| path).collect(), subtitles)
}

pub async fn delete(config: &AppConfig, video: &Path) -> std::io::Result<()> {
    missing_ok(tokio::fs::remove_file(video).await)?;
    remove_subtitles(video).await?;
    let roots = [config.serie_dir(), config.movie_dir()];
    if !roots.iter().any(|root| video.starts_with(root)) {
        return Ok(());
    }
    let subtitles = subtitle_dir(video);
    for dir in subtitles
        .ancestors()
        .take_while(|dir| !roots.iter().any(|root| root == dir))
    {
        if !remove_if_empty(dir).await? {
            break;
        }
    }
    Ok(())
}

async fn remove_if_empty(dir: &Path) -> std::io::Result<bool> {
    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    let mut clutter = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        if !SYSTEM_FILES.iter().any(|name| entry.file_name() == *name) {
            return Ok(false);
        }
        clutter.push(entry.path());
    }
    for file in clutter {
        tokio::fs::remove_file(file).await?;
    }
    tokio::fs::remove_dir(dir).await?;
    Ok(true)
}

async fn remove_subtitles(video: &Path) -> std::io::Result<()> {
    for subtitle in subtitles(video) {
        missing_ok(tokio::fs::remove_file(subtitle.file).await)?;
    }
    Ok(())
}

async fn save_subtitles(files: &[PathBuf], video: &Path) -> std::io::Result<()> {
    remove_subtitles(video).await?;
    let dir = subtitle_dir(video);
    if !files.is_empty() {
        tokio::fs::create_dir_all(&dir).await?;
    }
    for file in files {
        if let Some(name) = sidecar_name(file, video) {
            move_file(file, &dir.join(name)).await?;
        }
    }
    Ok(())
}

fn sidecar_name(track: &Path, video: &Path) -> Option<String> {
    let tags = track.file_name()?.to_str()?.strip_prefix(TRACK)?;
    Some(format!("{}{tags}", video.file_stem()?.to_str()?))
}

async fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if tokio::fs::rename(from, to).await.is_ok() {
        return Ok(());
    }
    copy_atomically(from, to).await
}

async fn copy_atomically(from: &Path, to: &Path) -> std::io::Result<()> {
    let partial = to.with_extension("part");
    tokio::fs::copy(from, &partial).await?;
    tokio::fs::rename(&partial, to).await
}

fn is_meaningful(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && !line.starts_with("at ") && !line.starts_with("---")
}

fn exit_message(exit: ExitStatus, errors: &[String]) -> String {
    with_errors(format!("N_m3u8DL-RE exited: {exit}"), errors)
}

fn with_errors(summary: String, errors: &[String]) -> String {
    if errors.is_empty() {
        summary
    } else {
        format!("{summary}\n{}", errors.join("\n"))
    }
}

fn find_binary(name: &str) -> PathBuf {
    let name = format!("{name}{EXE_SUFFIX}");
    bundled_bin_dir()
        .into_iter()
        .chain(os::bin_dirs())
        .map(|dir| dir.join(&name))
        .find(|p| os::is_executable(p))
        .unwrap_or_else(|| PathBuf::from(name))
}

fn bundled_bin_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.parent()
        .map(|contents| contents.join("Resources/bin"))
        .into_iter()
        .chain([dir.join("bin")])
        .find(|p| p.is_dir())
}

fn sanitize_filename(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let clean = if cfg!(windows) {
        without_trailing_dots(&clean)
    } else {
        &clean
    };
    if clean.trim_matches('.').is_empty() {
        "_".into()
    } else if cfg!(windows) && is_device_name(clean) {
        format!("_{clean}")
    } else {
        clean.to_owned()
    }
}

fn without_trailing_dots(name: &str) -> &str {
    name.trim_end_matches(['.', ' '])
}

fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    match stem.to_ascii_uppercase().as_bytes() {
        b"CON" | b"PRN" | b"AUX" | b"NUL" => true,
        [b'C', b'O', b'M', n] | [b'L', b'P', b'T', n] => (b'1'..=b'9').contains(n),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::scratch_dir;
    use crate::providers::MediaType;
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;

    #[test]
    fn movie_download_lives_in_its_own_folder() {
        let entry = MediaEntry {
            name: "Inception".into(),
            year: Some("2010".into()),
            ..Default::default()
        };
        let download = Download::new(&AppConfig::default(), &entry, None, None);
        assert!(
            download
                .file
                .ends_with("Medias/Movie/Inception (2010)/Inception (2010).mp4")
        );
        assert_eq!(download.entry, entry);
        assert_eq!((download.season, download.episode), (None, None));
        assert_eq!(download.status, Status::Queued);
    }

    #[test]
    fn episode_download_uses_name_template_and_season_folder() {
        let mut config = AppConfig::default();
        let show = MediaEntry {
            name: "Breaking/Bad".into(),
            ..Default::default()
        };
        let download = Download::new(
            &config,
            &show,
            Some(2),
            Some(&Episode::numbered(5, "Mandala")),
        );
        assert!(
            download
                .file
                .ends_with("Medias/Serie/Breaking_Bad/S02/Mandala S02E05/Mandala S02E05.mp4")
        );
        assert_eq!(download.season, Some(2));
        assert_eq!(download.episode, Some(Episode::numbered(5, "Mandala")));
        config.output.map_episode_name =
            "%(show_name) - %(episode_name) S%(season)E%(episode)".into();
        config.process.extension = "mkv".into();
        let lost = MediaEntry {
            name: "Lost".into(),
            ..Default::default()
        };
        let named = Download::new(
            &config,
            &lost,
            Some(1),
            Some(&Episode::numbered(3, "Tabula Rasa")),
        );
        assert!(
            named
                .file
                .ends_with("Lost - Tabula Rasa S01E03/Lost - Tabula Rasa S01E03.mkv")
        );
        let recap = Episode {
            part: Some(50),
            ..Episode::numbered(3, "")
        };
        let recap = Download::new(&config, &lost, Some(1), Some(&recap));
        assert!(
            recap
                .file
                .ends_with("Lost -  S01E03.5/Lost -  S01E03.5.mkv")
        );
    }

    #[test]
    fn restored_downloads_keep_saved_files_and_requeue_unfinished_ones() {
        let dir = scratch_dir("restored");
        let saved = Download {
            file: dir.join("saved.mp4"),
            ..Download::new(&AppConfig::default(), &MediaEntry::default(), None, None)
        };
        std::fs::write(&saved.file, "video").unwrap();
        let with = |status| Download {
            status,
            ..saved.clone()
        };
        assert_eq!(
            with(Status::Completed).restored(&dir),
            Some(with(Status::Completed))
        );
        for status in [Status::Queued, Status::Downloading(40), Status::Muxing] {
            assert_eq!(with(status).restored(&dir), Some(with(Status::Queued)));
        }
        let failed = with(Status::Failed("boom".into()));
        assert_eq!(failed.clone().restored(&dir), Some(failed));
        let deleted = Download {
            file: dir.join("deleted.mp4"),
            ..with(Status::Completed)
        };
        assert_eq!(deleted.clone().restored(&dir), None);
        let unmounted = dir.join("unmounted");
        assert_eq!(deleted.clone().restored(&unmounted), Some(deleted));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_work_folders_no_download_owns_are_orphans() {
        let root = scratch_dir("sweep");
        let (kept, orphan) = (Uuid::new_v4(), Uuid::new_v4());
        for dir in [kept.to_string(), orphan.to_string(), "other".into()] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        assert_eq!(orphans(&root, &[kept]), [root.join(orphan.to_string())]);
        assert_eq!(orphans(&root.join("missing"), &[]), Vec::<PathBuf>::new());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_queued_running_and_muxing_downloads_are_active() {
        for status in [Status::Queued, Status::Downloading(40), Status::Muxing] {
            assert!(status.is_active());
        }
        for status in [Status::Completed, Status::Failed("boom".into())] {
            assert!(!status.is_active());
        }
    }

    #[test]
    fn a_download_belongs_to_one_title_season_and_episode() {
        let show = MediaEntry {
            id: 7,
            name: "Lost".into(),
            ..Default::default()
        };
        let pilot = Episode::numbered(1, "Pilot");
        let download = Download::new(&AppConfig::default(), &show, Some(1), Some(&pilot));
        assert!(download.is_for(&show, Some(1), Some(&Episode::numbered(1, "Renamed"))));
        assert!(!download.is_for(&show, Some(2), Some(&pilot)));
        assert!(!download.is_for(&show, Some(1), Some(&Episode::numbered(2, "Tabula Rasa"))));
        assert!(!download.is_for(&show, None, None));
        let other = MediaEntry {
            id: 8,
            ..show.clone()
        };
        assert!(!download.is_for(&other, Some(1), Some(&pilot)));
    }

    #[test]
    fn the_latest_download_of_a_title_gives_its_status() {
        let dir = scratch_dir("status");
        let show = MediaEntry {
            id: 7,
            ..Default::default()
        };
        let pilot = Episode::numbered(1, "Pilot");
        let with = |status, file: &str| Download {
            status,
            file: dir.join(file),
            ..Download::new(&AppConfig::default(), &show, Some(1), Some(&pilot))
        };
        let failed = with(Status::Failed("boom".into()), "a.mp4");
        let retried = with(Status::Downloading(30), "a.mp4");
        assert_eq!(
            status(&[failed.clone(), retried], &show, Some(1), Some(&pilot)),
            Some(Status::Downloading(30))
        );
        assert_eq!(
            status(&[failed], &show, Some(1), Some(&pilot)),
            Some(Status::Failed("boom".into()))
        );
        assert_eq!(status(&[], &show, Some(1), Some(&pilot)), None);
        let done = with(Status::Completed, "done.mp4");
        assert_eq!(
            status(std::slice::from_ref(&done), &show, Some(1), Some(&pilot)),
            None
        );
        std::fs::write(&done.file, "video").unwrap();
        assert_eq!(
            status(&[done], &show, Some(1), Some(&pilot)),
            Some(Status::Completed)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn leftovers_are_the_work_dir_and_the_partial_file() {
        let dir = scratch_dir("leftovers");
        let (work, video) = (dir.join("work"), dir.join("Pilot.mp4"));
        std::fs::create_dir_all(work.join("tracks")).unwrap();
        std::fs::write(video.with_extension("part"), "half").unwrap();
        remove_leftovers(&work, &video).await;
        assert!(!work.exists());
        assert!(!video.with_extension("part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_download_is_found_after_its_episode_is_renamed() {
        let dir = scratch_dir("saved_file");
        let show = MediaEntry {
            id: 7,
            ..Default::default()
        };
        let pilot = Episode::numbered(1, "Pilot");
        let done = Download {
            status: Status::Completed,
            file: dir.join("Pilot S01E01.mp4"),
            ..Download::new(&AppConfig::default(), &show, Some(1), Some(&pilot))
        };
        std::fs::write(&done.file, "video").unwrap();
        let renamed = Episode::numbered(1, "The Pilot");
        assert_eq!(
            saved_file(std::slice::from_ref(&done), &show, Some(1), Some(&renamed)),
            Some(done.file.clone())
        );
        let running = Download {
            status: Status::Downloading(10),
            ..done.clone()
        };
        assert_eq!(saved_file(&[running], &show, Some(1), Some(&pilot)), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn downloads_saved_by_older_versions_still_load() {
        let download = Download::new(&AppConfig::default(), &MediaEntry::default(), None, None);
        let mut json = serde_json::to_value(&download).unwrap();
        let fields = json.as_object_mut().unwrap();
        fields.remove("size");
        fields.insert("title".into(), "Inception (2010)".into());
        let loaded: Download = serde_json::from_value(json).unwrap();
        assert_eq!(loaded, download);
    }

    #[test]
    fn download_round_trips_through_json() {
        let show = MediaEntry {
            name: "Lost".into(),
            ..Default::default()
        };
        let download = Download {
            status: Status::Downloading(40),
            ..Download::new(
                &AppConfig::default(),
                &show,
                Some(1),
                Some(&Episode::numbered(2, "Pilot")),
            )
        };
        let json = serde_json::to_string(&download).unwrap();
        assert_eq!(serde_json::from_str::<Download>(&json).unwrap(), download);
    }

    #[test]
    fn local_file_finds_downloads_in_the_new_and_the_old_layout() {
        let root = scratch_dir("local_file");
        let mut config = AppConfig::default();
        config.output.root_path = root.to_string_lossy().into_owned();
        let show = MediaEntry {
            name: "Lost".into(),
            year: Some("2004".into()),
            ..Default::default()
        };
        let pilot = Episode::numbered(1, "Pilot");
        assert_eq!(local_file(&config, &[], &show, Some(1), Some(&pilot)), None);
        let [file, named, legacy] =
            <[PathBuf; 3]>::try_from(targets(&config, &show, Some(1), Some(&pilot))).unwrap();
        assert!(file.starts_with(config.serie_dir().join("Lost (2004)")));
        assert!(named.starts_with(config.serie_dir().join("Lost")));
        assert_eq!(legacy.parent(), named.parent().and_then(Path::parent));
        for path in [&legacy, &named, &file] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "video").unwrap();
            assert_eq!(
                local_file(&config, &[], &show, Some(1), Some(&pilot)).as_ref(),
                Some(path)
            );
        }
        let remake = MediaEntry {
            year: Some("2025".into()),
            ..show.clone()
        };
        std::fs::remove_file(&named).unwrap();
        std::fs::remove_file(&legacy).unwrap();
        assert_eq!(
            local_file(&config, &[], &remake, Some(1), Some(&pilot)),
            None
        );
        assert_eq!(local_file(&config, &[], &show, None, None), None);
        let twin = Episode {
            id: 99,
            ..pilot.clone()
        };
        let owned = [Download {
            file: file.clone(),
            ..Download::new(&config, &show, Some(1), Some(&pilot))
        }];
        assert_eq!(
            local_file(&config, &owned, &show, Some(1), Some(&twin)),
            None
        );
        assert_eq!(
            local_file(&config, &owned, &show, Some(1), Some(&pilot)),
            Some(file)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_episodes_with_one_label_get_folders_of_their_own() {
        let config = AppConfig::default();
        let show = MediaEntry {
            name: "Lost".into(),
            ..Default::default()
        };
        let pilot = Episode::numbered(1, "");
        let twin = Episode {
            id: 99,
            ..pilot.clone()
        };
        let first = Download::new(&config, &show, Some(1), Some(&pilot));
        let second = Download::new(&config, &show, Some(1), Some(&twin));
        assert_eq!(second.file, first.file);
        let second = second.apart_from(std::slice::from_ref(&first));
        assert_ne!(second.file.parent(), first.file.parent());
        assert_eq!(second.file.file_name(), first.file.file_name());
        assert_eq!(first.clone().apart_from(&[]).file, first.file);
    }

    #[test]
    fn sanitize_replaces_reserved_and_control_chars() {
        assert_eq!(
            sanitize_filename("a/b\\c:d*e?f\"g<h>i|j"),
            "a_b_c_d_e_f_g_h_i_j"
        );
        assert_eq!(sanitize_filename("line\nbreak\0"), "line_break_");
        assert_eq!(sanitize_filename("café 日本語"), "café 日本語");
    }

    #[test]
    fn windows_device_names_are_recognised_with_any_extension() {
        for name in ["con", "Aux.Vol 1", "NUL ", "COM1", "lpt9.mkv"] {
            assert!(is_device_name(name), "{name}");
        }
        for name in ["Con Air", "console", "COM0", "LPT10", "_CON"] {
            assert!(!is_device_name(name), "{name}");
        }
    }

    #[test]
    fn names_lose_what_windows_would_drop_from_a_folder() {
        assert_eq!(without_trailing_dots("E adesso..."), "E adesso");
        assert_eq!(without_trailing_dots("Foo. . "), "Foo");
        assert_eq!(without_trailing_dots("Dr. House"), "Dr. House");
    }

    #[test]
    fn sanitize_never_yields_a_traversal_name() {
        assert_eq!(sanitize_filename(".."), "_");
        assert_eq!(sanitize_filename("."), "_");
        assert_eq!(sanitize_filename(""), "_");
        assert_eq!(sanitize_filename("..a"), "..a");
    }

    #[test]
    fn find_binary_falls_back_to_bare_name() {
        assert_eq!(
            find_binary("not_a_real_binary_xyz"),
            PathBuf::from(format!("not_a_real_binary_xyz{EXE_SUFFIX}"))
        );
    }

    #[test]
    fn work_dir_is_unique_and_outside_output_tree() {
        let id = Uuid::new_v4();
        let dir = work_dir(id);
        assert!(dir.ends_with(format!("StreamVault/{id}")));
        assert!(!dir.starts_with(AppConfig::default().movie_dir()));
        assert_ne!(dir, work_dir(Uuid::new_v4()));
    }

    #[test]
    fn exit_message_appends_collected_errors() {
        let exit = ExitStatus::from_raw(256);
        assert_eq!(
            exit_message(exit, &["boom".into(), "l2".into()]),
            format!("N_m3u8DL-RE exited: {exit}\nboom\nl2")
        );
        assert_eq!(
            exit_message(exit, &[]),
            format!("N_m3u8DL-RE exited: {exit}")
        );
    }

    fn stream() -> StreamUrl {
        StreamUrl {
            url: "https://cdn.example/master.m3u8".into(),
            headers: Vec::new(),
        }
    }

    #[tokio::test]
    async fn an_address_the_downloader_would_read_as_an_option_is_refused() {
        let dir = scratch_dir("option_address");
        let config = AppConfig::default();
        let download = Download::new(&config, &MediaEntry::default(), None, None);
        let stream = StreamUrl {
            url: "--save-dir=/x".into(),
            headers: Vec::new(),
        };
        assert_eq!(
            fetch(&config, &download, &stream, &dir, &mut |_| {}).await,
            Err("Not a stream address: --save-dir=/x".into())
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn downloader_args(config: &AppConfig, pass: Pass) -> String {
        let tracks = Path::new("tracks");
        arguments(&downloader(config, &stream(), tracks, tracks, tracks, pass))
    }

    fn arguments(command: &Command) -> String {
        command
            .as_std()
            .get_args()
            .map(OsStr::to_string_lossy)
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[tokio::test]
    async fn tracks_left_out_of_the_merge_are_never_downloaded() {
        let mut config = AppConfig::default();
        assert!(!downloader_args(&config, Pass::Media).contains("--drop-audio"));
        config.process.merge_audio = false;
        config.process.merge_subtitle = false;
        assert!(downloader_args(&config, Pass::Media).contains("--drop-audio all"));
        let dir = Path::new("tracks");
        assert!(
            download_subtitles(&config, &stream(), dir, dir, dir)
                .await
                .is_none()
        );
    }

    #[test]
    fn subtitles_download_apart_so_the_progress_shows_video_and_audio() {
        let mut config = AppConfig::default();
        config.download.select_subtitle = "lang=ita".into();
        let media = downloader_args(&config, Pass::Media);
        assert!(media.contains("--select-video best --select-audio all"));
        assert!(!media.contains("--select-subtitle"));
        let subtitles = downloader_args(&config, Pass::Subtitles);
        assert!(subtitles.contains("--select-subtitle lang=ita"));
        assert!(!subtitles.contains("--select-video") && !subtitles.contains("--select-audio"));
    }

    #[test]
    fn ffmpeg_is_named_only_when_it_was_found_on_disk() {
        let config = AppConfig::default();
        let tracks = Path::new("tracks");
        let args = |ffmpeg: &str| {
            arguments(&downloader(
                &config,
                &stream(),
                tracks,
                tracks,
                Path::new(ffmpeg),
                Pass::Media,
            ))
        };
        assert!(!args("ffmpeg").contains("--ffmpeg-binary-path"));
        let bundled = std::env::temp_dir().join("ffmpeg");
        assert!(args(&bundled.to_string_lossy()).contains("--ffmpeg-binary-path"));
    }

    #[test]
    fn every_downloaded_track_is_merged_with_its_video_and_audio() {
        let media = [PathBuf::from("video.ts"), PathBuf::from("audio.m4a")];
        let command = muxer(Path::new("ffmpeg"), Path::new("out.mp4"), &media);
        assert_eq!(
            arguments(&command),
            "-y -i video.ts -i audio.m4a -map 0:v? -map 0:a? -map 1:v? -map 1:a? -c:v copy -c:a copy out.mp4"
        );
    }

    #[test]
    fn both_runs_keep_the_meta_json_that_holds_their_shared_temp_folder() {
        let config = AppConfig::default();
        for pass in [Pass::Media, Pass::Subtitles] {
            assert!(!downloader_args(&config, pass).contains("--write-meta-json"));
        }
    }

    #[test]
    fn progress_reads_segment_counts_from_downloader_lines() {
        let mut progress = Progress::default();
        assert_eq!(
            progress.update("23:52:29 INFO : Start downloading..."),
            None
        );
        assert_eq!(
            progress.update("Vid Kbps ━━━━━━━━━━ 19/40 47.50% 725.94KB/3.15MB 725.94KBps 00:00:00"),
            Some(47)
        );
        assert_eq!(
            progress.update("Vid Kbps ━━━━━━━━━━ 19/40 47.50% 1.52MB/3.20MB 830.95KBps 00:00:00"),
            None
        );
        assert_eq!(
            progress.update(
                "Vid Kbps ━━━━━━━━━━ 40/40 100.00% 2.68MB - 00:00:00   23:52:32 INFO : Done"
            ),
            Some(100)
        );
    }

    #[test]
    fn only_the_downloader_saying_done_finishes_a_download() {
        let healthy =
            "Aud ita ━━━ 4/4 100.00%57.65KB - 00:00:0023:57:33.275 INFO : Done\x1b[?12l\x1b[?25h";
        let failed = "Aud ita ━━━ 3/4 75.00% 38.74KB/51.65KB38.74KBps00:00:0023:57:34.326 ERROR: Failed\x1b[?12l\x1b[?25h";
        for size in [1, 7, healthy.len()] {
            let mut progress = Progress::default();
            for chunk in healthy.as_bytes().chunks(size) {
                progress.update(chunk);
            }
            assert!(progress.finished(), "chunks of {size} bytes");
        }
        let mut progress = Progress::default();
        progress.update(failed);
        assert!(!progress.finished());
        assert_eq!(progress.errors, ["Failed"]);
    }

    #[test]
    fn the_downloaders_own_errors_are_kept_once_and_whole() {
        let log = "12:00:01.000 ERROR: Response status code does not indicate success: 403 (Forbidden).\r\nAud ita 3/4 75.00%\r\n12:00:02.000 ERROR: Response status code does not indicate success: 403 (Forbidden).\r\n";
        for size in [1, 9, log.len()] {
            let mut progress = Progress::default();
            for chunk in log.as_bytes().chunks(size) {
                progress.update(chunk);
            }
            assert_eq!(
                progress.errors,
                ["Response status code does not indicate success: 403 (Forbidden)."],
                "chunks of {size} bytes"
            );
        }
    }

    #[test]
    fn progress_does_not_depend_on_bar_glyphs() {
        let mut progress = Progress::default();
        assert_eq!(
            progress.update("Vid 1080p | 4 Mbps ----- 12/48 25.00% 1MB/4MB"),
            Some(25)
        );
        assert_eq!(progress.update("Vid 1080p | 4 Mbps 24/48 50.00%"), Some(50));
        assert_eq!(progress.update("INFO : Vid | 48 Segments | 2/3 done"), None);
    }

    #[test]
    fn progress_accepts_localized_percentages() {
        let mut progress = Progress::default();
        assert_eq!(progress.update("Vid ━━━ 12/48 25,00 % 1MB/4MB"), Some(25));
        assert_eq!(progress.update("Vid ━━━ 36/48 75,00% 3MB/4MB"), Some(75));
    }

    #[test]
    fn progress_skips_the_initial_zero() {
        let mut progress = Progress::default();
        assert_eq!(progress.update("Vid ━━━ 0/40 0.00%"), None);
        assert_eq!(progress.update("Vid ━━━ 4/40 10.00%"), Some(10));
    }

    #[test]
    fn progress_aggregates_all_streams() {
        let mut progress = Progress::default();
        assert_eq!(progress.update("Vid 1080p ━━━ 50/100 50.00%"), Some(50));
        assert_eq!(progress.update("Aud ita ━━━ 0/100 0.00%"), Some(25));
        assert_eq!(progress.update("Aud ita ━━━ 100/100 100.00%"), Some(75));
    }

    #[test]
    fn progress_reads_rows_glued_together_in_any_chunks() {
        let output = "19:10:04.813 INFO : Start downloading...Vid 1280x720 | 2150 Kbps | avc1.640028\
            Vid 1280x720 | 2150 Kbps ━━━━━━━━━━ 0/104 0.00% -0.00Bps --:--:--\
            Aud Italian | ita        ━━━━━━━━━━ 0/104 0.00% -0.00Bps --:--:--\
            19:10:05.184 WARN : Reading media info...\
            Vid 1280x720 | 2150 Kbps ━━━━━━━━━━  12/104 11.54% 2.28MB/19.72MB2.28MBps00:00:08\
            Aud Italian | ita        ━━━━━━━━━━104/104 100.00%8.42MB    -     00:00:00";
        for size in [1, 7, output.len()] {
            let mut progress = Progress::default();
            let reported = output
                .as_bytes()
                .chunks(size)
                .filter_map(|chunk| progress.update(chunk));
            assert_eq!(reported.last(), Some(55), "chunks of {size} bytes");
        }
    }

    #[test]
    fn progress_holds_back_at_most_one_row() {
        let mut progress = Progress::default();
        assert_eq!(
            progress.update(format!("Vid {}", "x".repeat(MAX_ROW * 2))),
            None
        );
        assert!(progress.pending.len() <= MAX_ROW);
        assert_eq!(progress.update("Vid ━━━ 4/40 10.00%"), Some(10));
    }

    #[tokio::test]
    async fn each_line_splits_on_any_newline_and_survives_invalid_utf8() {
        let mut lines = Vec::new();
        let source: &[u8] = b"a\rb\nc\xff\nd";
        each_line(Some(source), |line| lines.push(line.to_owned())).await;
        lines.retain(|line| !line.is_empty());
        assert_eq!(lines, ["a", "b", "c\u{fffd}", "d"]);
    }

    #[tokio::test]
    async fn each_chunk_hands_over_the_output_unchanged() {
        let mut output = Vec::new();
        let source: &[u8] = b"a\rb\nc\xff";
        each_chunk(Some(source), |chunk| output.extend_from_slice(chunk)).await;
        assert_eq!(output, source);
    }

    #[test]
    fn subtitles_are_the_video_sidecars_in_source_order() {
        let dir = scratch_dir("subtitles");
        let video = dir.join("Dr. House S01E01.mp4");
        let sidecar = |language: &str, id: &str| {
            let name = SAVE_PATTERN
                .replace("<SaveName>", "Dr. House S01E01")
                .replace("<Language>", language)
                .replace("<Id>", id)
                .replace("..", ".");
            dir.join(format!("{name}.vtt"))
        };
        let assets = subtitle_dir(&video);
        std::fs::create_dir_all(&assets).unwrap();
        for file in [
            assets.join("Dr. House S01E01.eng.1.vtt"),
            sidecar("ita", "11"),
            sidecar("forced-ita", "10"),
            sidecar("", "2"),
            sidecar("ita", "x"),
            dir.join("Dr. House S01E01.5.ita.3.vtt"),
            dir.join("Other.ita.1.vtt"),
            dir.join("Dr. House S01E01.ita.3.srt"),
        ] {
            std::fs::write(file, "WEBVTT").unwrap();
        }
        let found: Vec<_> = subtitles(&video)
            .into_iter()
            .map(|s| (s.file, s.language))
            .collect();
        assert_eq!(
            found,
            [
                (assets.join("Dr. House S01E01.eng.1.vtt"), "eng".into()),
                (sidecar("", "2"), String::new()),
                (sidecar("forced-ita", "10"), "forced-ita".into()),
                (sidecar("ita", "11"), "ita".into()),
            ]
        );
        assert_eq!(subtitles(&dir.join("missing/a.mp4")), []);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn save_subtitles_replaces_previous_sidecars() {
        let dir = scratch_dir("save_subtitles");
        let (work, out) = (dir.join("work"), dir.join("out"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let video = out.join("Ep.mp4");
        std::fs::write(out.join("Ep.fre.4.vtt"), "old").unwrap();
        std::fs::write(work.join("track.ita.3.vtt"), "new").unwrap();
        save_subtitles(&[work.join("track.ita.3.vtt")], &video)
            .await
            .unwrap();
        assert_eq!(
            subtitles(&video),
            [Subtitle {
                file: out.join("assets/subtitles/Ep.ita.3.vtt"),
                language: "ita".into()
            }]
        );
        assert_eq!(
            std::fs::read_to_string(out.join("assets/subtitles/Ep.ita.3.vtt")).unwrap(),
            "new"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn subtitles_stay_with_a_video_whatever_its_name() {
        let dir = scratch_dir("subtitle_names");
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        for name in ["Il ritorno... S01E03", "A__B", "_Weird Al_ (2022)"] {
            let video = dir.join(format!("{name}.mp4"));
            std::fs::write(work.join("track.ita.3.vtt"), "new").unwrap();
            save_subtitles(&[work.join("track.ita.3.vtt")], &video)
                .await
                .unwrap();
            assert_eq!(subtitles(&video).len(), 1, "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn library(name: &str) -> (PathBuf, AppConfig) {
        let root = scratch_dir(name);
        let mut config = AppConfig::default();
        config.output.root_path = root.to_string_lossy().into_owned();
        (root, config)
    }

    #[tokio::test]
    async fn delete_removes_the_video_and_only_its_subtitles() {
        let (root, config) = library("delete");
        let season = config.serie_dir().join("Lost/S01");
        std::fs::create_dir_all(&season).unwrap();
        for file in [
            "Ep.mp4",
            "Ep.ita.3.vtt",
            "Ep.forced-ita.2.vtt",
            "Other.mp4",
            "Other.ita.1.vtt",
        ] {
            std::fs::write(season.join(file), "x").unwrap();
        }
        delete(&config, &season.join("Ep.mp4")).await.unwrap();
        let mut left: Vec<_> = std::fs::read_dir(&season)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["Other.ita.1.vtt", "Other.mp4"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn delete_of_a_missing_video_removes_what_is_left_of_it() {
        let (root, config) = library("delete_missing");
        let season = config.serie_dir().join("Lost/S01");
        std::fs::create_dir_all(&season).unwrap();
        std::fs::write(season.join("Ep.ita.3.vtt"), "x").unwrap();
        delete(&config, &season.join("Ep.mp4")).await.unwrap();
        assert!(!config.serie_dir().join("Lost").exists() && config.serie_dir().exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_deleted_episode_or_movie_takes_its_folders_with_it() {
        let (root, config) = library("delete_folders");
        let show = MediaEntry {
            name: "Lost".into(),
            ..Default::default()
        };
        let movie = MediaEntry {
            name: "Inception".into(),
            year: Some("2010".into()),
            media_type: MediaType::Movie,
            ..Default::default()
        };
        let pilot = Episode::numbered(1, "Pilot");
        let videos = [
            target(&config, &show, Some(1), Some(&pilot)),
            target(&config, &movie, None, None),
        ];
        for video in &videos {
            let subtitles = subtitle_dir(video);
            std::fs::create_dir_all(&subtitles).unwrap();
            std::fs::write(video, "x").unwrap();
            std::fs::write(subtitles.join(".DS_Store"), "x").unwrap();
            std::fs::write(video.with_file_name(".DS_Store"), "x").unwrap();
            let name = video.file_stem().unwrap().to_string_lossy();
            std::fs::write(subtitles.join(format!("{name}.ita.3.vtt")), "x").unwrap();
        }
        std::fs::write(config.serie_dir().join("Lost/S01/Thumbs.db"), "x").unwrap();
        for video in &videos {
            delete(&config, video).await.unwrap();
        }
        assert_eq!(std::fs::read_dir(config.serie_dir()).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(config.movie_dir()).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn is_meaningful_skips_stack_frames_and_rules() {
        assert!(is_meaningful("boom"));
        assert!(!is_meaningful("   at Foo.Bar()"));
        assert!(!is_meaningful("---"));
        assert!(!is_meaningful("  "));
    }

    #[tokio::test]
    async fn scan_tracks_orders_media_by_size_and_filters_subtitles() {
        let dir = scratch_dir("scan_tracks");
        std::fs::create_dir_all(dir.join("tmp")).unwrap();
        std::fs::write(dir.join("small.ts"), [0u8; 1]).unwrap();
        std::fs::write(dir.join("large.ts"), [0u8; 8]).unwrap();
        std::fs::write(dir.join("video.mp4"), [0u8; 6]).unwrap();
        std::fs::write(dir.join("audio.m4a"), [0u8; 4]).unwrap();
        std::fs::write(dir.join("it.vtt"), "WEBVTT").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let (media, subtitles) = scan_tracks(&dir).await;
        assert_eq!(
            media,
            [
                dir.join("large.ts"),
                dir.join("video.mp4"),
                dir.join("audio.m4a"),
                dir.join("small.ts")
            ]
        );
        assert_eq!(subtitles, [dir.join("it.vtt")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn reset_dir_leaves_an_empty_dir() {
        let dir = scratch_dir("reset_dir");
        let tracks = dir.join("tracks");
        reset_dir(&tracks).await.unwrap();
        std::fs::write(tracks.join("Ep.0.ts"), "stale").unwrap();
        reset_dir(&tracks).await.unwrap();
        assert_eq!(std::fs::read_dir(&tracks).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn scan_tracks_on_missing_dir_is_empty() {
        let (media, subtitles) = scan_tracks(Path::new("/nonexistent/sv")).await;
        assert!(media.is_empty() && subtitles.is_empty());
    }

    #[tokio::test]
    async fn move_file_delivers_content() {
        let dir = scratch_dir("move_file");
        let (from, to) = (dir.join("work/a.mp4"), dir.join("out/a.mp4"));
        std::fs::create_dir_all(from.parent().unwrap()).unwrap();
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(&from, "video").unwrap();
        move_file(&from, &to).await.unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "video");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn copy_atomically_never_exposes_a_partial_file() {
        let dir = scratch_dir("copy_atomically");
        let (from, to) = (dir.join("work.mp4"), dir.join("out/final.mp4"));
        let partial = to.with_extension("part");
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(&from, "video").unwrap();
        assert!(copy_atomically(&from, &to).await.is_err());
        assert!(!to.exists());
        std::fs::remove_dir(&partial).unwrap();
        copy_atomically(&from, &to).await.unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "video");
        assert!(!partial.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn mux_without_media_fails() {
        let err = mux(Path::new("ffmpeg"), Path::new("/tmp/out.mp4"), &[])
            .await
            .unwrap_err();
        assert_eq!(err, "No media files found after download");
    }
}
