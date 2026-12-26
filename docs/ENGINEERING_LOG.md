# StreamVault for Samsung Tizen and Android TV — Engineering Log

A complete, reproducible account of porting StreamVault (a Rust/Dioxus desktop
application) to a Samsung Crystal UHD **UE50CU8072UXXH** running **Tizen 9.0**
(`armv7l`, build `T-X22UDCDEUC-0090-REL-202603190249`). Written as both a
narrative of what was tried and a reference for reproducing the result.

---

## 1. Objective

Ship a TV-native build of StreamVault that:

1. Appears as its own tile — name **StreamVault**, custom logo — in the Smart Hub
   app grid.
2. Opens into a UI that is visually and behaviourally identical to the desktop
   app (same component tree, same CSS, same providers).
3. Is driven entirely by the TV remote (D-pad + OK + Return), not a pointer.
4. Serves real catalogue/search data from the project's existing provider stack.

The desktop app is a Rust crate built on **Dioxus 0.7** (`dioxus-desktop`,
`wry`/`tao`). The key realisation that made this tractable: Dioxus compiles the
_same_ RSX component tree to a **web (WASM)** target. A Tizen "web app" is just
an HTML/JS/WASM bundle wrapped in a signed `.wgt` package. So the desktop UI can
be re-rendered inside the TV's webview with no rewrite — only a change of
platform feature (`dioxus-desktop` → `dioxus-web`) and a networked data source.

---

## 2. Architecture

```
StreamVault/            one crate, one device feature per build
├── src/
│   ├── main.rs         picks the device module (`desktop` or `tv`) as `platform`,
│   │                   or runs the installer (`deploy`)
│   ├── app.rs          AppState + App root, shared by every device
│   ├── player.rs       player controller (state + channel to player.js)
│   ├── gui/            the views (home_view, category_view, search_view,
│   │                   details_view, player_view) and their parts (navbar,
│   │                   billboard, shelf, poster)
│   ├── i18n/           the interface text, one file per language (en, it),
│   │                   chosen from the system or TV language
│   ├── providers/      StreamingCommunity, RaiPlay, Aurora, AnimeUnity, models
│   ├── search.rs  watch.rs  prefs.rs  time.rs
│   ├── sync.rs         replica + sync loop against the Apps Script endpoint
│   ├── settings.rs     sync.json (desktop, TV and deploy)
│   ├── folders.rs      where the desktop app keeps its files (desktop, deploy)
│   ├── update.rs       update state and flow; each device supplies the source
│   ├── release.rs      the GitHub releases: the desktop update check and the
│   │                   files the installer downloads
│   ├── check.rs        test helpers: local HTTP server, JavaScriptCore runner,
│   │                   scratch dirs
│   ├── desktop/        computers: window, files, downloads, local media,
│   │                   update, Downloads view; macos.rs and windows.rs
│   ├── tv/             TVs only: remote focus engine, IndexedDB storage,
│   │                   remote key handling, update through boot.js
│   └── deploy/         the installer, `desktop` or `tv`, each device with
│                       macos.rs and windows.rs for the computer it runs on:
│                       desktop/ (StreamVault.app on macOS, a per-user
│                       install on Windows, from the release or this clone),
│                       tv/ (discover the TV, get the bundle, then tizen or
│                       android: install the tools, sign, install, launch)
├── assets/             style.css and player.js for every device; tv.css
│                       (10-foot overlay), storage.js and boot.js (the update
│                       loader) for the TV, hls.js for the TV and Windows
├── resources/          packaging: desktop/macos/ (Info.plist, AppIcon.icns),
│                       desktop/windows/AppIcon.ico,
│                       tv/ (tizen/config.xml, android/ manifest, WebView host
│                       and banner)
├── scripts/            install (`desktop` or `tv`: one file that bash and
│                       PowerShell both run; it downloads the release's
│                       installer, or builds it from a clone), update.sh
│                       (dependencies), bundle.sh (`tv`: the signed TV update)
├── .github/workflows/  deploy.yml (one release per version, a job per device)
├── build.rs            Windows: AppIcon.ico as an exe resource
└── index.html          boot page of the web build (viewport 960, dark background)
```

Each device module exposes the same small surface that the shared code calls:
`launch`, `Device` (request timeout, local playback lookup), `use_device`
(device hooks), `load_replica`/`save_replica`, `sync_config`, focus
bookkeeping, `install_update`, `nav()` and two slots (`Head`, `EntryActions`). The
first port copied `src/providers/` and the models into `tv/` and then into a
separate `core` crate; both are gone, so every device compiles the same files.

Runtime topology:

```
┌──────────────── Samsung TV (Tizen 9 webview) ────────────────┐
│  StreamVault.wgt                                             │
│    index.html → WASM (Dioxus + the shared providers)         │
│         │ fetch (reqwest), no CORS for an installed widget   │
└─────────┼────────────────────────────────────────────────────┘
          ▼ Internet
   StreamingCommunity · RaiPlay · Aurora · AnimeUnity · vixcloud/CDNs
   Apps Script sync endpoint (Continue Watching + preferences)
```

Everything runs on the TV; the Mac is only used to build and install.

---

## 3. Toolchain setup

### 3.1 Tizen Studio 6.1 (headless install)

The macOS installer ships as `installer.app`, a Java/SWT GUI wrapper around
`installer.jar`. The jar also contains a **CLI entry point**
(`org.tizen.installer.cli.CLIMain`) that installs unattended — no display
required:

```bash
# from the mounted web-ide_Tizen_Studio_6.1_macos-64.dmg
BIN=/Volumes/Tizen_Studio_6.1/installer.app/Contents/Resources/Java
"$BIN/unzip" -qq -a "$BIN/tizen-sdk.zip" "jdk/*" -d "$HOME/.package-manager"   # bootstrap JDK
JAVA="$HOME/.package-manager/jdk/Contents/Home/bin/java"
"$JAVA" -cp "$BIN/installer.jar" org.tizen.installer.cli.CLIMain \
        --accept-license --no-java-check "$HOME/tizen-studio"
```

Result: `~/tizen-studio` (≈925 MB) with `tizen` (CLI 2.5.25), `sdb`, the
Certificate Manager and Device Manager apps.

### 3.2 TV extensions + certificate tooling

```bash
~/tizen-studio/package-manager/package-manager-cli.bin \
    install --accept-license \
    cert-add-on TV-SAMSUNG-Public TV-SAMSUNG-Extension-Tools
```

> **Gotcha.** Without `--accept-license` the `cert-add-on` dependency aborts
> with _"required license agreement due to dependencies"_ and installs nothing.

This adds the **TV-SAMSUNG** platform (`platforms/tizen-10.0/tv-samsung`) and the
Samsung certificate generator (`KeyCertGeneratorApi.jar`).

### 3.3 dioxus-cli (`dx`) — the OpenSSL build wall

`cargo install dioxus-cli --locked` failed repeatedly. The real error was buried
far above the final line (it only surfaced once the full build output was
captured instead of `… | tail -5`):

```
error: failed to run custom build command for `openssl-sys v0.9.114`
  Could not find openssl via pkg-config:
  The pkg-config command could not be found.
  …
  OpenSSL library directory does not exist: ["/opt/homebrew/opt/openssl@3/lib"]
```

Two distinct causes, fixed in order:

1. **No `pkg-config`** on the machine → `brew install pkgconf`.
2. **`openssl@3` present in the Cellar but its `opt` symlink/`lib` dir not
   linked** → `brew install openssl@3 && brew link openssl@3 --force`.

Then, with the environment pointed at the linked OpenSSL:

```bash
export OPENSSL_DIR=/opt/homebrew/opt/openssl@3
export PKG_CONFIG_PATH=/opt/homebrew/opt/openssl@3/lib/pkgconfig
cargo install dioxus-cli --locked      # → dx 0.7.10
```

> **Lesson.** When a long `cargo install` fails, never diagnose from the final
> line — it only says "failed to compile X". Capture the whole log; the build
> script's stderr is where the actionable message lives.

### 3.4 Rust targets

```bash
rustup target add wasm32-unknown-unknown            # TV UI
```

---

## 4. Certificates

A Samsung TV accepts only packages signed with a developer **author** +
**distributor** certificate pair, where the distributor certificate is locked to
that specific TV's device id. Created in **Certificate Manager** as profile
`streamvault-samsung`:

| Certificate | Issued by                    | Notes                           |
| ----------- | ---------------------------- | ------------------------------- |
| author      | Samsung VD Author CA         | identity; expires 2027/10/23    |
| distributor | VD DEVELOPER Public CA Class | DUID-locked; expires 2027/10/23 |

Inspecting the distributor certificate (modern OpenSSL needs `-legacy` for the
RC2-40 PKCS#12 encryption Samsung still uses) shows the binding:

```bash
openssl pkcs12 -legacy -in distributor.p12 -nokeys -passin pass:*** \
  | openssl x509 -noout -text | grep -A1 'Alternative Name'
#   X509v3 Subject Alternative Name:
#       URI:URN:tizen:packageid=, URI:URN:tizen:deviceid=7XCI7KNS2VUXI
```

Key points that matter later:

- `deviceid=7XCI7KNS2VUXI` — the raw device id this TV reports; the certificate
  is useless on any other set.
- `packageid=` is **empty** for a _Public_ distributor certificate. Empty means
  "any package id is acceptable", which is why a 10-character constraint (not a
  specific value) is what ultimately governs install — see §8.

The CLI picks the profile up automatically from
`~/tizen-studio-data/profile/profiles.xml`:

```bash
tizen security-profiles list
#   streamvault-samsung   O     (active)
```

---

## 5. Building the UI (Dioxus desktop → web)

The TV build is the same crate compiled with the `tv` feature, which turns on
`dioxus/web` and the Tizen module. `dx` selects it from `--platform web`
(it always passes `--no-default-features` plus the feature that enables the
platform), while `cargo build` keeps the default `desktop` feature:

```toml
[features]
default = ["desktop"]
desktop = ["dioxus/desktop", "dep:dioxus-desktop", "dep:dirs", "tokio/process", …]
tv = ["dioxus/web", "dep:wasm-bindgen", "dep:wasm-bindgen-futures", "dep:web-sys", …]
```

Both devices load `assets/style/style.css`; the TV adds `assets/style/tv.css`
(no transitions, no pointer-only buttons, neutral buttons until focused). The TV
renders the desktop layout at 960×540 CSS pixels
(`<meta name="viewport" content="width=960">`), which the webview scales ×2 to
1920×1080, so one set of sizes serves both screens.

Build:

```bash
dx build --release --platform web --debug-symbols false
# → target/dx/streamvault/release/web/public/
#     index.html + assets/<hash>.wasm (≈3 MB) + <hash>.js (≈55 KB)
#     + hls.min-<hash>.js (≈620 KB, vendored hls.js, §11)
```

`dx` 0.7.10 keeps DWARF debug sections in release WASM unless
`--debug-symbols false` is passed (4.7 MB instead of 3 MB).

The sync endpoint and token are not in the WASM: the TV deploy reads them from
the desktop app's `sync.json` (or `STREAMVAULT_SYNC_URL`,
`STREAMVAULT_SYNC_TOKEN`), asks first, so a TV in someone else's home can be
installed without them, and writes them into the Samsung package as
`sync.json`, which the app reads when it starts. Android lets any app read an
installed `.apk`, so there the installer opens the app through the `.Sync`
alias with `--es sync '<json>'` instead; the alias requires
`android.permission.DUMP`, which `adb shell` holds and other apps cannot, and
`MainActivity` keeps the JSON in an `AtomicFile` in its private storage and
serves it as `sync.json` (an empty value removes it). The same bundle therefore serves every TV, which
the updates of §13.6 rely on.

