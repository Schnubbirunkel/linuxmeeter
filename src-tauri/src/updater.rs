//! In-app updates from this fork's GitHub releases.
//!
//! Two channels: "stable" (the numbered releases, compared by version) and
//! "edge" (the rolling pre-release every push to main refreshes, compared by
//! commit — each platform has its own `linuxmeeter-edge-<platform>.sha` so a
//! half-finished CI run never offers a package that is not there yet).
//!
//! Installing downloads the package for this system (Arch: .pkg.tar.zst,
//! Debian: .deb), checks GitHub's SHA-256 digest, installs it through pkexec
//! (the desktop's password prompt), and restarts the app.
//!
//! What gets installed as root is pinned down on this side, not taken on
//! trust from the webview that passes the `Asset` back in: the URL must be a
//! download of this repository, the name a package for this system, and the
//! digest is required. The digest is checked twice — once after the download,
//! and again *as root* on a root-owned copy right before the package manager
//! runs, so the file in the user's cache cannot be swapped while the password
//! prompt is open.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const REPO: &str = "Schnubbirunkel/linuxmeeter";
const USER_AGENT: &str = concat!("linuxmeeter-updater/", env!("CARGO_PKG_VERSION"));

/// What this binary is: set by build.rs from CI (or git for local builds).
pub const BUILD_SHA: &str = env!("LM_BUILD_SHA");
pub const BUILD_VERSION: &str = env!("LM_BUILD_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Edge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Arch,
    Debian,
    Unsupported,
}

impl Platform {
    pub fn detect() -> Self {
        let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        Self::from_os_release(&text)
    }

    fn from_os_release(text: &str) -> Self {
        let mut ids = String::new();
        for line in text.lines() {
            if let Some(v) = line
                .strip_prefix("ID=")
                .or_else(|| line.strip_prefix("ID_LIKE="))
            {
                ids.push(' ');
                ids.push_str(&v.trim_matches('"').to_lowercase());
            }
        }
        let has = |id: &str| ids.split_whitespace().any(|w| w == id);
        if has("arch") {
            Platform::Arch
        } else if has("debian") || has("ubuntu") {
            Platform::Debian
        } else {
            Platform::Unsupported
        }
    }

    fn edge_asset(self) -> Option<&'static str> {
        match self {
            Platform::Arch => Some("linuxmeeter-edge-x86_64.pkg.tar.zst"),
            Platform::Debian => Some("linuxmeeter-edge_amd64.deb"),
            Platform::Unsupported => None,
        }
    }

    fn edge_sha_asset(self) -> Option<&'static str> {
        match self {
            Platform::Arch => Some("linuxmeeter-edge-arch.sha"),
            Platform::Debian => Some("linuxmeeter-edge-debian.sha"),
            Platform::Unsupported => None,
        }
    }

    /// Is this release asset the package for this system (stable releases)?
    fn matches_stable_asset(self, name: &str) -> bool {
        !name.contains("-edge")
            && match self {
                Platform::Arch => name.ends_with("-x86_64.pkg.tar.zst"),
                Platform::Debian => name.ends_with("_amd64.deb"),
                Platform::Unsupported => false,
            }
    }
}

/// The result of a check, as the settings panel shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub channel: Channel,
    pub platform: Platform,
    pub current_version: String,
    pub current_sha: String,
    /// Newer than what is running.
    pub available: bool,
    /// Version (stable) or "<version> (<short sha>)" (edge) on offer.
    pub latest: String,
    pub release_url: String,
    /// What install() downloads; None when there is nothing for this system.
    pub asset: Option<Asset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub name: String,
    pub url: String,
    /// "sha256:<hex>" from GitHub, when it provides one.
    pub digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

/// Larger than any package we ship by an order of magnitude; stops a bad
/// answer from filling memory.
const MAX_DOWNLOAD: usize = 256 * 1024 * 1024;

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        // GitHub redirects downloads to its CDN; never follow one to http.
        .https_only(true)
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())
}

/// "0.4.1", "0.4.1.r312", "v0.5.0" -> [0, 4, 1] (the release part only).
pub fn version_key(v: &str) -> Vec<u64> {
    let v = v.trim().trim_start_matches('v');
    let base = v
        .split(['.', '+', '-'])
        .take_while(|p| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty());
    base.map(|p| p.parse().unwrap_or(0)).collect()
}

