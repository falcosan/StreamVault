use super::{ICON, between, bundle, confirmed, os};
use crate::deploy::{
    Session, VERSION, ask, attempt, binary, create, parent, say, secret, tidy, wait_until, write,
};
use crate::settings::SyncConfig;
use std::env::consts::ARCH;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub const ADB: u16 = 5555;
pub const REMOTE: u16 = 6466;
const API: &str = "36";
const BUILD_TOOLS: &str = "36.0.0";
const MIN_API: &str = "23";
const JAVA_RELEASE: &str = "17";
const DEBUG_PASSWORD: &str = "android";
const WEBVIEW_MIN: u32 = 96;
const CMDLINE_TOOLS: &str = "15641748";
const JDK: &str = "jdk-21.0.13.1%2B2";
const OTHER_KEY: &str = "INSTALL_FAILED_UPDATE_INCOMPATIBLE";
const REINSTALL: &str = "The StreamVault on the TV was signed by another computer. Reinstall it? That clears what it saved on the TV; with sync on, synced titles come back. [y/N]";
const LICENSES: usize = 20;
const WEBVIEW: &str = "Current WebView package (name, version): (";
const MANIFEST: &str = include_str!("../../../resources/tv/android/AndroidManifest.xml");
const ACTIVITY: &str = include_str!("../../../resources/tv/android/MainActivity.java");
const REDIRECTS: &str = include_str!("../../../resources/tv/android/Redirects.java");
const BANNER: &str = include_str!("../../../resources/tv/android/banner.xml");
const READY: &str = "On the TV: enable Developer options (tap Build 7 times in About), turn on USB, network or wireless debugging (Fire TV: ADB debugging), and allow this computer when asked.";

pub async fn attached(session: &Session, wanted: Option<&str>) -> Vec<(String, String)> {
    let adb = adb_in(&user_sdk());
    let Ok(output) = Command::new(&adb).args(["devices", "-l"]).output().await else {
        return Vec::new();
    };
    stop_if_started(session, adb, &output);
    devices(&String::from_utf8_lossy(&output.stdout), wanted)
}

fn stop_if_started(session: &Session, adb: PathBuf, output: &std::process::Output) {
    if String::from_utf8_lossy(&output.stderr).contains("daemon started successfully") {
        session.on_exit(move || tidy(&adb, &["kill-server"]));
    }
}

fn devices(list: &str, wanted: Option<&str>) -> Vec<(String, String)> {
    list.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let serial = fields.next()?;
            let model = fields
                .clone()
                .find_map(|field| field.strip_prefix("model:"));
            let listed = match wanted {
                Some(wanted) => serial == wanted,
                None => !serial.contains(':') && !serial.contains("._adb-tls-"),
            };
            (listed && matches!(fields.next()?, "device" | "unauthorized"))
                .then(|| (serial.to_owned(), model.unwrap_or(serial).to_owned()))
        })
        .collect()
}

fn service(list: &str, target: &str, kind: &str) -> Option<String> {
    list.lines().find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (service, address) = (fields.get(1)?, fields.get(2)?);
        (service.contains(&format!("_adb-tls-{kind}"))
            && address.starts_with(&format!("{target}:")))
        .then(|| (*address).to_owned())
    })
}

fn build_tools(root: &Path) -> PathBuf {
    root.join("build-tools").join(BUILD_TOOLS)
}

fn android_jar(root: &Path) -> PathBuf {
    root.join(format!("platforms/android-{API}/android.jar"))
}