> **Gotcha.** `dx` emits web-absolute asset paths (`/./assets/…`). The TV loads
> the widget as `file:///index.html`, so root paths already resolve inside the
> package and need no rewrite. The `<title>` comes from `Dioxus.toml`;
> `index.html` sets the viewport and the dark background shown before the WASM
> starts.
>
> **Gotcha.** `dx` does **not** clean old content-hashed bundles between builds;
> `public/assets/` accumulates stale `.wasm`/`.js`. The TV deploy
> deletes the output directory before every build and stages from scratch.

---

## 6. Packaging the web app

`config.xml` is the Tizen application manifest. The final, working manifest
(distilled by comparing against a known-good TV web app — see §8):

```xml
<?xml version="1.0" encoding="UTF-8"?>
<widget xmlns:tizen="http://tizen.org/ns/widgets"
        xmlns="http://www.w3.org/ns/widgets"
        id="https://streamvault.local/sv" viewmodes="maximized">
  <access origin="*" subdomains="true"></access>
  <tizen:app-control>
    <tizen:src name="index.html" reload="disable"/>
    <tizen:operation name="http://samsung.com/appcontrol/operation/eden_resume"/>
  </tizen:app-control>
  <tizen:application id="AR6J1YmstG.StreamVault" package="AR6J1YmstG" required_version="8.0"/>
  <author href="https://streamvault.local">StreamVault</author>
  <content src="index.html"/>
  <feature name="http://tizen.org/feature/screen.size.all"/>
  <icon src="icon.png"/>
  <tizen:metadata key="http://samsung.com/tv/metadata/html5.4k.support" value="true"/>
  <tizen:metadata key="http://samsung.com/tv/metadata/use.uwe" value="true"/>
  <name>StreamVault</name>
  <tizen:privilege name="http://tizen.org/privilege/internet"/>
  <tizen:privilege name="http://tizen.org/privilege/tv.inputdevice"/>
  <tizen:profile name="tv-samsung"/>
  <tizen:setting screen-orientation="landscape" context-menu="disable"
    background-support="disable" encryption="disable"
    install-location="auto" hwkey-event="enable"/>
</widget>
```

Changes from the first working manifest: `prelaunch.support` is gone (it kept a
resident instance serving the previous build, §10.6), `background-support` is
disabled so playback pauses when the TV goes Home, the context menu is off, and
the unused `unlimitedstorage` / `application.launch` privileges are dropped,
as are `web.service` (there is no `<tizen:service>`) and `network.public`
(nothing calls `webapis`). `required_version` is 8.0: the WASM needs
Chromium 96 (§13.4), which Samsung ships from Tizen 8.

The build adds the `version` attribute from `Cargo.toml`, the only place the
version is written, as the macOS and Android packages do, and uses the app
logo `assets/img/raster/logo_raster_small.png` as the icon, so it stays its
only source.

Package + sign:

```bash
# stages dx output + resources/tv/tizen/config.xml + the icon, then signs
scripts/install tv   # → target/tv/StreamVault.wgt, then installs it
```

This produces `author-signature.xml` + `signature1.xml` inside the `.wgt` and
leaves a ~1.4 MB signed package.

---

## 7. Problem #1 — `sdb` cannot connect

### 7.1 Symptom

```
$ sdb connect 192.168.68.X:26101
error: failed to connect to remote target '192.168.68.X'
```

…even though the TV was powered on, on the network, and Developer Mode was
enabled. This persisted across multiple reboots and consumed the most time of
any single issue.

### 7.2 What the evidence said

The TV's public control API (port **8001**, no auth) is a reliable source of
truth for its developer state:

```bash
curl -s http://<tv>:8001/api/v2/ | python3 -m json.tool
#   "developerMode": "1",
#   "developerIP":   "<the dev host IP>",
#   "PowerState":    "on"
```

So Developer Mode was on and pointed at the right host. A raw TCP probe showed
port **26101 accepted the connection but never answered the protocol
handshake** (`host:version` got no reply) — the listener was up but the session
layer was dead. The capability banner, once a connection _did_ succeed, confirms
this is a secure-protocol daemon:

```
secure_protocol:enabled
intershell_support:disabled
filesync_support:pushpull
cpu_arch:armv7   platform_version:9.0
```

### 7.3 Root cause — competing sdb servers on the host

The breakthrough came from `lsof`:

```bash
$ lsof -i :26099
java  …  localhost:56469->localhost:26099 (ESTABLISHED)   # Device Manager's sdb
sdb   …  *:26099 (LISTEN)                                  # another sdb server
sdb   …  localhost:26099->… (ESTABLISHED)
```

Three different sdb servers were live at once: the one embedded in **Device
Manager**, the one from **Tizen Studio**, and ad-hoc ones started by hand. They
fought over the single client channel; the winner left the TV-side session in a
state where new clients connect at TCP level but get no protocol response. This
matches the Apps2Samsung project's own fix (`ClearCompetingSdbServer`, PR #739):
Tizen tooling silently restarts its sdb server, so a one-time `kill-server` isn't
enough.

### 7.4 Fix

Reduce the host to **exactly one** sdb client, then connect once:

```bash
pkill -9 -f sdb
pkill -9 -f device-manager          # Device Manager keeps its own sdb alive
pkill -9 -f Certificate-manager
# one client only:
~/…/bin/sdb start-server
~/…/bin/sdb connect <tv>:26101
#   connected to <tv>:26101
~/…/bin/sdb devices
#   <tv>:26101   device   UE50CU8072UXXH
```

Connection succeeded instantly. The problem was never the TV.

### 7.5 Secondary facts worth recording

- **sdb client key** lives at `~/.tizen/sdbkey(.pub)`, not `~/.sdb/`. Toggling
  Developer Mode on the TV resets the key-authorisation whitelist, so the host's
  key has to be re-accepted after a toggle.