pub async fn check(channel: Channel) -> Result<UpdateInfo, String> {
    let platform = Platform::detect();
    let http = client()?;
    let releases: Vec<GhRelease> = http
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases?per_page=30"
        ))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("could not reach GitHub: {e}"))?
        .error_for_status()
        .map_err(|e| format!("GitHub answered with an error: {e}"))?
        .json()
        .await
        .map_err(|e| format!("unexpected answer from GitHub: {e}"))?;

    let mut info = UpdateInfo {
        channel,
        platform,
        current_version: BUILD_VERSION.to_string(),
        current_sha: BUILD_SHA.to_string(),
        available: false,
        latest: String::new(),
        release_url: format!("https://github.com/{REPO}/releases"),
        asset: None,
    };

    match channel {
        Channel::Stable => {
            let Some(rel) = releases
                .iter()
                .find(|r| !r.draft && !r.prerelease && r.tag_name != "edge")
            else {
                return Ok(info);
            };
            info.latest = rel.tag_name.trim_start_matches('v').to_string();
            info.release_url = rel.html_url.clone();
            info.available = version_key(&rel.tag_name) > version_key(BUILD_VERSION);
            info.asset = rel
                .assets
                .iter()
                .find(|a| platform.matches_stable_asset(&a.name))
                .map(to_asset);
        }
        Channel::Edge => {
            let Some(rel) = releases.iter().find(|r| r.tag_name == "edge") else {
                return Ok(info);
            };
            info.release_url = rel.html_url.clone();
            let (Some(pkg), Some(sha_name)) = (platform.edge_asset(), platform.edge_sha_asset())
            else {
                return Ok(info);
            };
            let Some(sha_asset) = rel.assets.iter().find(|a| a.name == sha_name) else {
                return Ok(info);
            };
            // "<commit> <version>"
            let text = http
                .get(&sha_asset.browser_download_url)
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|e| format!("could not read the edge build info: {e}"))?
                .text()
                .await
                .map_err(|e| e.to_string())?;
            let mut parts = text.split_whitespace();
            let sha = parts.next().unwrap_or_default().to_string();
            let version = parts.next().unwrap_or_default().to_string();
            info.latest = format!("{version} ({})", sha.get(..7).unwrap_or(&sha));
            info.available = !sha.is_empty() && sha != BUILD_SHA;
            info.asset = rel.assets.iter().find(|a| a.name == pkg).map(to_asset);
        }
    }
    if info.asset.is_none() {
        info.available = false;
    }
    Ok(info)
}

fn to_asset(a: &GhAsset) -> Asset {
    Asset {
        name: a.name.clone(),
        url: a.browser_download_url.clone(),
        digest: a.digest.clone(),
    }
}

fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache")
        })
        .join("linuxmeeter")
}

/// Is `asset` something this updater may hand to the package manager? The
/// webview passes it back to `install_update`, so it is checked here rather
/// than trusted: a download of this repository's releases, named like a
/// package for `platform`, with a SHA-256 digest. Returns the digest's hex.
pub fn validate_asset(platform: Platform, asset: &Asset) -> Result<String, String> {
    let name = asset.name.as_str();
    let plain = !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'));
    let for_platform = platform.edge_asset() == Some(name) || platform.matches_stable_asset(name);
    if !plain || !for_platform {
        return Err(format!(
            "{name} is not a linuxmeeter package for this system"
        ));
    }
    let prefix = format!("https://github.com/{REPO}/releases/download/");
    let tag = asset
        .url
        .strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix(&format!("/{name}")));
    let tag_ok = tag.is_some_and(|t| {
        !t.is_empty()
            && !t.starts_with('.')
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
    });
    if !tag_ok {
        return Err("the update does not come from linuxmeeter's GitHub releases".into());
    }
    let want = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or("this release has no checksum to verify the download against; download it from the releases page")?;
    Ok(want.to_ascii_lowercase())
}

