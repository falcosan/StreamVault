mod certificate;
mod sdb;
mod widget;

use super::{ICON, between, bundle, confirmed, discover, os};
use crate::deploy::{Session, VERSION, ask, wait_until, write};
use crate::settings::SyncConfig;
use certificate::{Certificate, Signers};
use sdb::Sdb;
use serde_json::Value;
use std::net::Ipv4Addr;
use std::path::Path;

pub const API: u16 = 8001;
const INSTALLED: &str = "install completed";
const OTHER_AUTHOR: &str = "Author certificate not match";
const REINSTALL: &str = "The StreamVault on the TV was signed with an author key this computer does not have. Reinstall it? That clears what it saved on the TV; with sync on, synced titles come back. [y/N]";
const WAITING: &str = "Waiting for the TV to accept the connection (restart it if this lasts)…";
const PACKAGE: &str = "/home/owner/share/tmp/sdk_tools/StreamVault.wgt";
const CONFIG: &str = include_str!("../../../../resources/tv/tizen/config.xml");

pub async fn device(http: &reqwest::Client, ip: Ipv4Addr) -> Option<Value> {
    let info: Value =
        serde_json::from_str(&discover::get(http, ip, API, "/api/v2/").await?).ok()?;
    let device = info.get("device")?;
    (device["OS"] == "Tizen").then(|| device.clone())
}

pub async fn deploy(
    session: &Session,
    ip: Ipv4Addr,
    sync: Option<&SyncConfig>,
) -> Result<(), String> {
    let host = discover::local_ip(ip).ok_or("This computer has no address on the TV's network.")?;
    let developer = format!(
        "On the TV: Apps, type 1 2 3 4 5, set Developer mode On with Host PC IP {host}, then restart the TV."
    );
    wait_until(&developer, || async move {
        developer_mode(&session.lan, ip, host).await.then_some(())
    })
    .await;
    let public = bundle::build(session).await?;
    let mut tv = wait_until(WAITING, || async { Sdb::connect(ip).await.ok() }).await;
    let duid = tv.shell("0 getduid").await.map_err(lost)?;
    let certificate = Certificate::of(duid.trim())?;
    let app = between(CONFIG, "<tizen:application id=\"", "\"")
        .ok_or("config.xml has no application id.")?;
    let out = if sync.is_some() {
        &session.scratch
    } else {
        &session.out
    };
    let stage = out.join("tizen");
    bundle::stage(&public, &stage, sync)?;
    let widget = format!("<widget version=\"{VERSION}\" ");
    write(
        &stage.join("config.xml"),
        CONFIG.replacen("<widget ", &widget, 1),
    )?;
    write(&stage.join("icon.png"), ICON)?;
    tv.shell(&format!("0 was_kill {app}")).await.map_err(lost)?;
    let stored = certificate.load()?;
    let outcome = match &stored {
        Some(signers) => install(session, &mut tv, app, &stage, signers).await?,
        None => String::new(),
    };
    if new_certificate(stored.is_some(), &outcome)? {
        let signers = certificate.create(session, stored.as_ref()).await?;
        let outcome = install(session, &mut tv, app, &stage, &signers).await?;
        if !outcome.contains(INSTALLED) {
            return Err(refused(&outcome));
        }
    }
    tv.shell(&format!("0 was_execute {app}"))
        .await
        .map_err(lost)?;
    Ok(())
}

async fn install(
    session: &Session,
    tv: &mut Sdb,
    app: &str,
    stage: &Path,
    signers: &Signers,
) -> Result<String, String> {
    let wgt = widget::package(stage, &signers.author, &signers.distributor)?;
    write(&stage.with_file_name("StreamVault.wgt"), &wgt)?;
    let outcome = put(session, tv, app, &wgt).await?;
    if !reinstall(&outcome, ask).await? {
        return Ok(outcome);
    }
    tv.shell(&format!("0 vd_appuninstall {app}"))
        .await
        .map_err(lost)?;
    put(session, tv, app, &wgt).await
}

async fn reinstall(
    outcome: &str,
    ask: impl AsyncFnOnce(&str) -> Option<String>,
) -> Result<bool, String> {
    if !outcome.contains(OTHER_AUTHOR) {
        return Ok(false);
    }
    if !confirmed(ask(REINSTALL).await.as_deref()) {
        return Err(refused(outcome));
    }
    Ok(true)
}