- **The daemon's enablement flag is read at boot.** Changing Developer Mode and
  then _re-opening the dialog_ can re-arm the broken state; the reliable recovery
  is: set it once, cold-boot, and connect without touching the dialog again
  (corroborated by Apps2Samsung issue #751).
- **DHCP lease rotation.** Across reboots the TV's IP moved (…71 → …69 → …66).
  Track it by MAC instead of guessing:
  ```bash
  arp -a | grep -i 'e0:3:6b:70:4e:bd'    # the set's wired NIC
  ```

---

## 8. Problem #2 — `tizen install` → _Load archive info fail_

### 8.1 Symptom

```
app_id[STREAMVLTsv.StreamVault] install start
app_id[STREAMVLTsv.StreamVault] install failed[118, -4],
       reason: Operation not allowed : :Load archive info fail
```

Identical failure whether driven through `tizen install` or the lower-level
package tool. Changing `config.xml` (profile name, `required_version`, adding
`<author>`, privileges) made **no** difference. "Load archive info" fails _before_
content is laid down — it is a manifest/packaging gate, not a runtime problem.

### 8.2 The decisive isolation test

Rather than keep mutating our package blind, borrow a **known-good** reference.
TizenBrew is an open-source (GPL-3.0) Tizen TV web app that is widely installed
on this exact firmware. Download its `.wgt`, **re-sign it with our own
certificate**, and install it:

```bash
# fetch the published .wgt, strip its signatures, re-sign with our profile
tizen package -t wgt -s streamvault-samsung      # over the reference content
tizen install -t UE50CU8072UXXH -n TizenBrewNextGeneration.wgt
#   install completed
#   Installed the package: Id(xvvl3S1bvH.TizenBrewStandalone)
```

**It installed.** That single result eliminated three whole hypotheses at once:
our certificate is valid, the firmware is not blocking third-party packages, and
the signing pipeline is correct. The defect was purely in **our** package.

### 8.3 Root cause — package id length

Diffing the two manifests, the operative difference was the identifier:

|                    | package id    | length | installs? |
| ------------------ | ------------- | ------ | --------- |
| reference          | `xvvl3S1bvH`  | **10** | yes       |
| StreamVault (orig) | `STREAMVLTsv` | 11     | no        |

Tizen requires the **package id to be exactly 10 alphanumeric characters**. An
11-character id is rejected at archive-info time with the misleading
"Operation not allowed" message. Regenerating with a conforming id fixed it:

```bash
python3 -c "import secrets,string; \
  print(''.join(secrets.choice(string.ascii_letters+string.digits) for _ in range(10)))"
#   AR6J1YmstG
```

```
app_id[AR6J1YmstG.StreamVault] install completed
Installed the package: Id(AR6J1YmstG.StreamVault)
Tizen application is successfully installed.
```

### 8.4 Manifest conventions adopted from the reference

Beyond the id length, the reference manifest also demonstrated the TV-specific
pieces that a plain Tizen web manifest omits, and these were folded into the
final `config.xml` (§6):

- `<tizen:app-control>` with the Samsung `eden_resume` operation (correct
  resume/launch semantics on the TV home).
- `<tizen:profile name="tv-samsung"/>` (not the generic `tv`).
- `<feature screen.size.all>`.
- `html5.4k.support` and `use.uwe` metadata (`prelaunch.support` was tried and
  dropped, §10.6).

### 8.5 Takeaways

- A failing custom package + a passing re-signed reference package is the fastest
  possible triangulation: it partitions "my artifact" from "my credentials /
  the device" in one step.
- "Operation not allowed / Load archive info fail" is Tizen's generic archive
  rejection. Treat it as "the manifest or packaging is malformed", not as a
  permissions problem.

---

## 9. The data layer: providers on the TV

The providers (StreamingCommunity, RaiPlay, the Aurora family, AnimeUnity) run
inside the TV app, compiled from `src/providers/` to WASM. The first versions
ran them in `tv/service`, an axum JSON service on the Mac that the TV called
over the LAN (and that macOS's application firewall blocked until the unsigned
binary was allowed with `socketfilterfw`). That made the TV useless without the
Mac, so the service was removed.

StreamingCommunity and AnimeUnity move domain often, so the apps read
`assets/js/domains.json` from this repository's `main` branch when they start
and on _Retry_, and every request to the providers waits for it (GitHub serves
it with a 5-minute cache): a new domain needs a commit, not a release. The copy
built into the app is used when the file cannot be fetched (5 s timeout) and
fills any site the file leaves out. Each site's address is then requested once
(same timeout): when it redirects to another host on the same scheme, as an old
domain does after a move, that host is used until the next start or _Retry_, so
the apps follow a move before `domains.json` catches up. On Android the host's
request proxy follows redirects itself, so it names the address it reached in
`x-streamvault-url`, which its `fetch` bridge turns into `Response.url`.

### 9.1 Why the providers can run in the webview

A CDP test from inside the installed widget fetched sites that send no CORS
headers: StreamingCommunity returned its 324 KB page, AnimeUnity and RaiPlay
answered 200, and Aurora accepted an `Authorization` header. The Tizen web
runtime does not apply CORS to an installed widget. Browser rules on headers
still apply: requests cannot set `Cookie`, `Referer` or `User-Agent`, and
responses do not expose `Set-Cookie`. RaiPlay, Aurora and StreamingCommunity's
catalogue do not need them; AnimeUnity's login flow did until its site was
rebuilt (gotcha 86), so it is in the desktop app only. vixcloud's embed page,
which StreamingCommunity's playback goes through, answers 403 without a
`Referer` (gotcha 48): the Android host sends the app's origin, and a local page
sends an empty one, so a Samsung TV fetches the embed page from a hidden frame
on vixcloud's own site (gotcha 64).

### 9.2 Making the providers build for WASM

- `JoinSet` → `futures::join_all`: there is no tokio runtime in the browser,
  and results now keep provider order.
- Retry back-off sleeps with `tokio::time::sleep` natively and `gloo-timers`
  on WASM. AnimeUnity, whose old login a TV cannot do (§9.1), is left out of
  the WASM build.
- A small `Http` wrapper applies the request timeout per request, because WASM
  `reqwest` has no client-level timeout. All providers share one client without
  a cookie store: StreamingCommunity serves its catalogue, search, title pages
  and player without cookies.
- `#[async_trait(?Send)]`: fetch futures are not `Send`, and nothing needed
  `Send` once the axum service was gone.

Verified natively against the live sites (catalogue, paging, search, seasons,
episodes, stream) and on the TV with nothing running on the Mac: catalogue (100
titles), multi-provider search (29 ranked results), a StreamingCommunity
episode at 1280×720 and a RaiPlay programme over HLS. The WASM grew from ~750 KB
to ~2.9 MB (HTML parser, regex) and loads from the package.

---

## 10. Remote navigation (10-foot UX)

The first installed build launched but was effectively **pointer-only**: the TV
remote's D-pad reached the header, OK did nothing, and the content grid was
unreachable. A TV app needs an explicit focus model. It lives in
`src/tv/remote.rs`, installed once when the app mounts. It listens in the
capture phase and stops the keys it handles, so the shared views' own keyboard
handlers (desktop shortcuts) never see a remote key twice.

### 10.1 Register the Samsung keys

Media keys are only delivered to the webview after the app registers them. The
bindings are typed `wasm-bindgen` imports (`tizen.tvinputdevice.registerKey`),
so outside Tizen they fail quietly instead of throwing:

```rust
for name in ["MediaPlayPause", "MediaPlay", "MediaPause",
             "MediaStop", "MediaRewind", "MediaFastForward"] {
    let _ = register_key(name);
}
```

Arrows, OK and Return are always delivered and cannot be registered.

### 10.2 Handle keys by **code**, not by name

On this Tizen webview the remote's **OK button arrives as `keyCode == 13` but
with an empty `key` string**, so a handler that matched on `event.key == "Enter"` silently did nothing. Keys are mapped code-first, name second (for
desktop-browser testing):

| Remote button                 | keyCode                | Browsing                                         | Player                                                             |
| ----------------------------- | ---------------------- | ------------------------------------------------ | ------------------------------------------------------------------ |
| Up / Down / Left / Right      | 38 / 40 / 37 / 39      | spatial focus move; past the slideshow's buttons, the previous or next title | seek 10 s on the progress bar, otherwise move between controls     |
| OK                            | 13                     | click focused element                            | play/pause on the progress bar, otherwise press the focused button |
| Return                        | 10009                  | history back; on Home back to the top, then exit | close the track menu, otherwise stop                               |
| Play/Pause, Play, Pause, Stop | 10252 / 415 / 19 / 413 |                                                  | transport                                                          |
| Rewind / Fast forward         | 412 / 417              |                                                  | seek 30 s                                                          |
| IME Done / Cancel             | 65376 / 65385          | submit / close search keyboard                   |                                                                    |

### 10.3 Spatial focus engine

There is no DOM tab-order that matches a 2-D grid, so focus moves geometrically. A
candidate must lie beyond the current element's centre in the pressed direction; the
distance along that axis is the edge gap (or the centre distance when the boxes overlap,
which keeps the Continue Watching ✕ reachable with Up but skipped by Right). The nearest
row wins, and in it the nearest element (`gap × 20 + cross gap`, then centre offset), so
from the fifth card of a row Up reaches a Continue Watching with a single title,
although nothing there is above that card. The navbar, which does not scroll, counts as
being at the top of the page. From it, Left and Right stay in it, because cards scrolled
behind it are at its height, and Down goes to what is on screen. The ranking is pure
Rust with unit tests (`remote.rs`). A move that enters a group (`role="group"`, the
season chips) from outside lands on its selected member (`aria-pressed`), the roving
focus of WAI-ARIA, so Up from the episodes reaches the season they belong to; a hero's
buttons are entered the same way, by _Play_. A card of Continue Watching and its ✕
scroll the page alike, by the card, and removing the last one moves the focus to the
first title of the next row.

Focus survives screen changes: navigating stores the focused element's `data-focus` key
in the history, Return restores it, and a `MutationObserver` gives focus to the first
`[data-focus]` element of the page whenever nothing is focused (_Play_ of the slideshow
at start-up and of a details page). _Done_ leaves the focus on the magnifier, so
something is always focused while the sites answer and Return from the results comes
back to the search bar; the first result takes it when it arrives, unless the focus has
moved meanwhile. On computers, going back to the results puts the cursor in the field. A
series' _Play_ is `aria-disabled`, not `disabled`, until its episodes load: it keeps the
focus, also when there are none, so the arrows always start from somewhere. Return on
Home first brings a scrolled catalogue back to the slideshow, so the navbar and the
search are one press away; only Return at the top leaves the app.

Home is StreamingCommunity's own: a slideshow of up to thirty trending titles that are
out (`billboard.rs`) and one row per slider (`shelf.rs`). The page brings the first
three rows; the next six are asked for near the bottom, so their posters do not delay
the slideshow's image at start-up. A row shows twenty titles and ends in _See all_,
which opens the category's page (`category_view.rs`): the whole grid, which asks for its
next 60 titles near the bottom. The slideshow has no timer in Rust: an empty element
(`billboard-timer`) has a CSS animation (of `opacity`, which costs no CPU; one without
keyframes runs on every frame) whose `animationend` turns the slide, so hover, keyboard
focus and scrolling pause it with `animation-play-state` and reduced motion removes it.
It starts once the slide's image has loaded or failed. On the TV the slideshow keeps
going while the remote is on it, so a press right after it turns by itself is for the
title that was there. A row's offset is kept by its title, because a page change
unmounts Home; Continue Watching starts over after playing something, which moves to its
front.

Nothing on the slideshow says which title is next or how many there are, by choice of
its owner. The arrows at the edges, and Left and Right on the keyboard, change the
title. With the remote the focus engine presses those arrows when it finds nothing on
that side, because a key may arrive without its name (§10.2). A held key turns one
title only: thirty in a row ask for more images than the site allows.
Both neighbours of the slide are loaded ahead. The old image stays under the new
one only if the new one is ready to fade in; otherwise the title's own poster,
blurred, holds its place, so a title never shows another title's image.

A row's arrows move it by whole cards (`turn_row.js`): `scrollLeft` goes to its final,
aligned value at once and the strip travels there with an additive `transform`
animation, so quick presses add up. The end comes from the strip's own width,
because a strip that is moving makes the row scroll further than it should. There is
no `scroll-snap`: WebKit snaps again on every layout change (gotcha 92).

Rows that fail are not lost: a batch of rows goes back to the end of its queue and a
category keeps the page it was asking for, and both are asked for again after ten
seconds, then twenty, up to once a minute, so an app left open does not flood a site
that is refusing requests and the rows come back soon after the network does. After
about nine minutes the app stops asking and the grey cards go away; leaving the category
and coming back starts over, and in a long one so does scrolling to its end. The mark at
the end of the grid is mounted again with every page to ask for (its `key`) and asks for
it if it is near the screen: a page that only repeats titles does not leave the category
stuck. It is taller while the grey cards show, so it does not leave the screen and come
back when they go, which would ask again by itself. Posters load lazily, because a
category can hold hundreds and the screen shows about eighteen.

While an image loads, its place is a neutral tile crossed by a soft light, and the
image fades in over it (`Art`, `FadeIn`). The light is a `transform`, so the page
spends no CPU on it, on screen or off; `content-visibility: auto`, meant to pause it
off screen, cost 13% of a core in WebKit. The TV and reduced motion show the tile still.

Cards are only the poster: name, year and score appear on focus or hover (and the
site in the search, which mixes them), and the name takes the image's place if it
never arrives. On computers the search
answers while you type, from three letters and 0.8 s after the last one; the old
results stay, dimmed, until the new ones come, and typing back to their search asks
for nothing. Enter does not wait, and on finished results it searches again, in case
a site had failed. On the TV the search waits for Done: with a remote every letter
takes longer than that pause, and one search is over twenty requests, sixteen of them
RaiPlay's.

### 10.4 Scroll the focus into view

Focus uses `preventScroll` and is followed by an instant scroll. When the
focused element would be on screen with the page at the top (the navbar, a
details hero with its Play button and season chips, the first catalogue rows),
the page goes to the top, so a title's header stays whole until focus moves
down to its episodes; anything further down is centred with
`scrollIntoView({ block: "center" })`. Smooth scrolling was measured and
dropped (§12.1).

### 10.5 Visible focus ring

At 3 m, a 3 px outline is invisible. Cards get a 3 px accent ring (6 px on the
TV after the ×2 viewport scale), a 6 % lift and a shadow; buttons and menu
options invert to the accent colour, while episode rows and primary buttons,
already accent, get the ring. The rules use `:focus-visible` in the shared
stylesheet: the TV's programmatic focus matches it, a mouse click on macOS does
not, so keyboard users on the desktop get the same feedback. The Continue
Watching card uses `:focus-within`, because a selector list containing `:has()`
is dropped whole by Chromium before 105. Focus changes are not animated
(`transition: none`, §12.1). On the TV only the focused element is ever filled
with the accent colour: primary buttons are neutral until focused (`tv.css`),
the active season is a white chip and the chosen menu option has accent-coloured
text, so exactly one element on screen reads as "selected by the remote". Sideways moves
stay in the focused row, so Right at the end of a row no longer jumps to the
search button.

### 10.6 App-lifecycle gotcha

`prelaunch.support=true` kept the web app **resident** between opens, so
re-opening the tile could show the previous build. The flag is now removed and
the TV deploy kills the running instance (`was_kill`) before installing and
launches with `was_execute`. This was _not_ why the remote failed (§10.7).

### 10.7 What actually broke — found with DevTools on the TV

`sdb shell 0 debug <app-id>` launches the widget with a Chrome DevTools port;
after `sdb forward tcp:<port> tcp:<port>` a small CDP client can read the DOM,
take screenshots and dispatch real key events. That showed two code defects:

1. **Clicks never changed the screen.** `App` called `AppState::new()` on every
   render and passed the result to `use_context_provider(|| state)`. The
   provider kept the first state, but `App` read its `screen` from a freshly
   created one (always `Home`). The navbar highlighted _Downloads_ while the
   content stayed on Home. Fix: `use_context_provider(AppState::new)`.
2. **Focus bounced back to the header.** `tv.css` added `position: relative`
   on `:focus`. The Continue Watching button is `position: absolute; inset: 0`,
   so focusing it collapsed it to 0×0; the engine then saw no current element
   and jumped to the first focusable (the logo). Fix: focus styles change only
   visual properties (ring, transform), never layout.

---

## 11. Playback and persistence on Tizen

### 11.1 HLS needs hls.js

StreamingCommunity/AnimeUnity streams are extension-less master playlists with
alternate audio groups and AES-128 segments served as `.html` / `text/html`.
Tizen's native `<video>` reports `canPlayType` "maybe" but either fails with
`MEDIA_ERR_SRC_NOT_SUPPORTED` or stalls at `readyState 0`. hls.js over MSE plays
them (verified: 1280×720, Italian/English audio, 37 subtitle tracks), because
every host involved answers `access-control-allow-origin: *`.

hls.js 1.7.4 is vendored (`assets/js/hls.min.js`, verified against the npm
`sha512` integrity, Apache-2.0) so playback never depends on a CDN; the TV and
the Windows app load it (§14.1). `assets/js/player.js` is the one player for
every device: Rust talks to it through a long-lived `document::eval` channel
(commands in, status and track events out), which works the same in the macOS
webview and in the TV's WASM. It attaches hls.js when present and plain `src`
otherwise (macOS plays HLS natively, and progressive files everywhere), starts
at the resume position, applies the audio/subtitle preference and retries a
fatal media error once before reporting it. Each `<video>` is its own Dioxus
component keyed by URL, so the session is detached exactly when the episode
changes or the player closes, and the last position is saved at that moment.

The Cast button follows the Remote Playback API: `video.remote.watchAvailability`
shows it while the macOS webview sees an AirPlay receiver, and `prompt()` opens
the AirPlay picker (verified in a `WKWebView` on a `dioxus://` page with native
HLS). Windows documents no URI for its Cast panel, so on Windows the button is
always shown and sends Win+K, which Microsoft documents as "Open Cast from Quick
Settings to connect to a display" (Windows 10: "Open the Connect quick action").

CDP screenshots show the video area white: the TV composites video on a
hardware plane underneath the web layer.

### 11.2 Continue Watching must use IndexedDB

`localStorage` on this webview is flushed only on a clean exit: a value written
15 s before `was_kill` was gone on the next launch, while the same value
survived Return → `application.exit()`. A TV can terminate a backgrounded app,
so Continue Watching is stored in IndexedDB with
`transaction(…, "readwrite", { durability: "strict" })`, which survived the
same forced kill. `tizen.preference` is not available to this widget.
Progress is written every 10 s of playback, on Return/Stop and when the app is
hidden. The IndexedDB data also survives `tizen install` of a new build.
Relaunching right after the app closes fails `indexedDB.open` with "Internal
error opening backing store" while the previous process still holds the
database lock, which left that session without Continue Watching;
`storage.js` retries the open for up to 5 s, and `boot.js` does the same for
the update store (§13.6). If the state still cannot be read, the app starts
from an empty one that it never writes over the stored one, and reads again
every 10 s; once that read succeeds, the session, with what it pulled from sync
and what it changed, is merged into the stored state. Its player settings are
left out when it never reached the sync server and settings were stored: they
started from the defaults, so one track pick would reset the stored subtitles
and speed. A language choice holds nothing to merge, so it is written even when
its read failed.

### 11.3 Tooling quirks

- `tizen run -p <pkg>` throws a `NullPointerException` against this TV
  (`appcmd_support:disabled`); `sdb shell 0 was_execute <app-id>` launches it.
- `sdb shell 0 debug` answers `closed` while the app is running; kill it first.
- The sdb channel can wedge mid-session (every `sdb shell` hangs). The §7.4
  recovery works: `sdb kill-server`, `start-server`, `connect`.
- The DevTools endpoint accepts one client at a time; a hung client blocks the
  rest.

---

## 12. Scrolling, tracks and sync

### 12.1 Catalogue scrolling: measure, then fix

Holding Down on the grid felt slow. A CDP harness on the TV (`requestAnimationFrame`
frame times + long tasks while sending Down every 120 ms) measured **15 fps, p90
133 ms, ~38 frames over 50 ms**. A Chromium trace showed the JS main thread idle
(the focus engine costs ~13 ms per key) and the compositor thread saturated
(`Draw`, `UpdateDrawProperties`, `PrepareTiles`). Only 4 layers existed, and the
posters are 200×300 WebP of ~10 KB, so neither layer count nor images were the
cause. Isolating one variable at a time, from the same start position:

| Variant                                                  | fps    | p90       |
| -------------------------------------------------------- | ------ | --------- |
| smooth scroll + focus transition (original)              | 15     | 133 ms    |
| instant scroll only                                      | 24     | 133 ms    |
| no focus transition only                                 | 15     | 133 ms    |
| instant scroll + transform-only transition               | 24     | 133 ms    |
| **instant scroll, no transitions (blurred shadow kept)** | **58** | **17 ms** |
| smooth scroll, any focus variant                         | 15     | 133 ms    |

The fix is instant `scrollIntoView` plus `* { transition: none !important }`
(the desktop stylesheet also animates cards). Verified after the change: 57–60
fps, p90 17 ms, no long tasks. `content-visibility: auto` was tried as well: it
cuts the cost of appending a catalogue page (style + layout 109 → 44 ms) but
drops navigation to 28 fps because every step renders new rows, so it was not
adopted. Appending a page still costs ~100 ms once per page.

### 12.2 Audio and subtitle tracks

The player controls (Down from the progress bar) are Play/Pause, Audio,
Subtitles and Next episode; Audio and Subtitles open a menu of the stream's
tracks, right above their own button. Computers add, on the right, what a mouse
needs and a remote already has: ten seconds back and forward, volume (also M), full
screen (also F or a double click) and the time under the pointer on the progress bar. The progress bar is the default focus and grows a scrubber thumb when
focused, so every focusable element in the player has visible feedback. No emoji
are used anywhere in the UI; the icons are SVG files in `assets/img/vector/`,
besides the score star, which is text. Selection is
stored as `PlayerPrefs` and applied to every title by `pick` in `player.js`;
macOS uses the same player and the same menus, so both devices choose tracks
identically. hls.js re-selects forced subtitles when the audio track changes;
`player.js` re-applies the chosen subtitle track after every audio switch, which
was verified on the TV (English audio + Italian subtitles from a preference
written by another device).

Seeking scrubs before it seeks. Each Left/Right (or Rewind/Fast forward) moves
`Player::scrub`, which the bar and the clock render in the same frame, and
restarts a 0.6 s timer; only when it fires does `player.js` set
`currentTime`, once. OK (play/pause) commits a pending scrub first, so playback
resumes from the chosen time; on macOS dragging the bar scrubs and releasing or
clicking it seeks at once. The scrub stays on screen until a status from the video
reports the new position, so a status already in flight cannot pull the bar
back. Measured on the TV: four presses 150 ms apart moved the bar 10 s each
within 40 ms while the video kept playing at 0:13, then the video jumped to
0:53 in one seek. The spinner follows `buffering` in `player.js`: before the
first `canplay` it is on, while paused it is off, and while playing it is on
only when the video is seeking or has less than `HAVE_FUTURE_DATA`. Before,
it was set by `waiting` and cleared only by `playing`, so a seek while paused
left it spinning until playback resumed.

Presses in the same direction while a scrub is pending continue it, and the
step doubles for every second the streak lasts, up to 16 times (10 s to 160 s
on the progress bar). A held key steps at most every 200 ms, so the speed
depends on how long the key is held, not on how fast the remote repeats it;
these are the defaults of Amazon's Vega TV seek bar with a step factor of 2
(`Streak` in `player.rs`). The middle of the screen shows the distance from
where the scrub started (`+30 s`, `−1:30`), not from the playing position,
which keeps moving until the seek and made the label drift. The last 20 s of an
episode (`watch::ending`, the margin after which Continue Watching moves on to
the next episode) start the next one while playing, announced on screen for the
ten seconds before, and `AppState::play` starts
every title at its Continue Watching position, so an episode or movie opened
from its page or from Downloads resumes instead of restarting.

### 12.3 Sync between macOS, TV and the browser userscript

The previous protocol stored one document (`watch`, `stamps`, `prefs`, `rev`)
and every client re-implemented a three-way merge with a snapshot, a ledger and
timestamps guessed from file mtimes (≈860 lines in Rust plus a JS copy). It is
replaced by a per-key last-writer-wins map:

- Each title (`watch:<provider>:<id>`) and the preferences (`prefs`) are
  records `{ value | null, at, device }`; `null` is a tombstone.
- A device sends its pending changes and the cursor of its last sync; the Apps
  Script applies them under its lock (newer `at` wins, ties by device id,
  timestamps clamped to server time + 60 s), assigns sequence numbers, and
  returns everything newer than the cursor plus the winners for the keys it
  received. Tombstones older than 90 days are pruned; a device whose cursor is
  older than the pruning answers with a full reset.
- The client engine is `sync::Replica`, shared by macOS and TV. A pending
  change the server has processed is resolved by the server's answer, so a
  clamped echo cannot win forever (a bug found by the conformance tests: JS
  serialises `10.0` as `10`, so comparing values could not detect the echo).
- A replica keeps at most 100 titles live (older ones become tombstones) and
  drops tombstones the server has acknowledged once they are older than the
  script's 90 days. It sends at most 500 changes per request, the script's
  limit, and keeps the rest pending for the next round. The script gives every
  document a random `id` (a document stored without one gets it on first use)
  and returns it with each answer. A replica remembers the last `id`; a
  different one means the document was wiped: the replica marks everything it
  holds as pending and restarts from sequence 0, so it uploads what it has and
  pulls the whole new document. Comparing sequences missed a wipe whenever the
  device's cursor was at or below the rebuilt document's sequence. Each request
  carries the `id` the device knows; a device of the same document whose cursor
  is past its sequence means an earlier copy was restored from Drive's version
  history, so the script gives the document a new `id` and every device
  rebuilds it the same way instead of resetting to the older values. An answer
  without an `id` (an older script) only resets. The userscript's replica
  follows the same rules.
- macOS and TV run the same loop (`sync::run`): the replica is the store
  itself (a JSON file on macOS, IndexedDB on the TV), pushed within 10 s when
  dirty, pulled every 60 s and whenever the app becomes visible. On first run
  the macOS app folds its old `continue_watching.json`/`player_prefs.json` into
  the replica and removes them. Userscript: the same replica in the userscript
  manager's storage (`GM_getValue`), shared by every StreamingCommunity domain;
  `localStorage` only under a manager without it.
- The server code is tested from Rust: `sync.rs` runs `google_apps_script.gs`
  under JavaScriptCore (the system `jsc` shell) and drives real replicas
  through it (migration, convergence, deletions, clock skew, pruning, a wiped
  document, the request limit, auth, and a Drive read failure or an unparseable
  file that must not overwrite the stored state).
- Verified end to end against a local server running the same `.gs`: a change
  from a simulated Mac reached the TV, the TV's progress and subtitle choice
  reached the server, and the userscript's store (run in Node) pulled both and
  pushed its own change back to the TV.

The deployed Apps Script must be updated to the new file. Older clients then
fail to sync without corrupting data, so update the macOS app and the
userscript at the same time. The old document is migrated on first use.

---

## 13. Android TV, Google TV, Fire TV and the autonomous deploy

The same web bundle runs on Android in a WebView, wrapped by one Java class
(`resources/tv/android/MainActivity.java`, with the redirects of its native
requests in `Redirects.java`, which `RedirectsTest.java` checks on a plain JDK)
and built without Gradle: `aapt2`
links the manifest, the icon (`assets/img/raster/logo_raster_small.png`), the
banner (`banner.xml`, a 320×180 dp layer list centring the icon on its own
background) and the bundle as assets, `javac` + `d8` compile the activity (D8
backports `Map.of` and `String.join` down to API 23), `zipalign` and `apksigner`
finish it with `~/.android/debug.keystore`, so every build updates the previous
one in place. Verified on Android TV emulators (Android 16 / WebView 143 and
Android 12 / WebView 91) driven with `adb shell input keyevent`.

### 13.1 Serving the bundle

`fetch()` refuses `file://` URLs whatever the WebView settings, and the
bundle loads its WASM with `fetch`. The page is therefore served from
`https://appassets.androidplatform.net` (the origin reserved for this by
`WebViewAssetLoader`) by `shouldInterceptRequest`, with explicit MIME types
(`application/wasm` keeps streaming compilation). IndexedDB works on that
origin and survives `adb install -r`.

### 13.2 CORS

Unlike a Tizen widget, the page is subject to CORS, and the sites send no CORS
headers. A probe page showed that `shouldInterceptRequest` receives every
CORS-mode request (`Origin` header), preflights included, and that an
intercepted response carrying `Access-Control-Allow-Origin` satisfies both
`fetch` and XHR. So the activity answers preflights itself and performs the
requests natively (`HttpURLConnection`, redirects followed by hand, 303 and
POST-on-301/302 turning into GET as `fetch` does), returning the response with
its own CORS headers in place of the site's. The WebView never exposes request
bodies, so a script inserted into `index.html` before the app wraps `fetch`: a
request with a body hands it (base64) to the activity through a
`@JavascriptInterface` and sends a one-time id header instead. Verified from
DevTools on a debuggable build: JSON and binary bodies, 302 and 307 redirects,
404 status, custom response headers, DNS failure (rejects like `fetch`) and
`AbortSignal` timeouts.

### 13.3 Remote and lifecycle

D-pad, OK and the media keys arrive as the same DOM keys as on Tizen. Back
does not: from Android 13 with target SDK 36 it never reaches the page or
`onBackPressed`, and the default callback moves the task to the background.
An `OnBackInvokedCallback` (and `onBackPressed` below API 33) dispatches a
cancelable `GoBack` key to the page instead; when the page does not cancel it
(not loaded yet, or a WebView too old to run it) the activity finishes, so
Back always leaves a blank app. On Home, where Tizen's `application.exit()` is
absent, the page leaves the key uncancelled, so the activity finishes. The page
is hidden when the activity stops, so playback pauses like on Tizen.

### 13.4 Web engine floor

`wasm-bindgen` keeps JS values in an `externref` table, so the WASM needs
reference types (Chromium 96). On WebView 91 the page stays blank. Building
with `-C target-cpu=mvp` does not help on stable Rust: the prebuilt `std`
still marks the module as using reference types and `wasm-bindgen` then fails
(`failed to find __wbindgen_externref_table_dealloc`). The deploy script reads
the TV's WebView version (`dumpsys webviewupdate`) and says when it must be
updated from the Play Store.

### 13.5 Finding the TV and installing everything

The deploy is the same crate built with the `deploy` feature (`src/deploy/`, run
by `scripts/install tv`), so it shares the version, `sync.json`'s location and
format, `reqwest` and `tokio` with the app and runs unchanged on macOS and
Windows. It tries a TCP connection to every address of the local networks (at
most a /22 per interface, 400 ms each, 200 at a time so the sockets stay under
macOS's default limit of 256 open files) on the ports that tell the TVs apart:
Samsung's control API (8001, then `OS: Tizen` from `/api/v2/`), ADB (5555) or
the Android TV remote service (6466), Roku's ECP (8060), LG's SSAP (3000 + 3001)
and Hisense's MQTT (36669). Android devices already on `adb` (USB, emulators)
are listed too. One TV is used directly; with several, it asks; `TV=<address>`
checks only that address.

Missing tools are installed without questions into a temporary folder: `dx` (the
release binary, avoiding the OpenSSL build of §3.3, with its own tools in
`DX_HOME`), a Temurin JDK and the Android command-line tools and packages (an
`ANDROID_HOME` that already has them is used as it is, and its `adb` always, so
a running adb server is never replaced). Samsung needs no tool at all (below).
When the run ends, also on an error, it stops the adb server it started and
removes all of it and the Rust target it added; `scripts/install` removes the
installer it downloaded, or the Rust toolchain it fetched to build one from a
clone. What only the owner can do is waited for, with instructions: Developer
Mode on Samsung (checked through port 8001, then `sdb`), debugging allowed on
Android (pairing code read from the terminal for wireless debugging), and the
Samsung account sign-in for a new TV's certificate.

Samsung installs need neither Tizen Studio (3 GB downloaded, installed and
removed on every run until 1.1.7) nor Java: the installer does in Rust what
TizenBrew does in JavaScript, after Samsung's own `webIDE-common-tizentv`.

- **sdb** (`tizen/sdb.rs`): the TV's port 26101 speaks the ADB wire protocol
  (24-byte little-endian header with a byte-sum checksum and the command's
  complement, `CNXN` with `host::`, no authentication or TLS). The shell
  commands `0 getduid` (the device id), `0 was_kill`,
  `0 vd_appinstall <app id> <path>`, `0 vd_appuninstall <app id>` and
  `0 was_execute` replace `tizen install`, `tizen uninstall` and `tizen run`;
  `sync:` with `SEND`, `DATA` (each within the payload size the TV announced),
  `DONE` and `QUIT` pushes the package to `/home/owner/share/tmp/sdk_tools/`. Every `WRTE` waits for its `OKAY`.
  `vd_appinstall` prints `install completed` or
  `install failed[…], reason: …`, then `spend time for wascmd is […]ms`, and
  closes.
- **Signing** (`tizen/widget.rs`): `author-signature.xml`, then
  `signature1.xml` over every file plus the author signature, with SHA-256
  references (URIs encoded as `encodeURIComponent` does, `/` included, as
  Samsung's signer writes them), the `#prop` object referenced through C14N
  1.1 and `SignedInfo` signed with RSA-SHA256 after exclusive C14N, which for
  XML this code writes itself is the element with the `xmldsig` namespace on
  it. The `#prop` digest is computed, not copied: it equals the constant in
  Samsung's signer (and TizenBrew's SHA-512 one). SHA-256 is the algorithm the
  W3C widget signature specification makes mandatory, so every Tizen release
  verifies it. Signature values and certificates are base64 in lines of 76
  characters (gotcha 45).
- **Certificate** (`tizen/certificate.rs`): the sign-in is that of
  Certificate Manager (`serviceID=v285zxnl3h`, redirect to
  `localhost:4794/signin/callback`, `code` = JSON with `access_token`,
  `userId` and `inputEmailID`). Two RSA-2048 keys give SHA-512 requests shaped
  like `keytool`'s (author `CN=StreamVault`; distributor `CN=TizenSDK` with the
  e-mail as IA5String and the SAN URIs `URN:tizen:packageid=` and
  `URN:tizen:deviceid=<DUID>`; both with a Subject Key Identifier) for
  `svdca.samsungqbe.com/apis/v3/authors` and `/distributors` (`platform=VD`,
  `privilege_level=Public`, `developer_type=Individual`). Samsung signs authors
  with _Samsung VD Author CA_ and distributors with _VD DEVELOPER Public CA
  Class_; both CA certificates come from Samsung's certificate extension 2.0.75
  and live in `resources/tv/tizen/`, so nothing is downloaded (TizenBrew
  downloads the 44 MB extension for them). The key and `[leaf, CA]` are stored
  as `author.p12` and `distributor.p12` with their password in
  `tv/tizen/<DUID>` of the app's own folder (`folders::local_dir()`, hidden on
  both systems), where a folder earlier versions left in
  `~/SamsungCertificate/streamvault-<DUID>` is moved; it is replaced only once
  both certificates arrived and are written in full beside it, and a store that
  cannot be read stops the install, naming the folder to delete, instead of
  silently making a new author key. Stores written by Tizen Studio's Java 8
  (3DES keys, RC2-40 certificates, SHA-1 MAC) still load, so TVs installed
  before keep their author and update in place. A certificate the TV rejects
  is renewed with the same author key: Tizen's `IsSameAuthor` (app-installers)
  compares only the author certificates' public keys, so the app still updates
  in place; a missing store gives a new key, and an app signed with another one
  is uninstalled before the install, after asking (gotcha 46). Both answers
  are PEM, as TizenBrew reads them; no device profile comes back to push.