/// Download the package, check its digest, and install it with pkexec.
/// `progress(text)` reports each step.
pub async fn install(
    platform: Platform,
    asset: &Asset,
    progress: impl Fn(&str),
) -> Result<(), String> {
    if platform == Platform::Unsupported {
        return Err("updates can be installed on Arch and Debian; download the package from the releases page".into());
    }
    if platform != Platform::detect() {
        return Err(
            "this update is for a different system; download the package from the releases page"
                .into(),
        );
    }
    let want = validate_asset(platform, asset)?;
    if !Path::new(PKEXEC).is_file() {
        return Err("pkexec (polkit) is needed to install updates; install polkit or update from the releases page".into());
    }

    progress("Downloading…");
    let bytes = download_verified(asset).await?;
    let dir = private_dir(&cache_dir())?;
    let path = dir.join(&asset.name);
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut f| f.write_all(&bytes))
        .map_err(|e| e.to_string());
    if let Err(e) = written {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }

    progress("Installing… (enter your password)");
    let status = install_command(platform, &path, &want).status();
    let _ = std::fs::remove_dir_all(&dir);
    let status = status.map_err(|e| format!("could not start the installer: {e}"))?;
    match status.code() {
        Some(0) => Ok(()),
        // pkexec: 126 = not authorized / dialog dismissed, 127 = no agent.
        Some(126) => Err("installation cancelled".into()),
        Some(127) => {
            Err("no password prompt available (polkit agent); update from the releases page".into())
        }
        Some(EXIT_CHECKSUM) => {
            Err("the package changed on disk before it was installed; nothing was installed".into())
        }
        Some(EXIT_NO_TOOL) => Err("the package manager was not found".into()),
        _ => Err(format!("the package manager failed ({status})")),
    }
}

/// A fresh directory only this user can enter, under `parent`.
fn private_dir(parent: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    let dir = parent.join(format!("update-{}", hex(&b)));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    Ok(dir)
}

/// The asset's bytes, checked against its SHA-256 digest (required).
pub async fn download_verified(asset: &Asset) -> Result<Vec<u8>, String> {
    let mut resp = client()?
        .get(&asset.url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("download failed: {e}"))?;
    if resp
        .content_length()
        .is_some_and(|n| n > MAX_DOWNLOAD as u64)
    {
        return Err("download failed: the file is unexpectedly large".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("download failed: {e}"))?
    {
        if bytes.len() + chunk.len() > MAX_DOWNLOAD {
            return Err("download failed: the file is unexpectedly large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    verify_digest(&bytes, asset.digest.as_deref())?;
    Ok(bytes)
}

/// `digest` is GitHub's "sha256:<hex>"; anything else (or none) is refused.
fn verify_digest(bytes: &[u8], digest: Option<&str>) -> Result<(), String> {
    let want = digest
        .and_then(|d| d.strip_prefix("sha256:"))
        .ok_or("this release has no checksum to verify the download against; download it from the releases page")?;
    if hex(&Sha256::digest(bytes)).eq_ignore_ascii_case(want) {
        Ok(())
    } else {
        Err("the download is damaged (checksum mismatch); try again".into())
    }
}

const PKEXEC: &str = "/usr/bin/pkexec";
const SH: &str = "/bin/sh";
const EXIT_CHECKSUM: i32 = 3;
const EXIT_NO_TOOL: i32 = 4;

/// Runs as root under pkexec (which resets PATH and the environment).
/// $1 = the downloaded file, $2 = its expected SHA-256, $3 = arch|debian.
/// Copies the file into a root-only directory, checks the digest on that
/// copy, and installs the copy — the user-owned original is never read by
/// the package manager.
const INSTALL_SCRIPT: &str = r#"set -eu
src=$1; want=$2; kind=$3
case $kind in
  arch) tool=pacman ;;
  debian) tool=apt-get ;;
  *) exit 2 ;;
esac
command -v "$tool" >/dev/null 2>&1 || exit 4
umask 077
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
pkg=$dir/${src##*/}
cp -- "$src" "$pkg"
got=$(sha256sum -- "$pkg")
got=${got%% *}
[ "$got" = "$want" ] || exit 3
chmod 755 "$dir"
chmod 644 "$pkg"
case $kind in
  arch) pacman -U --noconfirm "$pkg" ;;
  debian) DEBIAN_FRONTEND=noninteractive apt-get install -y --allow-downgrades "$pkg" ;;
esac
"#;

