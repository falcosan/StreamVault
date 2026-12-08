mod desktop;
mod tv;

use crate::release::RELEASES;
use rsa::sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::env::consts::EXE_SUFFIX;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::future::Future;
use std::io::{BufRead, ErrorKind, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const TAR: &str = if cfg!(windows) { "tar" } else { "/usr/bin/tar" };
const LOG_TAIL: usize = 20;
const POLL: Duration = Duration::from_secs(3);
const ATTEMPTS: usize = 3;
const STALLED: Duration = Duration::from_secs(60);

pub async fn main() -> ExitCode {
    let deploy = async {
        match std::env::args().nth(1).as_deref() {
            Some("desktop") => desktop::deploy().await,
            Some("tv") => tv::deploy().await,
            _ => Err("Usage: install desktop|tv".to_owned()),
        }
    };
    let result = tokio::select! {
        biased;
        result = deploy => result,
        () = stopped() => Err("Stopped.".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("\n  {error}");
            ExitCode::FAILURE
        }
    }
}

fn say(message: impl std::fmt::Display) {
    println!("  {message}");
}

async fn ask(question: &str) -> Option<String> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return None;
    }
    print!("  {question} ");
    std::io::stdout().flush().ok()?;
    let (answered, answer) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let read = stdin.lock().read_line(&mut line).is_ok_and(|read| read > 0);
        let _ = answered.send(read.then(|| line.trim().to_owned()));
    });
    answer.await.ok().flatten()
}

async fn wait_until<T, F: Future<Output = Option<T>>>(
    message: &str,
    mut ready: impl FnMut() -> F,
) -> T {
    if let Some(value) = ready().await {
        return value;
    }
    say(message);
    loop {
        tokio::time::sleep(POLL).await;
        if let Some(value) = ready().await {
            return value;
        }
    }
}

fn binary(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{EXE_SUFFIX}"))
}

async fn attempt(command: &mut Command) -> bool {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|status| status.success())
}

fn tidy(program: &Path, args: &[&str]) {
    let done = std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !done {
        eprintln!("  Cleanup failed: {} {}", program.display(), args.join(" "));
    }
}

#[cfg(unix)]
async fn stopped() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut interrupt), Ok(mut hangup), Ok(mut terminate)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::hangup()),
        signal(SignalKind::terminate()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = hangup.recv() => {}
        _ = terminate.recv() => {}
    }
}

#[cfg(windows)]
async fn stopped() {
    use tokio::signal::windows::{ctrl_c, ctrl_close};
    let (Ok(mut interrupt), Ok(mut close)) = (ctrl_c(), ctrl_close()) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = close.recv() => {}
    }
}

fn remove(path: &Path) {
    let removed = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    if let Err(e) = removed
        && e.kind() != ErrorKind::NotFound
    {
        eprintln!("  Cannot remove {}: {e}", path.display());
    }
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|text| text.replace("\r\n", "\n"))
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))
}

fn write(path: &Path, contents: impl AsRef<[u8]>) -> Result<(), String> {
    parent(path)?;
    fs::write(path, contents).map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    parent(to)?;
    fs::copy(from, to)
        .map(drop)
        .map_err(|e| format!("Cannot copy {} to {}: {e}", from.display(), to.display()))
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    let entries = fs::read_dir(from).map_err(|e| format!("Cannot read {}: {e}", from.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        let target = to.join(path.file_name().unwrap_or_default());
        if path.is_dir() {
            copy_dir(&path, &target)?;
        } else {
            copy(&path, &target)?;
        }
    }
    Ok(())
}

fn find(dir: &Path, matches: &impl Fn(&str) -> bool) -> Option<PathBuf> {
    fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            find(&path, matches)
        } else {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(matches)
                .then_some(path)
        }
    })
}

fn parent(path: &Path) -> Result<(), String> {
    path.parent().map_or(Ok(()), create)
}

fn create(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))
}