pub async fn deploy(
    session: &Session,
    target: &str,
    sync: Option<&SyncConfig>,
) -> Result<(), String> {
    let package =
        between(MANIFEST, "package=\"", "\"").ok_or("AndroidManifest.xml has no package.")?;
    let jdk = jdk(session).await?;
    let sdk = Sdk::find(session, &jdk).await?;
    let serial = wait_until(READY, || sdk.online(target)).await;
    if let Some(webview) = sdk.webview(&serial).await
        && webview < WEBVIEW_MIN
    {
        say(format!(
            "This TV has WebView {webview}; StreamVault needs {WEBVIEW_MIN} or later: update Android System WebView from the Play Store."
        ));
    }
    let public = bundle::build(session).await?;
    let apk = Apk {
        session,
        sdk: &sdk,
        jdk: &jdk,
        public: &public,
    }
    .build(package)
    .await?;
    install(session, &sdk, &serial, package, &apk, ask).await?;
    let settings = session.scratch.join("sync.json");
    let json = sync.map(serde_json::to_string).transpose();
    write(
        &settings,
        json.map_err(|e| e.to_string())?.unwrap_or_default(),
    )?;
    let on_tv = format!("/data/local/tmp/streamvault-{}.json", secret()?);
    session
        .run(
            sdk.adb()
                .args(["-s", &serial, "push"])
                .arg(&settings)
                .arg(&on_tv),
        )
        .await?;
    session
        .run(
            sdk.adb()
                .args(["-s", &serial, "shell", &start(package, &on_tv)]),
        )
        .await
}

fn start(package: &str, settings: &str) -> String {
    format!(
        r#"sync="$(cat {settings})"; rm -f {settings}; am start -n {package}/.Sync --es sync "$sync""#
    )
}

async fn install(
    session: &Session,
    sdk: &Sdk,
    serial: &str,
    package: &str,
    apk: &Path,
    ask: impl AsyncFnOnce(&str) -> Option<String>,
) -> Result<(), String> {
    let install = || {
        let mut install = sdk.adb();
        install.args(["-s", serial, "install", "-r"]).arg(apk);
        install
    };
    let Err(failure) = session.run(&mut install()).await else {
        return Ok(());
    };
    if !failure.contains(OTHER_KEY) || !confirmed(ask(REINSTALL).await.as_deref()) {
        return Err(failure);
    }
    session
        .run(sdk.adb().args(["-s", serial, "uninstall", package]))
        .await?;
    session.run(&mut install()).await
}

fn user_sdk() -> PathBuf {
    std::env::var_os("ANDROID_HOME").map_or_else(os::android_home, PathBuf::from)
}

fn adb_in(sdk: &Path) -> PathBuf {
    binary(&sdk.join("platform-tools"), "adb")
}

fn version_code(version: &str) -> Option<u32> {
    let mut parts = version
        .split('.')
        .map(|part| part.parse::<u32>().ok().filter(|&n| n < 100));
    Some(parts.next()?? * 10000 + parts.next()?? * 100 + parts.next()??)
}

fn webview_major(dump: &str) -> Option<u32> {
    let (_, version) = between(dump, WEBVIEW, ")")?.rsplit_once(", ")?;
    version.split('.').next()?.parse().ok()
}

async fn jdk(session: &Session) -> Result<PathBuf, String> {
    let candidates = std::env::var_os("JAVA_HOME")
        .map(PathBuf::from)
        .into_iter()
        .chain(os::system_java());
    for home in candidates {
        let mut javac = Command::new(binary(&home.join("bin"), "javac"));
        if attempt(javac.args(["--release", JAVA_RELEASE, "-version"])).await {
            return Ok(home);
        }
    }
    say("Installing a Java runtime…");
    let archive = session
        .download_pinned(
            &format!(
                "https://api.adoptium.net/v3/binary/version/{JDK}/{}/{ARCH}/jdk/hotspot/normal/eclipse",
                os::JDK_OS
            ),
            &format!("jdk.{}", os::ARCHIVE),
            os::JDK_SHA256,
        )
        .await?;
    let dir = session.scratch.join("jdk");
    session.unpack(&archive, &dir, &[]).await?;
    let top = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.is_dir())
        .ok_or("The Java runtime archive is empty.")?;
    Ok(top.join(os::JDK_HOME))
}

