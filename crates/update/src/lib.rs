//! Auto-update from GitHub Releases. No GPUI, so mobile can reuse the parts
//! that apply.
//!
//! Every release carries `latest.json` ([`Manifest`]: version, notes, one
//! installer per platform with its SHA-256) and `latest.json.minisig`, its
//! signature made with the `minisign` tool. The app is built with the
//! repository (`RUSTNOTES_REPO`) and the signing public key
//! (`RUSTNOTES_UPDATE_PUBKEY`); [`check`] reads the manifest of the latest
//! release, [`download`] fetches the installer and checks its hash, and
//! [`install`] starts the platform's way of replacing the app once it has
//! quit. Without a verified signature nothing is installed: the app only
//! links to the release page.
//!
//! HTTPS goes through the platform's TLS and trusted certificates, so
//! company proxies with their own certificate authority work as in a
//! browser.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The manifest's file name on each release.
pub const MANIFEST: &str = "latest.json";

/// What `latest.json` holds.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub pub_date: String,
    /// By [`platform_key`].
    pub platforms: BTreeMap<String, Asset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Asset {
    pub url: String,
    /// Lowercase hex.
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

/// How this copy of the app was installed, which decides how it updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// Windows installer (MSI): run the new MSI, which upgrades in place.
    Msi,
    /// macOS app bundle at this path: replaced by the one in the new DMG.
    Bundle(PathBuf),
    /// Linux AppImage at this path: replaced by the new file.
    AppImage(PathBuf),
    /// Linux `.deb` (needs the package manager): the download is opened.
    Deb,
    /// A build from source (`cargo run`): never replaced.
    Dev,
}

impl Install {
    /// Works out how the running executable was installed.
    pub fn detect(exe: &Path) -> Install {
        let text = exe.to_string_lossy();
        let in_target = exe.components().any(|c| c.as_os_str() == "target");
        if cfg!(windows) {
            return if in_target {
                Install::Dev
            } else {
                Install::Msi
            };
        }
        if cfg!(target_os = "macos") {
            return exe
                .ancestors()
                .find(|a| a.extension().is_some_and(|e| e == "app"))
                .map_or(Install::Dev, |b| Install::Bundle(b.to_path_buf()));
        }
        if let Some(image) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
            return Install::AppImage(PathBuf::from(image));
        }
        if !in_target && (text.starts_with("/usr/") || text.starts_with("/opt/")) {
            return Install::Deb;
        }
        Install::Dev
    }

    /// The key of this install's asset in [`Manifest::platforms`].
    pub fn platform_key(&self) -> Option<String> {
        let arch = std::env::consts::ARCH;
        let os = std::env::consts::OS;
        match self {
            Install::Msi => Some(format!("{os}-{arch}-msi")),
            Install::Bundle(_) => Some(format!("{os}-{arch}-dmg")),
            Install::AppImage(_) => Some(format!("{os}-{arch}-appimage")),
            Install::Deb => Some(format!("{os}-{arch}-deb")),
            Install::Dev => None,
        }
    }
}

/// The key of an asset for `os`, `arch` and package `kind` (`msi`, `dmg`,
/// `appimage`, `deb`), as the release workflow writes it.
pub fn platform_key(os: &str, arch: &str, kind: &str) -> String {
    format!("{os}-{arch}-{kind}")
}

/// Whether `candidate` is a newer version than `current` (`1.2.3`, an
/// optional `v`, and `-pre` releases before the release itself).
pub fn is_newer(candidate: &str, current: &str) -> bool {
    fn parse(v: &str) -> Option<(Vec<u64>, Option<String>)> {
        let v = v.trim().trim_start_matches('v');
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (v, None),
        };
        let nums = core
            .split('.')
            .map(|n| n.parse().ok())
            .collect::<Option<Vec<u64>>>()?;
        Some((nums, pre))
    }
    let (Some((a, apre)), Some((b, bpre))) = (parse(candidate), parse(current)) else {
        return false;
    };
    let len = a.len().max(b.len());
    let pad =
        |v: &[u64]| -> Vec<u64> { (0..len).map(|i| v.get(i).copied().unwrap_or(0)).collect() };
    match pad(&a).cmp(&pad(&b)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (apre, bpre) {
            (None, Some(_)) => true,
            (Some(x), Some(y)) => x > y,
            _ => false,
        },
    }
}

/// Checks `data` against a minisign `signature` (the `.minisig` file's
/// text) made with `public_key` (the base64 line of `minisign.pub`).
pub fn verify(data: &[u8], signature: &str, public_key: &str) -> Result<(), String> {
    let key = minisign_verify::PublicKey::from_base64(public_key.trim())
        .map_err(|e| format!("bad update key: {e}"))?;
    let sig = minisign_verify::Signature::decode(signature.trim())
        .map_err(|e| format!("bad signature: {e}"))?;
    key.verify(data, &sig, false)
        .map_err(|_| "the update's signature does not match".to_string())
}