/// `pkexec /bin/sh -c INSTALL_SCRIPT linuxmeeter-update <file> <sha256> <kind>`.
/// Absolute paths: pkexec looks a bare program name up in the *caller's*
/// PATH, where a user-writable directory may come first.
fn install_command(platform: Platform, path: &Path, sha256: &str) -> std::process::Command {
    let kind = match platform {
        Platform::Arch => "arch",
        _ => "debian",
    };
    let mut c = std::process::Command::new(PKEXEC);
    c.args([SH, "-c", INSTALL_SCRIPT, "linuxmeeter-update"])
        .arg(path)
        .args([sha256, kind]);
    c
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The binary to start after an update. Once the package manager has
/// replaced it, /proc/self/exe reads "<path> (deleted)".
pub fn exe_after_update() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/bin/linuxmeeter"));
    let s = exe.to_string_lossy();
    match s.strip_suffix(" (deleted)") {
        Some(p) => PathBuf::from(p),
        None => exe,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_release_part() {
        assert!(version_key("0.5.0") > version_key("0.4.1.r312"));
        assert!(version_key("v0.4.10") > version_key("0.4.9"));
        assert_eq!(version_key("0.4.1.r312"), version_key("0.4.1"));
        assert_eq!(version_key("0.4.1+r5"), vec![0, 4, 1]);
    }

    #[test]
    fn platforms_from_os_release() {
        assert_eq!(Platform::from_os_release("ID=arch\n"), Platform::Arch);
        assert_eq!(
            Platform::from_os_release("ID=cachyos\nID_LIKE=arch\n"),
            Platform::Arch
        );
        assert_eq!(Platform::from_os_release("ID=debian\n"), Platform::Debian);
        assert_eq!(
            Platform::from_os_release("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n"),
            Platform::Debian
        );
        assert_eq!(
            Platform::from_os_release("ID=fedora\n"),
            Platform::Unsupported
        );
    }

    #[test]
    fn stable_assets_skip_edge_and_other_platforms() {
        assert!(Platform::Arch.matches_stable_asset("linuxmeeter-0.4.1.r3-1-x86_64.pkg.tar.zst"));
        assert!(!Platform::Arch.matches_stable_asset("linuxmeeter-edge-x86_64.pkg.tar.zst"));
        assert!(!Platform::Arch.matches_stable_asset("linuxmeeter_0.4.1_amd64.deb"));
        assert!(Platform::Debian.matches_stable_asset("linuxmeeter_0.4.1+r3_amd64.deb"));
        assert!(!Platform::Debian.matches_stable_asset("linuxmeeter-0.4.1-x86_64.tar.gz"));
    }

    fn asset(name: &str, url: &str, digest: Option<&str>) -> Asset {
        Asset {
            name: name.into(),
            url: url.into(),
            digest: digest.map(String::from),
        }
    }

    const DL: &str = "https://github.com/Schnubbirunkel/linuxmeeter/releases/download";

    fn good_digest() -> String {
        format!("sha256:{}", "aB".repeat(32))
    }

    #[test]
    fn genuine_assets_pass_validation() {
        let d = good_digest();
        let a = asset(
            "linuxmeeter-edge-x86_64.pkg.tar.zst",
            &format!("{DL}/edge/linuxmeeter-edge-x86_64.pkg.tar.zst"),
            Some(&d),
        );
        assert_eq!(validate_asset(Platform::Arch, &a).unwrap(), "ab".repeat(32));
        let a = asset(
            "linuxmeeter_0.4.1+r3_amd64.deb",
            &format!("{DL}/v0.4.1/linuxmeeter_0.4.1+r3_amd64.deb"),
            Some(&d),
        );
        assert!(validate_asset(Platform::Debian, &a).is_ok());
    }

    #[test]
    fn foreign_or_unverifiable_assets_are_refused() {
        let d = good_digest();
        let name = "linuxmeeter-edge-x86_64.pkg.tar.zst";
        let ok_url = format!("{DL}/edge/{name}");
        for (n, url, digest) in [
            // Another repository, another host, plain http.
            (
                name,
                format!("https://github.com/evil/linuxmeeter/releases/download/edge/{name}"),
                Some(d.as_str()),
            ),
            (name, format!("https://evil.example/{name}"), Some(&d)),
            (name, ok_url.replace("https://", "http://"), Some(&d)),
            // URL and name disagree; traversal in the tag or the name.
            (name, format!("{DL}/edge/other.pkg.tar.zst"), Some(&d)),
            (
                name,
                format!("{DL}/../../evil/x/releases/download/edge/{name}"),
                Some(&d),
            ),
            (name, format!("{DL}/edge?x=/{name}"), Some(&d)),
            (
                "../linuxmeeter-edge-x86_64.pkg.tar.zst",
                format!("{DL}/edge/../linuxmeeter-edge-x86_64.pkg.tar.zst"),
                Some(&d),
            ),
            // Not a package for this platform.
            (
                "linuxmeeter-edge_amd64.deb",
                format!("{DL}/edge/linuxmeeter-edge_amd64.deb"),
                Some(&d),
            ),
            ("evil.sh", format!("{DL}/edge/evil.sh"), Some(&d)),
            // No digest, or not a SHA-256 one.
            (name, ok_url.clone(), None),
            (name, ok_url.clone(), Some("sha1:0123")),
            (name, ok_url.clone(), Some("sha256:abc")),
        ] {
            let a = asset(n, &url, digest);
            assert!(
                validate_asset(Platform::Arch, &a).is_err(),
                "{n} {url} {digest:?}"
            );
        }
        let a = asset(name, &ok_url, Some(&d));
        assert!(validate_asset(Platform::Unsupported, &a).is_err());
    }

    #[test]
    fn digests_are_required_and_checked() {
        let body = b"package";
        let right = format!("sha256:{}", hex(&Sha256::digest(body)));
        assert!(verify_digest(body, Some(&right)).is_ok());
        assert!(verify_digest(
            body,
            Some(&right.to_uppercase().replace("SHA256", "sha256"))
        )
        .is_ok());
        assert!(verify_digest(b"tampered", Some(&right))
            .unwrap_err()
            .contains("checksum"));
        assert!(verify_digest(body, None).is_err());
        assert!(verify_digest(body, Some("md5:abc")).is_err());
    }

    #[test]
    fn installer_uses_absolute_paths() {
        let c = install_command(Platform::Arch, Path::new("/x/p.pkg.tar.zst"), "ff");
        assert_eq!(c.get_program(), PKEXEC);
        let args: Vec<_> = c.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args[0], SH);
        assert_eq!(&args[4..], ["/x/p.pkg.tar.zst", "ff", "arch"]);
        let c = install_command(Platform::Debian, Path::new("/x/p.deb"), "ff");
        assert_eq!(c.get_args().last().unwrap(), "debian");
    }

    /// Runs the root-side script as this user, with a fake `pacman` that
    /// records what it was given: the digest is checked on the private copy,
    /// and a mismatch never reaches the package manager.
    #[test]
    fn install_script_checks_the_copy_it_installs() {
        let tmp = std::env::temp_dir().join(format!("lm-upd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let bin = tmp.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = tmp.join("log");
        let fake = bin.join("pacman");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nfor a; do f=$a; done\nsha256sum \"$f\" > {}\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let pkg = tmp.join("linuxmeeter-edge-x86_64.pkg.tar.zst");
        std::fs::write(&pkg, b"the package").unwrap();
        let sha = hex(&Sha256::digest(b"the package"));
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let run = |want: &str| {
            std::process::Command::new(SH)
                .args(["-c", INSTALL_SCRIPT, "linuxmeeter-update"])
                .arg(&pkg)
                .args([want, "arch"])
                .env("PATH", &path)
                .status()
                .unwrap()
                .code()
        };

        assert_eq!(run(&"0".repeat(64)), Some(EXIT_CHECKSUM));
        assert!(!log.exists(), "a mismatching package must not be installed");

        assert_eq!(run(&sha), Some(0));
        let seen = std::fs::read_to_string(&log).unwrap();
        assert!(seen.starts_with(&sha), "{seen}");
        assert!(
            !seen.contains(&tmp.display().to_string()),
            "installed the user's file, not the copy: {seen}"
        );
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn private_dirs_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let parent = std::env::temp_dir().join(format!("lm-priv-test-{}", std::process::id()));
        let d = private_dir(&parent).unwrap();
        let mode = std::fs::metadata(&d).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert_ne!(private_dir(&parent).unwrap(), d);
        std::fs::remove_dir_all(&parent).unwrap();
    }

    #[test]
    fn deleted_exe_suffix_is_stripped() {
        // Only the suffix logic; current_exe itself is the test binary.
        let p = PathBuf::from("/usr/bin/linuxmeeter (deleted)");
        assert_eq!(
            p.to_string_lossy().strip_suffix(" (deleted)"),
            Some("/usr/bin/linuxmeeter")
        );
    }
}

#[cfg(test)]
mod live {
    /// Talks to GitHub: `cargo test -p linuxmeeter live_check -- --ignored --nocapture`.
    #[test]
    #[ignore = "network"]
    fn live_check() {
        for ch in [super::Channel::Stable, super::Channel::Edge] {
            let r = tauri::async_runtime::block_on(super::check(ch));
            println!("{ch:?}: {r:#?}");
            let info = r.expect("check");
            if let Some(mut asset) = info.asset {
                let bytes = tauri::async_runtime::block_on(super::download_verified(&asset))
                    .expect("download");
                println!("downloaded {} bytes, digest ok", bytes.len());
                asset.digest = Some(format!("sha256:{}", "0".repeat(64)));
                let bad = tauri::async_runtime::block_on(super::download_verified(&asset));
                assert!(
                    bad.unwrap_err().contains("checksum"),
                    "a wrong digest must be refused"
                );
            }
        }
    }
}