All of it is Rust without C (`rsa`, `x509-cert`, `p12-keystore`, `zip` with
zlib-rs), so §14.2 holds. With the stores Tizen Studio left for the Samsung it
signed a package that OpenSSL verifies (both signatures, every digest), and on
2026-10-29 `scripts/install tv`'s path installed and launched 1.1.7 on the
Samsung with them: no Tizen Studio, Java or sign-in, and the app updated in
place. Its requests match `keytool`'s field for field.

LG webOS, VIDAA and Roku are reported and skipped (Titan OS exposes nothing to
probe for, and cannot run it either): installed webOS
apps cannot load module scripts from `file://` or make cross-site requests
(LG's answer is a hosted app, which would need a server), VIDAA and Titan OS
have no installs outside their stores, and Roku has no web engine.

### 13.6 Updating from the TV

A TV app cannot reinstall itself: installing a `.wgt` needs a platform
privilege that Samsung does not grant to developer certificates, and an APK
updating itself needs unknown sources and a published, signed APK. What
changes between versions is the web bundle, so that is what the TV updates.
A probe on the Tizen 9 set, over DevTools, confirmed every piece: `fetch` from
the widget to GitHub (redirects included), module scripts from `blob:` URLs
importing each other, the app's 3 MB WASM compiled from bytes in 42 ms, 4 MB
in IndexedDB, WebCrypto ECDSA P-256 and SHA-256 (the widget is a secure
context), and no Content-Security-Policy.

- `deploy.yml` runs on every push to `main` and does nothing when the release
  of the `Cargo.toml` version is already published. Otherwise it opens (or
  resumes) a draft release `v<version>`, a job per device attaches its files,
  and the last job publishes it as the latest release. The `tv` job builds the
  bundle; `scripts/bundle.sh tv` lists its files with their SHA-256 in
  `tv.json` and signs it as `tv.sig` with `TV_UPDATE_KEY` (converted from DER
  to the raw `r‖s` form WebCrypto verifies). It refuses a build with more than
  one WASM, since `dx` keeps old bundles in its output directory. Signed
  updates are what Tauri's updater requires ("This cannot be disabled"), with
  the public key in the app and the private key only where releases are built.
- The TV deploy replaces the module script of `index.html` with
  `boot.js`, which knows the installed version and entry. `boot.js` starts the
  stored update when its signature and hashes verify: hls.js as a classic
  `blob:` script, then the entry module with its WASM path replaced by a
  `blob:` URL. A first start is a trial; the app calls `streamvault.confirm()`
  once it has mounted, and an unconfirmed trial is discarded on the next
  launch. A store that stays unreadable after the retries of §11.2 starts the
  installed version, so storage never keeps the app from starting.
- The app checks `releases/latest/download/tv.json` when it starts and every
  hour after (relaunching resumes the widget, `reload="disable"`, so a check
  at start alone could miss a release for days); `install()` refuses a
  release whose `shell` is newer than `boot.js` and asks for a new installation
  from the computer.
- Verified in the browser with release requests answered over CDP by a signed
  1.1.2 bundle: the offer, refusals of a modified WASM, a bad signature and a
  newer shell (nothing stored), the install and confirmed restart, fallback
  after an unconfirmed start or a corrupted stored update, a newer
  installation replacing the download, and a store locked for a moment (the
  update starts) or never readable (the installed version starts).
- `tv/update.rs` runs `boot.js` under the same JavaScriptCore with an
  in-memory IndexedDB: a store locked by the closing app opens on a later
  attempt, one that never opens still starts the installed version, and only a
  trial start is confirmed.

---

## 14. Windows

### 14.1 The desktop app

The desktop module runs on Windows unchanged except for what `windows.rs` holds
next to `macos.rs`: File Explorer for _Show in_ (`explorer /select,"…"`, whose
exit code is 1 even when it works), `N_m3u8DL-RE.exe` and `ffmpeg.exe` from
`bin\` beside the executable or from `PATH`, console programs started with
`CREATE_NO_WINDOW` (the release build uses the Windows subsystem, so each
download would otherwise open a console window), hls.js, and the update: the app
runs `StreamVault-install-windows-x64.exe` instead of
`StreamVault-install-macos` and starts its own executable again, since Windows
needs no LaunchServices step (gotcha 34 is macOS only). WebView2 is Edge, which
unlike Chrome 142+ and the macOS web view plays no HLS itself, so the app
inlines hls.js into the page (`document::Script`, as the binary has no asset
folder) and `player.js` attaches it. hls.js fetches over CORS, and every stream
host answers `access-control-allow-origin: *` for the app's origin (checked for
vixcloud, which serves StreamingCommunity and AnimeUnity, and RaiPlay's CDN);
the same inlined script played a StreamingCommunity stream in the macOS app
(both audio tracks, 12 subtitle tracks, no error). A downloaded file is served
at `/media/<id>.<extension>`, so `player.js` still plays it natively: without
the extension hls.js took it for a playlist and failed with
`manifestParsingError`.

`scripts/install` is one file for both systems: bash runs its first half and
reads the PowerShell half as a heredoc, PowerShell reads the bash half as a
block comment (opened by the escaped `#` of the `echo` on line 2 and closed on
the heredoc line) and runs the rest. Each half takes `desktop` or `tv`,
downloads `StreamVault-install-macos` or `StreamVault-install-windows-x64.exe`
from the latest release into a temporary folder and runs it from the current
folder; from a clone, bash builds it with `cargo run` instead, fetching Rust
first when it is missing. Everything else is the installer in `src/deploy`,
for both devices and both systems, and the temporary folder goes when it ends.