fn java<'a>(command: &'a mut Command, jdk: &Path) -> &'a mut Command {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let paths = std::iter::once(jdk.join("bin")).chain(std::env::split_paths(&path));
    command
        .env("JAVA_HOME", jdk)
        .env("PATH", std::env::join_paths(paths).unwrap_or(path))
}

struct Sdk {
    root: PathBuf,
    adb: PathBuf,
}

impl Sdk {
    async fn find(session: &Session, jdk: &Path) -> Result<Self, String> {
        let user = user_sdk();
        let adb = adb_in(&user);
        if Self::complete(&user) {
            return Ok(Self { root: user, adb });
        }
        say("Installing the Android SDK tools…");
        let root = session.scratch.join("android");
        let url = format!(
            "https://dl.google.com/android/repository/commandlinetools-{}-{CMDLINE_TOOLS}_latest.zip",
            os::ANDROID_OS
        );
        let archive = session
            .download_pinned(&url, "cmdline-tools.zip", os::CMDLINE_TOOLS_SHA256)
            .await?;
        let tools = root.join("cmdline-tools");
        session.unpack(&archive, &tools, &[]).await?;
        std::fs::rename(tools.join("cmdline-tools"), tools.join("latest"))
            .map_err(|e| e.to_string())?;
        let sdkmanager = || {
            let mut sdkmanager = Command::new(
                tools
                    .join("latest/bin")
                    .join(format!("sdkmanager{}", os::SCRIPT)),
            );
            java(&mut sdkmanager, jdk).arg(format!("--sdk_root={}", root.display()));
            sdkmanager
        };
        session
            .feed(sdkmanager().arg("--licenses"), &"y\n".repeat(LICENSES))
            .await?;
        let packages = root.join("packages.txt");
        write(
            &packages,
            format!("platform-tools\nbuild-tools;{BUILD_TOOLS}\nplatforms;android-{API}\n"),
        )?;
        session
            .run(sdkmanager().arg(format!("--package_file={}", packages.display())))
            .await?;
        if adb.is_file() {
            return Ok(Self { root, adb });
        }
        let adb = adb_in(&root);
        if let Ok(output) = Command::new(&adb).arg("start-server").output().await {
            stop_if_started(session, adb.clone(), &output);
        }
        Ok(Self { root, adb })
    }

    fn complete(root: &Path) -> bool {
        build_tools(root)
            .join(format!("apksigner{}", os::SCRIPT))
            .is_file()
            && android_jar(root).is_file()
            && adb_in(root).is_file()
    }

    fn adb(&self) -> Command {
        Command::new(&self.adb)
    }

    fn tool(&self, name: &str) -> Command {
        Command::new(binary(&build_tools(&self.root), name))
    }

    fn script(&self, name: &str, jdk: &Path) -> Command {
        let mut script =
            Command::new(build_tools(&self.root).join(format!("{name}{}", os::SCRIPT)));
        java(&mut script, jdk);
        script
    }

    async fn online(&self, target: &str) -> Option<String> {
        let network = target.parse::<Ipv4Addr>().is_ok();
        let candidates = [
            Some(target.to_owned()),
            network.then(|| format!("{target}:{ADB}")),
            self.service(target, "connect").await,
        ];
        for candidate in candidates.into_iter().flatten() {
            if candidate.contains(':') {
                attempt(self.adb().args(["connect", &candidate])).await;
            }
            let state = self
                .adb()
                .args(["-s", &candidate, "get-state"])
                .output()
                .await;
            if state.is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "device")
            {
                return Some(candidate);
            }
        }
        if let Some(pairing) = self.service(target, "pairing").await
            && let Some(code) = ask("Pairing code shown on the TV:").await
        {
            attempt(self.adb().args(["pair", &pairing, &code])).await;
        }
        None
    }

    async fn service(&self, target: &str, kind: &str) -> Option<String> {
        let output = self.adb().args(["mdns", "services"]).output().await.ok()?;
        service(&String::from_utf8_lossy(&output.stdout), target, kind)
    }

    async fn webview(&self, serial: &str) -> Option<u32> {
        let output = self
            .adb()
            .args(["-s", serial, "shell", "dumpsys", "webviewupdate"])
            .output()
            .await
            .ok()?;
        webview_major(&String::from_utf8_lossy(&output.stdout))
    }
}