pub fn parse_manifest(data: &[u8]) -> Result<Manifest, String> {
    serde_json::from_slice(data).map_err(|e| format!("bad {MANIFEST}: {e}"))
}

/// Where releases come from.
#[derive(Debug, Clone)]
pub struct Source {
    /// `owner/name` on GitHub.
    pub repo: String,
    /// minisign public key (base64); `None`: updates are only announced.
    pub public_key: Option<String>,
}

impl Source {
    /// The source this build was made for (`RUSTNOTES_REPO`,
    /// `RUSTNOTES_UPDATE_PUBKEY` at build time); `None` for builds without
    /// a repository, which never look for updates.
    pub fn built_in() -> Option<Source> {
        let repo = option_env!("RUSTNOTES_REPO").filter(|r| r.contains('/'))?;
        Some(Source {
            repo: repo.to_string(),
            public_key: option_env!("RUSTNOTES_UPDATE_PUBKEY")
                .filter(|k| !k.trim().is_empty())
                .map(str::to_string),
        })
    }

    fn latest(&self, file: &str) -> String {
        format!(
            "https://github.com/{}/releases/latest/download/{file}",
            self.repo
        )
    }

    /// The page of the latest release, for people to download by hand.
    pub fn release_page(&self) -> String {
        format!("https://github.com/{}/releases/latest", self.repo)
    }
}

/// A newer release than the running one.
#[derive(Debug, Clone)]
pub struct Available {
    pub manifest: Manifest,
    /// This install's installer, if the release has one.
    pub asset: Option<Asset>,
    /// The manifest's signature checked out against the built-in key.
    pub verified: bool,
}

impl Available {
    /// Whether it can be installed from the app (signed, with an
    /// installer for this install).
    pub fn installable(&self, install: &Install) -> bool {
        self.verified && self.asset.is_some() && *install != Install::Dev
    }
}

fn agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent(concat!("RustNotes/", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent()
}

fn fetch(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| e.to_string())
}

/// Looks for a release newer than `current`. `Ok(None)`: up to date.
pub fn check(
    source: &Source,
    current: &str,
    install: &Install,
) -> Result<Option<Available>, String> {
    let agent = agent();
    let data = fetch(&agent, &source.latest(MANIFEST), 1 << 20)?;
    let manifest = parse_manifest(&data)?;
    if !is_newer(&manifest.version, current) {
        return Ok(None);
    }
    let verified = match &source.public_key {
        Some(key) => {
            let sig = fetch(
                &agent,
                &source.latest(&format!("{MANIFEST}.minisig")),
                1 << 16,
            )?;
            let sig = String::from_utf8(sig).map_err(|_| "bad signature file".to_string())?;
            verify(&data, &sig, key)?;
            true
        }
        None => false,
    };
    let asset = install
        .platform_key()
        .and_then(|k| manifest.platforms.get(&k).cloned());
    Ok(Some(Available {
        manifest,
        asset,
        verified,
    }))
}

/// Checks a file's SHA-256 against `expected` (hex).
pub fn check_hash(path: &Path, expected: &str) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let got: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if got.eq_ignore_ascii_case(expected.trim()) {
        Ok(())
    } else {
        Err("the download is damaged (its checksum does not match)".into())
    }
}

/// Downloads `asset` into `dir` (its file name from the URL), reporting
/// (bytes so far, total) to `progress`, and checks its hash. Returns the
/// file.
pub fn download(asset: &Asset, dir: &Path, progress: &dyn Fn(u64, u64)) -> Result<PathBuf, String> {
    let name = asset
        .url
        .rsplit('/')
        .next()
        .filter(|n| !n.is_empty() && !n.contains(['\\', ':']) && *n != "..")
        .ok_or("bad download address")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    let part = dir.join(format!("{name}.part"));
    let response = agent().get(&asset.url).call().map_err(|e| e.to_string())?;
    let mut reader = response.into_body().into_reader();
    let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut buf = vec![0; 1 << 16];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        progress(done, asset.size);
    }
    out.sync_all().map_err(|e| e.to_string())?;
    drop(out);
    if let Err(e) = check_hash(&part, &asset.sha256) {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// What [`install`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Started {
    /// A helper waits for the app to quit, installs and starts it again:
    /// quit now.
    Quit,
    /// The package must be installed by the system (a `.deb`): open it.
    OpenFile(PathBuf),
}