async fn put(session: &Session, tv: &mut Sdb, app: &str, wgt: &[u8]) -> Result<String, String> {
    tv.push(PACKAGE, wgt).await.map_err(lost)?;
    let outcome = tv
        .shell(&format!("0 vd_appinstall {app} {PACKAGE}"))
        .await
        .map_err(lost)?;
    tv.push(PACKAGE, &[]).await.map_err(lost)?;
    session.append(&outcome)?;
    Ok(outcome)
}

async fn developer_mode(http: &reqwest::Client, ip: Ipv4Addr, host: Ipv4Addr) -> bool {
    device(http, ip).await.is_some_and(|device| {
        device["developerMode"] == "1" && device["developerIP"] == host.to_string()
    })
}

fn new_certificate(stored: bool, outcome: &str) -> Result<bool, String> {
    if outcome.contains(INSTALLED) {
        return Ok(false);
    }
    if stored && !outcome.to_lowercase().contains("certificate") {
        return Err(refused(outcome));
    }
    Ok(true)
}

fn lost(error: std::io::Error) -> String {
    format!("The connection to the TV failed: {error}")
}

fn refused(outcome: &str) -> String {
    let reason = outcome
        .lines()
        .find(|line| {
            ["fail", "error"]
                .iter()
                .any(|word| line.to_lowercase().contains(word))
        })
        .unwrap_or(outcome);
    format!("The TV refused the app: {reason}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_package_sent_to_the_tv_is_emptied_once_installed() {
        let session = Session::new("deploy_tizen_put").unwrap();
        let (mut sdb, mut device) = sdb::tests::pair(4096).await;
        let tv = tokio::spawn(async move {
            let sent = device.pushed().await;
            let install = format!("0 vd_appinstall A.B {PACKAGE}");
            device.answer(&install, INSTALLED.as_bytes()).await;
            (sent, device.pushed().await)
        });
        let outcome = put(&session, &mut sdb, "A.B", b"wgt").await.unwrap();
        drop(sdb);
        let (sent, emptied) = tv.await.unwrap();
        assert_eq!(outcome, INSTALLED);
        let has = |stream: &[u8], part: &[u8]| stream.windows(part.len()).any(|w| w == part);
        assert!(has(&sent, b"DATA\x03\0\0\0wgt"));
        assert!(has(&emptied, PACKAGE.as_bytes()) && !has(&emptied, b"DATA"));
    }

    #[test]
    fn a_refusal_shows_the_failing_line() {
        assert_eq!(
            refused(
                "app_id[A.B] install start\napp_id[A.B] install failed[118, -14], reason: Signature error\nspend time for wascmd is [340]ms"
            ),
            "The TV refused the app: app_id[A.B] install failed[118, -14], reason: Signature error"
        );
        assert_eq!(refused("odd"), "The TV refused the app: odd");
    }

    #[tokio::test]
    async fn only_a_yes_to_another_author_key_uninstalls_the_app() {
        let other = format!("app_id[A.B] install failed[118, -12], reason: {OTHER_AUTHOR}");
        let unasked = async |_: &str| -> Option<String> { panic!("asked") };
        assert_eq!(
            reinstall("app_id[A.B] install completed", unasked).await,
            Ok(false)
        );
        assert_eq!(
            reinstall(&other, async |_: &str| None).await,
            Err(refused(&other))
        );
        assert_eq!(
            reinstall(&other, async |_: &str| Some("n".to_owned())).await,
            Err(refused(&other))
        );
        assert_eq!(
            reinstall(&other, async |_: &str| Some("y".to_owned())).await,
            Ok(true)
        );
    }

    #[test]
    fn only_a_certificate_failure_asks_samsung_for_a_new_one() {
        let installed = "app_id[A.B] install completed";
        let signature = "app_id[A.B] install failed[118, -14], reason: Signature error";
        let certificate = "app_id[A.B] install failed[118, -12], reason: Check certificate error";
        assert_eq!(new_certificate(true, installed), Ok(false));
        assert_eq!(new_certificate(true, signature), Err(refused(signature)));
        assert_eq!(new_certificate(true, certificate), Ok(true));
        assert_eq!(new_certificate(false, ""), Ok(true));
    }
}