struct Apk<'a> {
    session: &'a Session,
    sdk: &'a Sdk,
    jdk: &'a Path,
    public: &'a Path,
}

impl Apk<'_> {
    async fn build(&self, package: &str) -> Result<PathBuf, String> {
        let session = self.session;
        let code = version_code(VERSION).ok_or_else(|| {
            format!("{VERSION} is not a major.minor.patch version below 100.100.100.")
        })?;
        let work = session.out.join("android");
        let platform = android_jar(&self.sdk.root);
        bundle::stage(self.public, &work.join("assets/www"), None)?;
        write(&work.join("res/drawable-xxxhdpi/icon.png"), ICON)?;
        write(&work.join("res/drawable/banner.xml"), BANNER)?;
        write(&work.join("AndroidManifest.xml"), MANIFEST)?;
        write(&work.join("MainActivity.java"), ACTIVITY)?;
        write(&work.join("Redirects.java"), REDIRECTS)?;
        let keystore = self.keystore().await?;
        let (unsigned, aligned, apk) = (
            work.join("unsigned.apk"),
            work.join("aligned.apk"),
            session.out.join("StreamVault.apk"),
        );
        session
            .run(
                self.sdk
                    .tool("aapt2")
                    .arg("compile")
                    .arg("--dir")
                    .arg(work.join("res"))
                    .arg("-o")
                    .arg(work.join("res.zip")),
            )
            .await?;
        session
            .run(
                self.sdk
                    .tool("aapt2")
                    .arg("link")
                    .arg("-o")
                    .arg(&unsigned)
                    .arg("-I")
                    .arg(&platform)
                    .arg("-R")
                    .arg(work.join("res.zip"))
                    .arg("-A")
                    .arg(work.join("assets"))
                    .arg("--manifest")
                    .arg(work.join("AndroidManifest.xml"))
                    .args(["--min-sdk-version", MIN_API, "--target-sdk-version", API])
                    .args([
                        "--version-code",
                        &code.to_string(),
                        "--version-name",
                        VERSION,
                    ]),
            )
            .await?;
        let classes = work.join("classes");
        session
            .run(
                self.jdk_tool("javac")
                    .args(["--release", JAVA_RELEASE, "-classpath"])
                    .arg(&platform)
                    .arg("-d")
                    .arg(&classes)
                    .arg(work.join("MainActivity.java"))
                    .arg(work.join("Redirects.java")),
            )
            .await?;
        let mut compiled: Vec<PathBuf> = std::fs::read_dir(classes.join(package.replace('.', "/")))
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        compiled.sort();
        let dex = work.join("dex");
        create(&dex)?;
        session
            .run(
                self.sdk
                    .script("d8", self.jdk)
                    .args(["--release", "--min-api", MIN_API, "--lib"])
                    .arg(&platform)
                    .arg("--output")
                    .arg(&dex)
                    .args(&compiled),
            )
            .await?;
        session
            .run(
                self.jdk_tool("jar")
                    .args(["--update", "--file"])
                    .arg(&unsigned)
                    .arg("-C")
                    .arg(&dex)
                    .arg("classes.dex"),
            )
            .await?;
        session
            .run(
                self.sdk
                    .tool("zipalign")
                    .args(["-f", "4"])
                    .arg(&unsigned)
                    .arg(&aligned),
            )
            .await?;
        session
            .run(
                self.sdk
                    .script("apksigner", self.jdk)
                    .args(["sign", "--ks"])
                    .arg(&keystore)
                    .arg("--ks-pass")
                    .arg(format!("pass:{DEBUG_PASSWORD}"))
                    .arg("--out")
                    .arg(&apk)
                    .arg(&aligned),
            )
            .await?;
        Ok(apk)
    }

    async fn keystore(&self) -> Result<PathBuf, String> {
        let dir = dirs::home_dir().unwrap_or_default().join(".android");
        let keystore = dir.join("debug.keystore");
        if keystore.is_file() {
            return Ok(keystore);
        }
        parent(&keystore)?;
        self.session
            .run(
                self.jdk_tool("keytool")
                    .args(["-genkeypair", "-keystore"])
                    .arg(&keystore)
                    .args([
                        "-storepass",
                        DEBUG_PASSWORD,
                        "-keypass",
                        DEBUG_PASSWORD,
                        "-alias",
                        "androiddebugkey",
                    ])
                    .args(["-keyalg", "RSA", "-keysize", "2048", "-validity", "10000"])
                    .args(["-dname", "CN=Android Debug,O=Android,C=US"]),
            )
            .await?;
        Ok(keystore)
    }

    fn jdk_tool(&self, name: &str) -> Command {
        Command::new(binary(&self.jdk.join("bin"), name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn place(script: &str, program: &Path) {
        let source = program.with_extension("sh");
        write(&source, script).unwrap();
        let placed = std::process::Command::new("install")
            .args(["-m", "755"])
            .args([&source, program])
            .status()
            .unwrap();
        assert!(placed.success());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_tv_comes_online_by_its_serial_or_at_the_adb_port_of_its_address() {
        let session = Session::new("deploy_android_online").unwrap();
        let (adb, calls) = (session.scratch.join("adb"), session.scratch.join("calls"));
        let fake = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{calls}'\n[ \"$1 $3\" = '-s get-state' ] || exit 0\ncase \"$2\" in R58M|192.168.1.20:{ADB}) echo device;; esac\n",
            calls = calls.display()
        );
        place(&fake, &adb);
        let sdk = Sdk {
            root: session.scratch.clone(),
            adb,
        };
        assert_eq!(sdk.online("R58M").await.as_deref(), Some("R58M"));
        let network = format!("192.168.1.20:{ADB}");
        assert_eq!(sdk.online("192.168.1.20").await, Some(network.clone()));
        assert_eq!(sdk.online("192.168.1.30").await, None);
        let called = std::fs::read_to_string(&calls).unwrap();
        assert!(called.contains(&format!("connect {network}\n")));
        assert!(!called.contains("connect R58M"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_yes_to_another_computers_key_uninstalls_the_app() {
        let session = Session::new("deploy_android_install").unwrap();
        let (adb, calls) = (session.scratch.join("adb"), session.scratch.join("calls"));
        let sdk = Sdk {
            root: session.scratch.clone(),
            adb: adb.clone(),
        };
        let attempt = async |failure: &str, answer: Option<&str>| {
            let fake = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{calls}'\ngrep -q uninstall '{calls}' && exit 0\necho 'Failure [{failure}]' >&2\nexit 1\n",
                calls = calls.display()
            );
            place(&fake, &adb);
            crate::deploy::remove(&calls);
            let asked = std::cell::Cell::new(false);
            let outcome = install(
                &session,
                &sdk,
                "tv",
                "app.id",
                Path::new("app.apk"),
                async |_: &str| {
                    asked.set(true);
                    answer.map(str::to_owned)
                },
            )
            .await;
            (
                outcome,
                asked.get(),
                std::fs::read_to_string(&calls).unwrap(),
            )
        };
        let install = "-s tv install -r app.apk\n";
        let (outcome, asked, called) =
            attempt("INSTALL_FAILED_INSUFFICIENT_STORAGE", Some("y")).await;
        assert!(
            outcome
                .unwrap_err()
                .contains("INSTALL_FAILED_INSUFFICIENT_STORAGE")
        );
        assert!(!asked);
        assert_eq!(called, install);
        let (outcome, asked, called) = attempt(OTHER_KEY, None).await;
        assert!(outcome.unwrap_err().contains(OTHER_KEY));
        assert!(asked);
        assert_eq!(called, install);
        let (outcome, _, called) = attempt(OTHER_KEY, Some("y")).await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(
            called,
            format!("{install}-s tv uninstall app.id\n{install}")
        );
        crate::deploy::remove(&session.out);
        crate::deploy::remove(&session.log);
    }

    #[cfg(unix)]
    #[test]
    fn the_sync_settings_reach_the_app_intact_through_the_tv_shell() {
        let sync = SyncConfig {
            enabled: true,
            endpoint: "https://script.google.com/macros/s/a-b/exec?x=1&y=2".to_owned(),
            token: "it's $HOME `id` \\ \"x\"".to_owned(),
        };
        let settings = crate::check::scratch_dir("android_sync").join("sync.json");
        for json in [serde_json::to_string(&sync).unwrap(), String::new()] {
            write(&settings, &json).unwrap();
            let command = format!(
                "am() {{ printf '%s\\n' \"$@\"; }}; {}",
                start("app.id", &settings.to_string_lossy())
            );
            let output = std::process::Command::new("sh")
                .args(["-c", &command])
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                format!("start\n-n\napp.id/.Sync\n--es\nsync\n{json}\n")
            );
            assert!(!settings.exists());
        }
    }

    #[test]
    fn the_version_code_orders_releases() {
        assert_eq!(version_code("1.1.4"), Some(10104));
        assert_eq!(version_code("2.0.13"), Some(20013));
        assert_eq!(version_code("1.1"), None);
        assert_eq!(version_code("1.x.0"), None);
        assert_eq!(version_code("1.1.100"), None);
    }

    #[test]
    fn usb_devices_are_listed_with_their_model() {
        let list = "List of devices attached\n\
            R58M12345   device usb:1-1 product:sabrina model:Chromecast device:sabrina transport_id:3\n\
            emulator-5554   offline transport_id:1\n\
            192.168.1.20:5555   device product:x model:Shield transport_id:2\n\
            ZY223   unauthorized usb:1-2 transport_id:4\n\
            adb-R58M-AbCd._adb-tls-connect._tcp   device product:y model:Sabrina transport_id:5\n";
        let listed = |wanted| {
            devices(list, wanted)
                .into_iter()
                .map(|(serial, model)| format!("{serial} {model}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(listed(None), ["R58M12345 Chromecast", "ZY223 ZY223"]);
        assert_eq!(
            listed(Some("192.168.1.20:5555")),
            ["192.168.1.20:5555 Shield"]
        );
        assert_eq!(listed(Some("emulator-5554")), Vec::<String>::new());
    }

    #[test]
    fn a_wireless_debugging_service_is_found_by_address_and_kind() {
        let list = "List of discovered mdns services\n\
            adb-R58M-AbCd\t_adb-tls-pairing._tcp\t192.168.1.20:41235\n\
            adb-R58M-AbCd\t_adb-tls-connect._tcp\t192.168.1.20:37123\n\
            adb-Other-Ef\t_adb-tls-connect._tcp\t192.168.1.200:40000\n";
        assert_eq!(
            service(list, "192.168.1.20", "connect").as_deref(),
            Some("192.168.1.20:37123")
        );
        assert_eq!(
            service(list, "192.168.1.20", "pairing").as_deref(),
            Some("192.168.1.20:41235")
        );
        assert_eq!(service(list, "192.168.1.2", "connect"), None);
    }

    #[test]
    fn the_webview_major_version_is_read_from_dumpsys() {
        let dump = "Fallback logic enabled: true\nCurrent WebView package (name, version): (com.google.android.webview, 143.0.7499.40)\n";
        assert_eq!(webview_major(dump), Some(143));
        assert_eq!(webview_major("no webview"), None);
    }
}