fn replace_dir(dir: &Path, fill: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let staged = dir.with_extension("new");
    let old = dir.with_added_extension(format!("old{}", std::process::id()));
    let rename = |from: &Path, to: &Path| {
        fs::rename(from, to)
            .map_err(|e| format!("Cannot move {} to {}: {e}", from.display(), to.display()))
    };
    remove(&staged);
    fill(&staged).inspect_err(|_| remove(&staged))?;
    remove_old(dir);
    if dir.exists() {
        rename(dir, &old).inspect_err(|_| remove(&staged))?;
    }
    if let Err(error) = rename(&staged, dir) {
        remove(&staged);
        if old.exists() {
            rename(&old, dir)?;
        }
        return Err(error);
    }
    remove(&old);
    Ok(())
}

fn remove_old(dir: &Path) {
    let old = dir.with_added_extension("old");
    let (Some(parent), Some(old)) = (dir.parent(), old.file_name()) else {
        return;
    };
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        if entry
            .file_name()
            .as_encoded_bytes()
            .strip_prefix(old.as_encoded_bytes())
            .is_some_and(|id| id.iter().all(u8::is_ascii_digit))
        {
            remove(&entry.path());
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn secret() -> Result<String, String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(hex(&bytes))
}

fn sha256(file: &Path) -> Result<String, String> {
    let mut reader =
        File::open(file).map_err(|e| format!("Cannot read {}: {e}", file.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|e| format!("Cannot read {}: {e}", file.display()))?;
        if read == 0 {
            return Ok(hex(&hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

fn target_directory(metadata: &str) -> Option<PathBuf> {
    let metadata: serde_json::Value = serde_json::from_str(metadata).ok()?;
    metadata["target_directory"].as_str().map(PathBuf::from)
}

fn describe(command: &Command) -> String {
    let command = command.as_std();
    let program = Path::new(command.get_program());
    let name = program.file_name().unwrap_or(program.as_os_str());
    let action = command.get_args().next().unwrap_or_default();
    format!("{} {}", name.to_string_lossy(), action.to_string_lossy())
}

fn asset(name: &str) -> String {
    format!("{RELEASES}/download/v{VERSION}/{name}")
}

struct Session {
    source: Option<PathBuf>,
    out: PathBuf,
    scratch: PathBuf,
    http: reqwest::Client,
    lan: reqwest::Client,
    log: PathBuf,
    cleanup: RefCell<Vec<Box<dyn FnOnce()>>>,
    _running: File,
}

impl Session {
    fn new(device: &str) -> Result<Self, String> {
        let running = only_one(&std::env::temp_dir().join(format!("streamvault-{device}.lock")))?;
        let source = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
        let scratch = std::env::temp_dir().join(format!("streamvault-{device}"));
        let out = source.as_ref().map_or_else(
            || scratch.join("out"),
            |root| root.join("target").join(device),
        );
        let log = std::env::temp_dir().join(format!("streamvault-{device}.log"));
        remove(&out);
        remove(&scratch);
        create(&scratch)?;
        File::create(&log).map_err(|e| format!("Cannot write {}: {e}", log.display()))?;
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(STALLED)
            .build()
            .map_err(|e| e.to_string())?;
        let lan = reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            log,
            source,
            out,
            scratch,
            http,
            lan,
            cleanup: RefCell::default(),
            _running: running,
        })
    }

    fn on_exit(&self, undo: impl FnOnce() + 'static) {
        self.cleanup.borrow_mut().push(Box::new(undo));
    }

    async fn run(&self, command: &mut Command) -> Result<(), String> {
        let log = self.log_file()?;
        let output = log.try_clone().map_err(|e| e.to_string())?;
        let status = command
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(log)
            .status()
            .await
            .map_err(|e| format!("Cannot run {}: {e}", describe(command)))?;
        self.check(command, status.success())
    }

    async fn feed(&self, command: &mut Command, input: &str) -> Result<String, String> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(self.log_file()?)
            .spawn()
            .map_err(|e| format!("Cannot run {}: {e}", describe(command)))?;
        if let Some(mut stdin) = child.stdin.take()
            && let Err(e) = stdin.write_all(input.as_bytes()).await
            && e.kind() != ErrorKind::BrokenPipe
        {
            return Err(format!("Cannot answer {}: {e}", describe(command)));
        }
        let output = child.wait_with_output().await.map_err(|e| e.to_string())?;
        let stdout = String::from_utf8_lossy(&output.stdout).replace('\r', "");
        self.append(&stdout)?;
        self.check(command, output.status.success())
            .map(|()| stdout)
    }

    async fn download(&self, url: &str, name: &str) -> Result<PathBuf, String> {
        let path = self.scratch.join(name);
        let mut failure = String::new();
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(POLL).await;
            }
            match self.fetch(url, &path).await {
                Ok(()) => return Ok(path),
                Err(e) => failure = e,
            }
        }
        Err(format!("Cannot download {url}: {failure}"))
    }

    async fn download_pinned(
        &self,
        url: &str,
        name: &str,
        pinned: &str,
    ) -> Result<PathBuf, String> {
        let file = self.download(url, name).await?;
        if sha256(&file)? != pinned {
            return Err(format!(
                "{url} is not the file this installer was built for."
            ));
        }
        Ok(file)
    }

    async fn fetch(&self, url: &str, path: &Path) -> Result<(), String> {
        parent(path)?;
        let mut response = self
            .http
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| e.to_string())?;
        let mut file = tokio::fs::File::create(path)
            .await
            .map_err(|e| e.to_string())?;
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        file.flush().await.map_err(|e| e.to_string())
    }

    async fn target_dir(&self, root: &Path) -> Result<PathBuf, String> {
        let metadata = self
            .feed(
                Command::new("cargo")
                    .args(["metadata", "--format-version", "1", "--no-deps"])
                    .current_dir(root),
                "",
            )
            .await?;
        target_directory(&metadata)
            .ok_or_else(|| "cargo metadata named no target directory.".to_owned())
    }

    async fn unpack(&self, archive: &Path, dir: &Path, members: &[&str]) -> Result<(), String> {
        create(dir)?;
        self.run(
            Command::new(TAR)
                .arg("-xf")
                .arg(archive)
                .arg("-C")
                .arg(dir)
                .args(members),
        )
        .await
    }

    fn log_file(&self) -> Result<File, String> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
            .map_err(|e| format!("Cannot write {}: {e}", self.log.display()))
    }

    fn append(&self, text: &str) -> Result<(), String> {
        self.log_file()?
            .write_all(text.as_bytes())
            .map_err(|e| e.to_string())
    }

    fn check(&self, command: &Command, success: bool) -> Result<(), String> {
        if success {
            return Ok(());
        }
        let log = fs::read(&self.log).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        let lines: Vec<&str> = log.lines().collect();
        Err(format!(
            "{}\n\n  Failed: {} (log: {})",
            lines[lines.len().saturating_sub(LOG_TAIL)..].join("\n"),
            describe(command),
            self.log.display()
        ))
    }
}