/// Starts installing `file` for `install`: a helper process waits for the
/// running app (`pid`) to exit, replaces it and starts `exe` again.
pub fn install(install: &Install, file: &Path, exe: &Path, pid: u32) -> Result<Started, String> {
    use std::process::{Command, Stdio};
    let spawn = |cmd: &mut Command| {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| Started::Quit)
            .map_err(|e| e.to_string())
    };
    match install {
        Install::Dev => Err("builds from source are not updated".into()),
        Install::Deb => Ok(Started::OpenFile(file.to_path_buf())),
        Install::Msi => {
            // PowerShell strings: ' doubled.
            let q = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "''"));
            let script = format!(
                "Wait-Process -Id {pid} -ErrorAction SilentlyContinue; \
                 $p = Start-Process msiexec -ArgumentList '/i',('\"' + {msi} + '\"'),'/passive','/norestart' -Wait -PassThru; \
                 if ($p.ExitCode -eq 0) {{ Start-Process {exe} }}",
                msi = q(file),
                exe = q(exe),
            );
            spawn(Command::new("powershell").args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ]))
        }
        Install::Bundle(bundle) => {
            // Paths go in as arguments ($1…), never into the script text.
            let script = r#"
                while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
                mnt=$(mktemp -d) || exit 1
                hdiutil attach -nobrowse -readonly -mountpoint "$mnt" "$2" || exit 1
                app=$(find "$mnt" -maxdepth 1 -name '*.app' | head -n 1)
                if [ -n "$app" ] && ditto "$app" "$3.new"; then
                    rm -rf "$3.old"
                    mv "$3" "$3.old" && mv "$3.new" "$3" && rm -rf "$3.old"
                fi
                hdiutil detach "$mnt" -quiet
                open "$3"
            "#;
            spawn(Command::new("/bin/sh").args([
                "-c",
                script,
                "update",
                &pid.to_string(),
                &file.to_string_lossy(),
                &bundle.to_string_lossy(),
            ]))
        }
        Install::AppImage(image) => {
            let script = r#"
                while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
                chmod +x "$2" && mv -f "$2" "$3" && exec "$3"
            "#;
            spawn(Command::new("/bin/sh").args([
                "-c",
                script,
                "update",
                &pid.to_string(),
                &file.to_string_lossy(),
                &image.to_string_lossy(),
            ]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("v1.0.0", "0.9"));
        assert!(is_newer("1.0.0", "1.0.0-beta.2"));
        assert!(is_newer("1.0.0-rc.1", "1.0.0-beta.2"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("garbage", "0.1.0"));
    }

    #[test]
    fn signatures_are_checked() {
        // minisign-verify's documentation example (prehashed, as minisign
        // signs by default).
        let key = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        let sig = "untrusted comment: signature from minisign secret key
RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=
trusted comment: timestamp:1633700835\tfile:test\tprehashed
wLMDjy9FLAuxZ3q4NlEvkgtyhrr0gtTu6KC4KBJdITbbOeAi1zBIYo0v4iTgt8jJpIidRJnp94ABQkJAgAooBQ==";
        assert_eq!(verify(b"test", sig, key), Ok(()));
        assert!(verify(b"Test", sig, key).is_err());
        assert!(verify(b"test", "nonsense", key).is_err());
    }

    #[test]
    fn manifests_parse_and_hashes_check() {
        let m = parse_manifest(
            br#"{"version":"0.2.0","notes":"Fixes","platforms":{
                "windows-x86_64-msi":{"url":"https://x/RustNotes-0.2.0.msi","sha256":"ab","size":3}}}"#,
        )
        .unwrap();
        assert_eq!(m.version, "0.2.0");
        assert_eq!(m.platforms["windows-x86_64-msi"].size, 3);
        assert_eq!(
            platform_key("windows", "x86_64", "msi"),
            "windows-x86_64-msi"
        );
        assert!(parse_manifest(b"{}").is_err());
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("f");
        std::fs::write(&f, b"abc").unwrap();
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(check_hash(&f, sha), Ok(()));
        assert!(check_hash(&f, "00").is_err());
    }

    #[test]
    fn installs_are_detected() {
        assert_eq!(
            Install::detect(Path::new("/home/a/RustNotes/target/debug/rustnotes-app")),
            Install::Dev
        );
        if cfg!(windows) {
            assert_eq!(
                Install::detect(Path::new("C:\\Program Files\\RustNotes\\rustnotes-app.exe")),
                Install::Msi
            );
            assert_eq!(
                Install::Msi.platform_key().unwrap(),
                format!("windows-{}-msi", std::env::consts::ARCH)
            );
        }
        assert_eq!(Install::Dev.platform_key(), None);
    }
}