The installer knows which of the two it is from `CARGO_MANIFEST_DIR`, which
`cargo run` sets and a downloaded binary lacks. Built from a clone, it builds
the app and the TV bundle from that source; downloaded, it fetches the files of
its own version from `releases/download/v<version>/`, so an installer always
installs the release it came with. The resources it packages (`Info.plist`, the
icons, `config.xml`, the Android manifest, `MainActivity.java`, the banner and
`boot.js`) are compiled into it, so it needs no source.

The `windows` job of `deploy.yml` builds `StreamVault-windows-x64.exe` and the
installer on `windows-latest` with MSVC and the C runtime linked statically
(`RUSTFLAGS`, with an explicit `--target` so build scripts are not affected), so
a clean Windows needs no Visual C++ redistributable. The `macos` job builds
`StreamVault-macos` and `StreamVault-install-macos` for arm64 and x86_64, joins
each pair with `lipo` and signs them ad hoc: files downloaded with `curl` or by
the installer carry no quarantine attribute, so Gatekeeper does not stop them
without a Developer ID. `build.rs` links
`resources/desktop/windows/AppIcon.ico`, the app logo
`assets/img/raster/logo_raster_small.png` at 16 to 256 px, as resource 32512,
which `dioxus-desktop` also loads for the window and taskbar icon;
`embed-resource` is a build dependency of the `desktop` feature only. Like
`resources/desktop/macos/AppIcon.icns`, which keeps the macOS icon shape, the
`.ico` is made again by hand when the logo changes. Before any release job, the
`test` job runs the tests on `macos-latest` (desktop, deploy and TV, the only
runner with JavaScriptCore) and `windows-latest` (desktop and deploy), plus the
plain-Java test of the Android redirects, on every push to `main`.