fn only_one(path: &Path) -> Result<File, String> {
    let lock = File::create(path).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => {
            say("Another StreamVault installer is running: waiting for it to finish…");
            lock.lock()
                .map(|()| lock)
                .map_err(|e| format!("Cannot lock {}: {e}", path.display()))
        }
        Err(TryLockError::Error(e)) => Err(format!("Cannot lock {}: {e}", path.display())),
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for undo in self.cleanup.take().into_iter().rev() {
            undo();
        }
        remove(&self.scratch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::scratch_dir;
    use std::rc::Rc;

    #[test]
    fn a_file_is_removed_like_a_folder() {
        let dir = scratch_dir("deploy_remove");
        write(&dir.join("app.exe.old"), "old").unwrap();
        remove(&dir.join("app.exe.old"));
        assert!(!dir.join("app.exe.old").exists());
        remove(&dir);
        assert!(!dir.exists());
    }

    #[test]
    fn files_are_found_anywhere_under_a_directory() {
        let dir = scratch_dir("deploy_find");
        write(&dir.join("ffmpeg-8/LICENSE"), "").unwrap();
        write(&dir.join("ffmpeg-8/bin/ffmpeg"), "").unwrap();
        let found = find(&dir, &|name| name == "ffmpeg");
        assert_eq!(found, Some(dir.join("ffmpeg-8/bin/ffmpeg")));
        assert_eq!(find(&dir, &|name| name == "missing"), None);
        remove(&dir);
    }

    #[test]
    fn directories_copy_with_their_contents() {
        let dir = scratch_dir("deploy_copy");
        write(&dir.join("from/assets/app.js"), "js").unwrap();
        write(&dir.join("from/index.html"), "html").unwrap();
        copy_dir(&dir.join("from"), &dir.join("to")).unwrap();
        assert_eq!(read(&dir.join("to/assets/app.js")).unwrap(), "js");
        assert_eq!(read(&dir.join("to/index.html")).unwrap(), "html");
        remove(&dir);
    }

    #[test]
    fn a_second_installer_waits_for_the_first_and_makes_only_what_it_uses() {
        let first = Session::new("deploy_lock").unwrap();
        assert!(first.scratch.is_dir() && !first.out.exists());
        let (started, done) = std::sync::mpsc::channel();
        let second = std::thread::spawn(move || {
            let session = Session::new("deploy_lock").unwrap();
            started.send(()).unwrap();
            session.log.clone()
        });
        assert!(done.recv_timeout(Duration::from_millis(300)).is_err());
        drop(first);
        done.recv_timeout(Duration::from_secs(10)).unwrap();
        remove(&second.join().unwrap());
    }

    #[test]
    fn a_log_with_foreign_bytes_still_shows_its_tail() {
        let session = Session::new("deploy_log").unwrap();
        fs::write(&session.log, b"caf\xe9 stopped\n").unwrap();
        let failure = session.check(&Command::new("tool"), false).unwrap_err();
        assert!(failure.contains("stopped"), "{failure}");
        remove(&session.out);
        remove(&session.log);
    }

    #[test]
    fn cleanup_runs_newest_first_while_the_scratch_folder_is_still_there() {
        let ran = Rc::new(RefCell::new(Vec::new()));
        let session = Session::new("deploy_cleanup").unwrap();
        for name in ["adb", "server"] {
            let (ran, scratch) = (ran.clone(), session.scratch.clone());
            session.on_exit(move || ran.borrow_mut().push((name, scratch.is_dir())));
        }
        let scratch = session.scratch.clone();
        drop(session);
        assert_eq!(*ran.borrow(), [("server", true), ("adb", true)]);
        assert!(!scratch.exists());
    }

    #[test]
    fn a_folder_is_replaced_only_once_its_new_copy_is_complete() {
        let home = scratch_dir("deploy_replace");
        let dir = home.join("StreamVault.app");
        write(&dir.join("old"), "old").unwrap();
        let left = [
            dir.with_added_extension("old"),
            dir.with_added_extension("old42"),
        ];
        for left in &left {
            write(&left.join("kept"), "a running copy").unwrap();
        }
        let mine = dir.with_added_extension("older");
        write(&mine.join("kept"), "the person's own").unwrap();
        let failed = replace_dir(&dir, |staged| {
            write(&staged.join("new"), "new")?;
            Err("disk full".to_owned())
        });
        assert!(failed.is_err());
        assert!(!dir.with_extension("new").exists());
        assert_eq!(read(&dir.join("old")).unwrap(), "old");
        assert!(replace_dir(&dir, |_| Ok(())).is_err());
        assert_eq!(read(&dir.join("old")).unwrap(), "old");
        replace_dir(&dir, |staged| write(&staged.join("new"), "new")).unwrap();
        assert_eq!(read(&dir.join("new")).unwrap(), "new");
        assert!(!dir.join("old").exists() && !dir.with_extension("new").exists());
        let names = fs::read_dir(&home).unwrap().flatten();
        let mut names: Vec<_> = names.map(|entry| entry.file_name()).collect();
        names.sort();
        assert_eq!(names, ["StreamVault.app", "StreamVault.app.older"]);
        remove(&home);
    }

    #[test]
    fn the_build_output_follows_cargo_metadata() {
        assert_eq!(
            target_directory(r#"{"packages":[],"target_directory":"/tmp/elsewhere"}"#),
            Some(PathBuf::from("/tmp/elsewhere"))
        );
        assert_eq!(target_directory("{}"), None);
        assert_eq!(target_directory("not json"), None);
    }

    #[test]
    fn text_reads_with_unix_line_ends() {
        let dir = scratch_dir("deploy_read");
        fs::write(dir.join("text"), "a\r\nb\n").unwrap();
        assert_eq!(read(&dir.join("text")).unwrap(), "a\nb\n");
        remove(&dir);
    }
}