`install desktop` is `src/deploy/desktop/`. On macOS it takes the release
binary, assembles `StreamVault.app` (`Info.plist` with the `Cargo.toml`
version, the icon, FFmpeg and N_m3u8DL-RE 0.6.0 in `Resources/bin`), signs
it ad hoc and replaces the one in the current folder. Next to each tool it
writes the SHA-256 of the pinned download it came from, so an update keeps the
tools already installed and downloads them only when the pin changes. FFmpeg is 7.1 on x86_64
and 6.1.1 on arm64, the static build of `eugeneware/ffmpeg-static`: the newer
static arm64 builds need macOS 14 or later, and the app supports macOS 13. On Windows it installs
the WebView2 runtime when it is missing (its `pv` in the registry), the
executable, FFmpeg 7.1 (the gyan.dev essentials build) and
N_m3u8DL-RE 0.6.0 into `%LOCALAPPDATA%\Programs\StreamVault`, with a Start menu
shortcut (WScript.Shell) and a per-user uninstall entry (`reg add`); a running
executable is renamed aside, which Windows allows, so an update replaces it in
place; the name it gets is its own, so a later install while it still runs is
not blocked, and the next install removes it.

Both desktop apps check the latest release (`HEAD /releases/latest`, which
redirects to `/releases/tag/v<version>`) and update by downloading their
installer from it with `reqwest` and running it with `desktop`, from the folder
that holds the app; it takes seconds since nothing is compiled. No shell takes
part, and a file a program writes itself carries neither the quarantine
attribute nor the Mark of the Web, so neither Gatekeeper nor SmartScreen stops
it.

### 14.2 The TV deploy

The deploy (§13.5) is the same code on both computers. The released Windows
installer is built with MSVC by the `windows` job; built from a clone with
`stable-x86_64-pc-windows-gnu`, which links with its own linker, it needs
nothing of Visual Studio, which is also why the `deploy` feature compiles no C:
it uses `reqwest` with native TLS (SChannel on Windows, the Security framework
on macOS) where the app uses rustls with aws-lc, and the app's own dependencies
are optional behind the `app` feature. Archives are unpacked with the system
`tar` (bsdtar on both), and the Android tools are their `.bat`/`.exe` forms;
Samsung installs use no external tool on either.

## 15. Gotchas & lessons — quick reference

| #   | Symptom                                                      | Root cause                                                                                                                                                          | Fix                                                                                                            |
| --- | ------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| 1   | `cargo install dioxus-cli` fails                             | missing `pkg-config`; `openssl@3` unlinked                                                                                                                          | `brew install pkgconf openssl@3 && brew link openssl@3 --force`                                                |
| 2   | install fails, final log line unhelpful                      | real error is in the build-script stderr                                                                                                                            | capture full log, don't `tail -5`                                                                              |
| 3   | `sdb connect … failed` though Dev Mode on                    | multiple competing sdb servers on host                                                                                                                              | kill all sdb + Device Manager; keep exactly one                                                                |
| 4   | sdbd "dead" after Developer-Mode toggle                      | enable flag read at boot; dialog re-arms it                                                                                                                         | set once, cold-boot, connect without reopening                                                                 |
| 5   | TV unreachable after reboot                                  | DHCP moved its IP                                                                                                                                                   | resolve by MAC via `arp -a`                                                                                    |
| 6   | `install failed[-4] Load archive info fail`                  | package id ≠ 10 chars                                                                                                                                               | use a 10-char alphanumeric package id                                                                          |
| 7   | couldn't tell if cert/firmware at fault                      | —                                                                                                                                                                   | re-sign a known-good reference `.wgt`, install it                                                              |
| 8   | TV can't reach the dev service                               | macOS app firewall blocks inbound                                                                                                                                   | allow the binary via `socketfilterfw` (service later removed, §9)                                              |
| 9   | OK button does nothing                                       | OK = `keyCode 13`, empty `key` string                                                                                                                               | match on keyCode, not `key` name                                                                               |
| 10  | D-pad down "freezes"                                         | `focus()` doesn't auto-scroll                                                                                                                                       | `scroll_into_view` after every focus move                                                                      |
| 11  | rebuild looks identical on TV                                | resident app (`prelaunch.support`)                                                                                                                                  | flag removed; `was_kill` before install                                                                        |
| 12  | `.wgt` bloated / stale bundles                               | `dx` keeps old content-hashed assets                                                                                                                                | stage packaging from a clean directory                                                                         |
| 13  | OK "does nothing", screen never changes                      | `AppState::new()` called on every render                                                                                                                            | `use_context_provider(AppState::new)`                                                                          |
| 14  | focus jumps back to the header                               | `position: relative` on `:focus` collapses absolute buttons                                                                                                         | focus styles change visuals only                                                                               |
| 15  | HLS stalls / `MEDIA_ERR_SRC_NOT_SUPPORTED`                   | native player can't handle these playlists                                                                                                                          | hls.js over MSE (vendored)                                                                                     |
| 16  | Continue Watching lost after a kill                          | `localStorage` flushed only on clean exit                                                                                                                           | IndexedDB with `durability: "strict"`                                                                          |
| 17  | `tizen run` NullPointerException                             | CLI vs `appcmd_support:disabled`                                                                                                                                    | `sdb shell 0 was_execute <app-id>`                                                                             |
| 18  | every `sdb shell` hangs mid-session                          | wedged sdb channel                                                                                                                                                  | `sdb kill-server`, `start-server`, `connect`                                                                   |
| 19  | grid scrolling at 15 fps                                     | smooth scroll + animated focus re-raster every frame                                                                                                                | instant scroll, no transitions                                                                                 |
| 20  | wrong subtitles after audio change                           | hls.js re-selects forced subtitles                                                                                                                                  | re-apply the chosen subtitle track                                                                             |
| 21  | every dialog freezes after Return                            | `if let Some(x) = *signal.peek()` keeps the read guard alive through the block; writing the signal inside panics (`AlreadyBorrowed`) and a wasm panic stops the app | copy the value out of the signal before branching                                                              |
| 22  | TV useless without the Mac                                   | providers ran in a LAN service                                                                                                                                      | run the providers in the TV app; the widget is exempt from CORS (§9)                                           |
| 23  | Continue Watching empty after a quick relaunch               | the closing process still holds the IndexedDB lock                                                                                                                  | retry `indexedDB.open` for up to 5 s                                                                           |
| 24  | bar lags behind the remote, stream re-buffers on every press | each press seeked the video and the bar waited for its status                                                                                                       | scrub in Rust at once, seek once 0.6 s after the last press                                                    |
| 25  | spinner stuck after seeking while paused                     | `waiting` was cleared only by `playing`                                                                                                                             | buffering = first load, or playing and seeking / short of data                                                 |
| 26  | Android: WASM never loads from `file://`                     | `fetch` rejects the `file` scheme                                                                                                                                   | serve the bundle from `https://appassets.androidplatform.net`                                                  |
| 27  | Android: every provider request fails                        | CORS applies to the WebView page                                                                                                                                    | answer preflights and forward requests natively in `shouldInterceptRequest`                                    |
| 28  | Android: POST bodies missing                                 | the WebView does not expose them                                                                                                                                    | `fetch` wrapper hands the body to the activity, sends an id header                                             |
| 29  | Android: Back leaves the app                                 | Android 13+ back dispatch bypasses keys                                                                                                                             | `OnBackInvokedCallback` → `GoBack` key; the top of Home leaves it uncancelled                                  |
| 30  | `$version…` unbound in the script                            | bash 3.2 reads the UTF-8 ellipsis into the name                                                                                                                     | write `${version}…`                                                                                            |
| 31  | track menu stuck after Return on the TV                      | `document::eval` called from the remote's own key listener runs outside any Dioxus scope and panics                                                                 | focus through the device module, `web-sys` on the TV                                                           |
| 32  | first key after opening a series is lost                     | the focus observer saw only added nodes, and _Play_ was still disabled                                                                                              | _Play_ is `aria-disabled`: it takes the focus before its episodes load                                         |
| 33  | seek distance drifts while scrubbing                         | measured from the playing position, which keeps moving                                                                                                              | measure from where the scrub started                                                                           |
| 34  | the updated Mac app reopens behind the other windows         | the old app spawned its own binary, which skipped LaunchServices and inherited the old `XPC_SERVICE_NAME`; any process with that name crashes once the job is gone  | wait for the old app to quit, then `open -n` without the XPC variables                                         |
| 35  | the Windows app does not start on a clean PC                 | Rust's MSVC binaries load `vcruntime140.dll` by default                                                                                                             | link the C runtime statically (`+crt-static`)                                                                  |
| 36  | a console window per download on Windows                     | a GUI-subsystem app starting a console program gets it a new console                                                                                                | `CREATE_NO_WINDOW` for every child process                                                                     |
| 37  | Tizen's Java rejects a PKCS#12 ("password was incorrect")    | OpenSSL 3 protects it with PBKDF2 and an HMAC-SHA-256 MAC, which Java 8 cannot read                                                                                 | make the keys with Tizen Studio's own `keytool`                                                                |
| 38  | `tizen package` crashes asking for a password                | on macOS the profile passwords are in the login keychain (service `certificate-manager`), absent under another `HOME`                                               | run it with the user's `HOME`                                                                                  |
| 39  | the deploy cannot build on Windows without Visual Studio     | rustls with aws-lc (the app's TLS) compiles C                                                                                                                       | `deploy` uses native TLS and the GNU toolchain; app crates are optional                                        |
| 40  | the deploy misses TVs when run from Terminal                 | macOS gives a process 256 open files; 512 connections at once fail with `EMFILE`, which reads as closed                                                             | scan 200 at a time                                                                                             |
| 41  | a download reaches 100% at once, then takes minutes          | N_m3u8DL-RE draws one progress row per track in a 24-line panel; with 26 subtitle tracks the video and audio rows are cut off                                       | download the subtitles in a second run alongside                                                               |
| 42  | Windows: _No supported TV found_ behind a system proxy       | a system proxy, as many work PCs have, also gets the requests to the TV, and it cannot reach the home network                                                       | requests to the local network skip the proxy                                                                   |
| 43  | _Failed to get stream_ (410 Gone) in a Windows VM            | the embed link expires 10 s after it is issued; the first connection to vixcloud took longer (likely Windows' online revocation check, up to 10 s)                  | fetch a new link once when the embed page fails                                                                |
| 44  | a download fails now and then as its tracks finish           | with `--write-meta-json false` the tracks' shared temporary folder empties as they end; two tracks ending together both delete it and N_m3u8DL-RE crashes           | keep the default `meta.json`, which holds that folder until the run ends                                       |
| 45  | _Invalid format of certificate in signature_ (118, -12)      | the TV decodes `X509Certificate` with a line-based base64 reader; one 1,800-character line fails although XML allows it                                             | write signature values and certificates in lines of 76 characters                                              |
| 46  | _Author certificate not match_ (118, -11)                    | Tizen updates an app only from an author certificate with the same public key; this computer lost that key, or another one installed it                             | renew with the stored author key; without it, uninstall first                                                  |
| 47  | a download stays at 0% until it ends                         | from 0.6.0 (Spectre.Console 0.57) N_m3u8DL-RE writes each line break on its own, and its writer for piped output drops it: the rows of every redraw arrive glued    | read the output as it arrives; a row starts at `Vid `, `Aud ` or `Sub `                                        |
| 48  | _Failed to get stream_ (403) on every vixcloud title         | vixcloud's embed page answers 403 to a request with no `Referer`; any value passes, and the playlist, variants and segments do not check it                         | desktop sends the site as `Referer`, Android its origin; Samsung gotcha 64                                     |
| 49  | every device stops syncing, with nothing on screen           | an empty `streamvault_state.json` made `JSON.parse` throw; Apps Script turned that into an HTML page with status 200, which clients only log                        | an empty file counts as deleted; any other failure answers `ok: false`                                         |
| 50  | a download missing a track ends _Completed_                  | N_m3u8DL-RE prints `ERROR: Failed` but exits 0, so the exit code hid a lost track and the tracks left were muxed                                                    | only `INFO : Done` in its output counts as success                                                             |
| 51  | RaiPlay and Aurora cards stop resuming or removing           | `stable_hash` used all 64 bits; the Apps Script reads numbers as doubles, so ids above 2^53 came back rounded                                                       | hashed ids stay under 2^53; removal uses the stored key                                                        |
| 52  | the subtitles of a title ending in `...` vanish              | N*m3u8DL-RE rewrites `--save-name`: it collapses `..` and `__` and trims a leading `*`or`.`                                                                         | a constant save name; the app names the files after the video                                                  |
| 53  | a slow start erases Continue Watching on a TV                | a failed IndexedDB read looked like nothing saved, so the fresh state was written over the stored one                                                               | `storage.js` refuses to write a key it could not read                                                          |
| 54  | old cards fail: _Episode URL not found_                      | cutting ids to 53 bits changed every saved id, and most RaiPlay cards have no number of their own                                                                   | `key()` rebuilds a long id from the slug; a long episode id matches on the bits it kept, or on place and title |
| 55  | a saved episode queues one of another season                 | starting a saved file keeps the list Details shows, which can belong to another season                                                                              | `progress` and `finished` read that list only when it is the playing season                                    |
| 56  | queued downloads wait after a Windows update                 | Windows starts the new app before the old one exits, so the new one lost the download lock                                                                          | the claim is retried for ten seconds and passes on when the old app exits                                      |
| 57  | Aurora titles show no poster                                 | `image.url` points at a private S3 bucket; nove.tv asks its CloudFront image service, with the bucket and key in base64                                             | build that address from the same `url`: no request per result                                                  |
| 58  | a failed Windows update leaves no app                        | `replace` moves the old file aside first, and nothing put it back when the new one could not take its place                                                         | move it back, and name where it stays if that fails too                                                        |
| 59  | the website picks French subtitles for `en`                  | the userscript keeps its own copy of the language match, and it still found `en` inside `french`                                                                    | match whole words as `player.js` does; a test runs both copies                                                 |
| 60  | auto-advance skips an episode at the start of a season       | `first_episode` took whichever of two episodes sharing the lowest number came first, while `next_episode` orders them by id                                         | both order episodes by `sequence()`                                                                            |
| 61  | two windows download one title on a new install              | the lock was tried before the first save made the `state` folder; the failed open counted as holding it                                                             | make the folder first; a lock that still fails is logged                                                       |
| 62  | a slow TV start keeps nothing from that session              | the guard of gotcha 53 refused every save, because the state was read only once, at start                                                                           | read again every 10 s, then merge that session in, but not prefs it never had                                  |
| 63  | an old RaiPlay card opens a newer episode                    | the first card with the saved title and place won over a later card that kept the bits of the saved id                                                              | a card matching by id comes first, in `find_saved`                                                             |
| 64  | StreamingCommunity does not play on a Samsung TV             | a `file://` page sends an empty `Referer` whatever `fetch` or XHR asks for (measured on a TV), but the widget may script a frame from another site                  | fetch the embed page from a hidden frame on vixcloud's `robots.txt`                                            |
| 65  | the subtitle button reads _Subtitles:_ and nothing more      | WebKit adds a caption track found in the stream with no label or language, and with subtitles on and none in the chosen language the first track is picked          | a track with neither is named _Unknown_, as Safari names it                                                    |
| 66  | _Playback failed: fragLoadTimeOut_ in the middle of a film   | hls.js retries a timed-out segment only 4 times, with no wait, and audio, video and segmented subtitles share that count, so a stall of 30 to 50 s ends playback    | timeouts get `errorRetry`'s 1–8 s backoff and twice its tries, 6 for each                                      |
| 67  | two windows erase each other's Continue Watching             | every process saved its own copy of the state over the other's                                                                                                      | one app at a time; only a relaunch after an update waits for the lock (gotcha 56)                              |
| 68  | the phone resumes from before the last minute watched        | each save waited for the whole sync, and saves made meanwhile, the one on closing the tab included, were dropped                                                    | save locally at once and let the sync run behind it                                                            |
| 69  | an OVA resumes at another episode's time and plays its file  | an episode number the site gives as text took the episode's place in the list, which a real episode could have; progress and downloads matched episodes by number   | a number that cannot be read comes after the highest one; progress and downloads match the episode's id (`same_place`) |
| 70  | a finale left in its last seconds stays in Continue Watching | near the end only the loaded list was searched for the next episode; the next season was looked up only when the video ended                                        | near the end the saved episode finishes the same way as at the end |
| 71  | a second Windows install fails while StreamVault still runs  | the replaced executable kept the fixed name `StreamVault.old`, and Windows cannot overwrite a running one                                                           | each install sets the old copy aside under a name of its own and removes those left by earlier installs |
| 72  | a RaiPlay film opens as a series with no episodes            | the search learns film or series from one request per card; when it failed the card stayed a series, and details asked it for seasons                               | details read the programme page once and take the kind and the seasons from it |
| 73  | the TV stops offering updates after a network drop           | `boot.js` fetched with no time limit, so one stalled request held the hourly check and the install for the rest of the session                                      | every download is aborted after five minutes |
| 74  | a failed download says only _N_m3u8DL-RE exited: 1_          | N_m3u8DL-RE writes its errors to standard output, which was read only for progress                                                                                  | its `ERROR` lines are kept, once each, and added to the message |
| 75  | the TV scan finds an "Android TV" that is this computer      | the scan covered every address of each network, this computer's own included                                                                                        | the computer's own addresses are skipped |
| 76  | the TV refuses its update: _1.3.3 is not the update offered_ | the check stops once it finds a newer version and kept that one; a later release made the install refuse what the server now serves                                 | the install reads the latest release again and takes it when it is newer |
| 77  | the browser skips an episode that shares its number          | the userscript took the next higher number, the apps the next (number, id)                                                                                          | the userscript orders episodes like the apps |
| 78  | the first download after a launch fails now and then         | the launch cleanup read the work folders while deleting old ones, and could see a download that had just started                                                    | the folders to remove are listed before the app opens |
| 79  | _Downloaded_ opens an empty Downloads screen                 | the file was found on disk (another Mac, or a list set aside) but this Mac has no record of it                                                                      | a file known only on disk is shown in Finder or Explorer |
| 80  | offline, the search says _No results found_                  | every site failed, and the failures were only logged                                                                                                                | when a site fails and the others bring nothing, the search and Home show the error |
| 81  | the Android TV sync token shows in `ps`                      | the installer passed it to `adb shell am start` as an argument                                                                                                      | the token goes in a randomly named file the TV deletes as it reads it |
| 82  | a season finished in the browser stays in Continue Watching  | the watch page lists only its own season, so at a season's end the userscript found no next episode and wrote nothing                                               | the userscript loads the next season's page and queues its first episode, like the apps |
| 83  | settings back to defaults after setting up a new Mac         | a missing `config.json` was written with the defaults, even when iCloud had simply not downloaded it yet                                                            | the app never writes `config.json`; without one it uses the defaults |
| 84  | a giant play icon fills the Android TV player while it loads | Android's WebView paints its own 48 dp icon, stretched, on a `<video>` without a `poster`                                                                           | the player's `<video>` has a transparent `poster`                                                              |
| 85  | a title page shows a small poster card, not a full image     | some titles come with only a vertical poster, and the page drew it as a card                                                                                        | the poster fills the hero's height at the right edge and fades into the blurred art                            |
| 86  | AnimeUnity's search, episodes and playback answer 404        | the site was rebuilt: new addresses, no login, and the Italian dub is a version of the title, no longer a title of its own                                          | read the new `/api`; a dub is listed as _Title (ITA)_, with an id of its own (`DUBBED_IDS`)                    |
| 87  | an old Continue Watching item loses its image                | the image's full address is saved, and the site moves to a new domain every week or two; the old ones stop answering                                                | `moved_image` shows the same file from the site's current domain; what is saved stays as it was               |
| 88  | desktop: moving a row acts as if Home were back at the top   | Dioxus sends every desktop event as bubbling, `scroll` too, so a row's scroll also ran the page's handler                                                           | the row's `onscroll` calls `stop_propagation`                                                                 |
| 89  | turning the slideshow fast leaves another title's image      | the old image stayed under the new one until it loaded, and for good when the site refused it after many quick requests                                             | the old image stays only under one that is already loaded; the title's blurred poster covers the wait         |
| 90  | the pointer never hides over the video                       | Chromium skips the end of an animation that paints nothing, so `cursor` in keyframes stays as it was                                                                | the end of the controls' fade (`animationend`) sets `idle`, which hides the pointer; `wake` clears it       |
| 91  | the controls cover the subtitles                             | the browser draws them at the bottom of the video, where the controls are                                                                                           | they move up (`::-webkit-media-text-track-container`) until the controls fade (`idle`)                         |
| 92  | macOS: a row jumps back a little after its arrows move it    | the arrows stopped between two cards and WebKit applies `scroll-snap` again on the next layout change, 69 px away                                                  | no `scroll-snap`; the arrows stop on a card (`turn_row.js`)                                                   |
| 93  | the posters of Aurora's titles take 8 to 12 s                | its image service answers with the original format, PNG files of up to 1.2 MB at 600 px                                                                             | `toFormat: webp` in the request: 42 KB, 1.3 to 1.5 s                                                          |
| 94  | macOS: every poster is fetched at once, lazy or not          | WebKit starts the download as soon as `src` is set, and Dioxus sets the attributes in the order they are written                                                   | `loading` and `fetchpriority` go before `src`                                                                 |
| 95  | a title opens scrolled down                                  | every screen shared one scroll container, so a scroll of the last screen that arrived after the change was saved as the new one's                                  | each screen has its own: `content` keys its `main` by it, at the root, as Dioxus ignores a nested `key`       |
| 96  | a new search opens halfway down its results                  | a scroll of the last results that arrived after the answer was saved as the position of the new ones                                                               | the search forgets its position in an effect (`queue_effect`), once the new results are drawn                 |
| 97  | the top bar stays solid on a page that is at its top         | a new container starts at 0, so putting it at 0 sends no scroll event and the bar keeps what it had                                                                | `restore_scroll` sends the event itself                                                                       |
| 98  | TV: the page jumps to the slideshow when the ✕ is focused    | the ✕ is at the top of its card, so it alone fits on the screen with the page at its top, although its card does not                                               | the page is scrolled by the card, not by the ✕ (`reveal`)                                                     |
| 99  | TV: Return from a search goes to the slideshow               | _Done_ took the focus off the field before the page changed, so the history had nothing to give it back to                                                         | _Done_ moves it to the magnifier, which has a `data-focus` key                                                |
| 100 | TV: OK held on a title also plays it                         | the remote repeats a held key, and each repeat pressed whatever had the focus by then; a held Return left the app                                                  | only the arrows, Rewind and Fast forward repeat (`remote.rs`)                                                 |

---

## 16. Current status

**Done**

- One crate for every device: shared app state, views, player, providers,
  sync and assets; device modules only add what the device alone has.
- The TV app is standalone: providers, playback and sync run on the TV (§9).
- Signed `.wgt` installs, the **StreamVault tile with its logo appears in Smart
  Hub**, and the whole flow works with the remote, verified on the TV over
  DevTools: Home (Continue Watching + catalogue with infinite paging, before it
  had rows and a slideshow), search
  with the TV keyboard, movie and series details (seasons, episodes), playback
  with seek / pause / _Next episode_, resume from Continue Watching, Return
  history with focus restore, exit from Home, error state with Retry.
- Grid navigation at 60 fps; audio/subtitle selection; Continue Watching and
  preferences synced with macOS and the userscript (§12).
- Android TV, Google TV and Fire TV build from the same bundle; catalogue,
  search, details, HLS playback, remote, Back/exit and persistence verified
  on Android TV emulators (§13).
- The TV deploy finds the TV, installs every missing tool, waits for the
  TV-side steps and removes what it installed (§13.5); on macOS the Android
  build from an empty `HOME` was run through it, and the Samsung install runs
  without Tizen Studio: sdb, signing and `vd_appinstall` in Rust installed and
  launched 1.1.7 on the Samsung with its existing certificate.
- Installed TVs update themselves from the signed releases `deploy.yml`
  publishes (§13.6), verified on the Samsung with a signed test release and in
  the browser against the published v1.1.2.
- The desktop apps update from their update icon: they run the installer of
  the latest release (§14.1), and the Mac app reopens through LaunchServices
  once the old instance has quit (gotcha 34). On the Mac, against a local copy
  of a release, the update code fetched the installer, which installed a
  signed app with its tools and no quarantine in 10 s, and that app started;
  the relaunch was verified on its own.
- `scripts/install` runs the installer each release publishes (§14.1): the
  commands of the `macos` job, run on the Mac, gave a universal, signed app and
  installer whose two slices start, and the desktop and TV installs ran in
  release mode against a local copy of a release, without Rust and from an
  empty `HOME`.

**Open**

- A new Samsung certificate made without Tizen Studio (§13.5) has not been
  issued yet: its requests match `keytool`'s, but the sign-in needs the account
  owner and only the existing certificate was used on the TV.
- The Windows app and installer pass clippy and build from the Mac with the
  GNU cross toolchain (a GUI executable with the icon group 32512, and a
  console installer) and have run on Windows (gotchas 42 and 43); the
  `windows` and `macos` jobs of `deploy.yml` have published every release
  since v1.1.5. The inlined hls.js the Windows app streams with played in the
  macOS app, not yet in WebView2.
- The TV build leaves AnimeUnity out because its cookie-based login could not
  work under browser header rules (§9.1). The rebuilt site (gotcha 86) needs no
  login, but it has not been tried on a TV.
- Aurora accepts the realm token but answers 403 `access.denied.geoblocked`
  outside Italy, and its homepages carry no `X-REALM-DPLAY` token, so videos of
  that realm cannot play.
- Downloads stay a desktop feature.
- The interface is English or Italian: it follows the system language (else
  English), read with `sys-locale` (`navigator.languages` on the TV), until one
  is picked in the navbar's language menu; the pick stays on that device
  (`state/language.json` on computers, IndexedDB on TVs) and reloads the
  catalogue, the open details and the search. StreamingCommunity's catalogue,
  details and episodes follow it: every title and season page is read in that
  language, and opening a title refreshes its name and plot from it. Until a
  viewer picks an audio track, playback picks the interface language, then
  English, else keeps the stream's default; a pick is kept as before, and a
  picked language the stream lacks falls back to that order. The TV
  build, run in Chrome with each language as the browser's, showed home,
  search, details and player in that language, and the menu switched it by
  mouse and by remote keys and kept it across a reload; the Samsung's own
  language has not been read yet.

---

## 17. Reproducible command reference

```bash
# ── toolchain ───────────────────────────────────────────────────────────────
brew install pkgconf openssl@3 && brew link openssl@3 --force
OPENSSL_DIR=/opt/homebrew/opt/openssl@3 \
  PKG_CONFIG_PATH=/opt/homebrew/opt/openssl@3/lib/pkgconfig \
  cargo install dioxus-cli --locked --version \
  "$(sed -n '/^name = "dioxus"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)"
rustup target add wasm32-unknown-unknown

# ── one sdb client, connect by MAC-resolved IP ──────────────────────────────
pkill -9 -f sdb; pkill -9 -f device-manager
TV=$(arp -a | grep -i e0:3:6b:70:4e:bd | grep -oE '([0-9]+\.){3}[0-9]+' | head -1)
sdb start-server && sdb connect "$TV:26101" && sdb devices

# ── find the TV, install the tools, build, sign, install and launch ────────
scripts/install tv                   # asks when several TVs are found
TV=192.168.68.66 scripts/install tv

# ── Android: debug the page (debuggable builds only) ────────────────────────
adb forward tcp:9222 localabstract:webview_devtools_remote_$(adb shell pidof local.streamvault)

# ── debug on the TV (Chrome DevTools protocol) ──────────────────────────────
sdb shell 0 was_kill AR6J1YmstG.StreamVault
sdb shell 0 debug AR6J1YmstG.StreamVault      # → "… debug 1 port: <port>"
sdb forward tcp:<port> tcp:<port>             # then http://127.0.0.1:<port>/json
```

### Key facts

- **Device:** UE50CU8072UXXH · Tizen 9.0 · armv7l · device id `7XCI7KNS2VUXI`
- **sdb port:** 26101 · **control API:** 8001 (`/api/v2/`)
- **Package id:** `AR6J1YmstG` (exactly 10 chars — non-negotiable)
