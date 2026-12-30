//! In-place updates from GitHub Releases portable zip assets.

use std::{
    fs,
    io::{Read, Seek, Write, copy},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use once_cell::sync::Lazy;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use zip::ZipArchive;

const GITHUB_API_ROOT: &str = "https://api.github.com/repos";
const DEFAULT_UPDATE_REPO: &str = "vertopolkaLF/silence";
const USER_AGENT: &str = concat!("silence-updater/", env!("CARGO_PKG_VERSION"));
const APP_EXE: &str = "silence.exe";
/// Uninstall entry written by the NSIS installer (`bundle.identifier`).
const UNINSTALL_KEY: &str =
    r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\fun.silencemute";

static INSTALLING: AtomicBool = AtomicBool::new(false);
static LAST_PROMPTED_TAG: Lazy<Mutex<Option<String>>> = Lazy::new(|| Mutex::new(None));

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateConfig {
    pub owner: String,
    pub repo: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub tag_name: String,
    pub release_url: String,
    pub asset_name: String,
    pub download_url: String,
    pub asset_size: u64,
    /// Lowercase hex SHA-256 reported by the GitHub API, if any.
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheck {
    UpToDate,
    Available(UpdateInfo),
}

#[derive(Clone, Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Clone, Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

impl UpdateConfig {
    pub fn from_env() -> Self {
        let repo = std::env::var("SILENCE_UPDATE_REPO")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_UPDATE_REPO.to_string());
        Self::from_repo_slug(&repo).unwrap_or_else(|| Self {
            owner: "vertopolkaLF".to_string(),
            repo: "silence".to_string(),
        })
    }

    fn from_repo_slug(value: &str) -> Option<Self> {
        let mut parts = value.trim().split('/');
        let owner = parts.next()?.trim();
        let repo = parts.next()?.trim();
        if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
            return None;
        }
        Some(Self {
            owner: owner.to_string(),
            repo: repo.to_string(),
        })
    }

    fn latest_release_url(&self) -> String {
        format!(
            "{GITHUB_API_ROOT}/{}/{}/releases/latest",
            self.owner, self.repo
        )
    }

    fn releases_list_url(&self) -> String {
        format!(
            "{GITHUB_API_ROOT}/{}/{}/releases?per_page=20",
            self.owner, self.repo
        )
    }
}

fn build_http_client(label: &str) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .https_only(true)
        .build()
        .with_context(|| format!("create {label} http client"))
}

pub fn is_prerelease_build() -> bool {
    is_prerelease_version(env!("CARGO_PKG_VERSION"))
}

fn is_prerelease_version(value: &str) -> bool {
    parse_version(value).is_ok_and(|version| !version.pre.is_empty())
}

pub async fn check_for_update() -> Result<UpdateCheck> {
    check_for_update_with_config(UpdateConfig::from_env()).await
}

pub async fn check_for_update_with_config(config: UpdateConfig) -> Result<UpdateCheck> {
    let client = build_http_client("update")?;
    if is_prerelease_build() {
        let releases = client
            .get(config.releases_list_url())
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .context("request GitHub releases")?
            .error_for_status()
            .context("GitHub releases response")?
            .json::<Vec<GitHubRelease>>()
            .await
            .context("parse GitHub releases")?;
        return update_from_releases(releases, current_arch(), env!("CARGO_PKG_VERSION"), true);
    }
    let release = client
        .get(config.latest_release_url())
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("request latest GitHub release")?
        .error_for_status()
        .context("latest GitHub release response")?
        .json::<GitHubRelease>()
        .await
        .context("parse latest GitHub release")?;

    update_from_release(release, current_arch())
}

pub async fn check_for_stable_rollback() -> Result<Option<UpdateInfo>> {
    check_for_stable_rollback_with_config(UpdateConfig::from_env()).await
}

pub async fn check_for_stable_rollback_with_config(
    config: UpdateConfig,
) -> Result<Option<UpdateInfo>> {
    if !is_prerelease_build() {
        return Ok(None);
    }
    let client = build_http_client("rollback")?;
    let release = client
        .get(config.latest_release_url())
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("request latest stable GitHub release")?
        .error_for_status()
        .context("latest stable GitHub release response")?
        .json::<GitHubRelease>()
        .await
        .context("parse latest stable GitHub release")?;

    stable_rollback_from_release(release, current_arch(), env!("CARGO_PKG_VERSION"))
}

pub async fn download_update(
    update: &UpdateInfo,
    on_progress: impl FnMut(f32),
) -> Result<DownloadedUpdate> {
    require_standard_update()?;
    let expected = update
        .sha256
        .as_deref()
        .context("release package has no valid SHA-256")?;
    let client = build_http_client("download")?;
    let response = client
        .get(&update.download_url)
        .send()
        .await
        .context("request update package")?
        .error_for_status()
        .context("update package response")?;
    save_update_package(response, update, expected, on_progress).await
}

async fn save_update_package(
    response: reqwest::Response,
    update: &UpdateInfo,
    expected: &str,
    mut on_progress: impl FnMut(f32),
) -> Result<DownloadedUpdate> {
    let run = DownloadedUpdate::new()?;
    let part_path = run.directory.join("package.zip");
    let total = response
        .content_length()
        .unwrap_or(update.asset_size)
        .max(1);
    let mut stream = response.bytes_stream();
    let file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part_path)
        .await
        .context("create partial update package")?;
    // Batch small network chunks without delaying progress callbacks.
    let mut file = tokio::io::BufWriter::with_capacity(256 * 1024, file);
    let mut hasher = Sha256::new();
    let mut downloaded = 0_u64;

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("download update chunk")?;
        file.write_all(&chunk).await.context("write update chunk")?;
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;
        on_progress(((downloaded as f32 / total as f32) * 100.0).clamp(0.0, 100.0));
    }

    file.flush().await.context("flush update package")?;
    drop(file);

    anyhow::ensure!(
        downloaded > 0 && (update.asset_size == 0 || downloaded == update.asset_size),
        "downloaded update size mismatch"
    );
    anyhow::ensure!(
        hex(&hasher.finalize()).eq_ignore_ascii_case(expected),
        "update package checksum mismatch"
    );
    on_progress(100.0);
    Ok(run)
}

pub struct DownloadedUpdate {
    directory: PathBuf,
    handed_off: bool,
}

impl DownloadedUpdate {
    fn new() -> Result<Self> {
        let id = unsafe { windows::Win32::System::Com::CoCreateGuid()? };
        let directory = std::env::temp_dir().join(format!("silence-update-{id:?}"));
        fs::create_dir(&directory).context("create update directory")?;
        Ok(Self {
            directory,
            handed_off: false,
        })
    }
}

impl Drop for DownloadedUpdate {
    fn drop(&mut self) {
        if !self.handed_off {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }
}

fn require_standard_update() -> Result<()> {
    anyhow::ensure!(
        crate::in_app_updates_allowed()?,
        "Use View release to update when silence! is running as administrator or has a legacy elevated startup task."
    );
    Ok(())
}

/// Unpacks the downloaded package and hands it to a hidden helper that
/// replaces the install folder once silence! has exited. The caller must exit
/// all silence! processes right after this returns.
pub fn install_update(update: &UpdateInfo, package: DownloadedUpdate) -> Result<()> {
    run_install(update, package, false)
}

/// Installs a stable release over a beta build, restoring any saved v2 config
/// backup and suppressing the one-time beta prompt on the target build.
pub fn install_rollback(update: &UpdateInfo, package: DownloadedUpdate) -> Result<()> {
    run_install(update, package, true)
}

fn run_install(
    update: &UpdateInfo,
    mut package: DownloadedUpdate,
    rollback_to_stable: bool,
) -> Result<()> {
    require_standard_update()?;
    if INSTALLING.swap(true, Ordering::Relaxed) {
        anyhow::bail!("update installation is already running");
    }
    let result = stage_update(update, &package, rollback_to_stable);
    if result.is_ok() {
        package.handed_off = true;
    } else {
        INSTALLING.store(false, Ordering::Relaxed);
    }
    result
}

fn stage_update(
    update: &UpdateInfo,
    package: &DownloadedUpdate,
    rollback_to_stable: bool,
) -> Result<()> {
    let current_exe = std::env::current_exe().context("resolve current executable")?;
    let expected = update
        .sha256
        .as_deref()
        .context("release package has no valid SHA-256")?;
    // Deny writes and replacement while checking and reading the same archive.
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ
        .open(package.directory.join("package.zip"))
        .context("open downloaded update")?;
    let mut hasher = Sha256::new();
    copy(&mut Read::by_ref(&mut file), &mut hasher).context("verify downloaded update")?;
    anyhow::ensure!(
        hex(&hasher.finalize()).eq_ignore_ascii_case(expected),
        "update package checksum mismatch"
    );
    file.rewind().context("rewind verified update")?;

    let staged = package.directory.join(APP_EXE);
    let executable_hash = extract_executable(file, &staged)?;
    let marker = serde_json::to_string(&crate::LastUpdateNotification {
        version: update.version.clone(),
        release_url: update.release_url.clone(),
        shown: false,
    })?;
    let script = helper_script(
        &current_exe,
        &package.directory,
        &update.version,
        &marker,
        &executable_hash,
        rollback_to_stable,
    );
    spawn_hidden_helper(&script)
}

pub(crate) fn rollback_restores_v2_config(version: &str) -> bool {
    parse_version(version).is_ok_and(|target| target.major == 2)
}

const ROLLBACK_SCRIPT_BLOCK: &str = r#"
    [IO.File]::WriteAllText((Join-Path $stateDir 'beta_notice.json'), '{"shown":true}')
    $backupConfig = Join-Path $stateDir 'config.v2.backup.json'
    $liveConfig = Join-Path $stateDir 'config.json'
    if (Test-Path -LiteralPath $backupConfig) {
        [IO.File]::Copy($backupConfig, $liveConfig, $true)
        Remove-Item -LiteralPath $backupConfig -Force -ErrorAction SilentlyContinue
    }"#;

fn helper_script(
    current_exe: &Path,
    source_dir: &Path,
    version: &str,
    marker: &str,
    executable_hash: &str,
    rollback_to_stable: bool,
) -> String {
    let rollback_block = if rollback_to_stable && rollback_restores_v2_config(version) {
        ROLLBACK_SCRIPT_BLOCK
    } else {
        ""
    };
    format!(
        r#"$ErrorActionPreference = 'Stop'
$exe = '{current_exe}'
$install = [IO.Path]::GetDirectoryName($exe)
$processName = [IO.Path]::GetFileNameWithoutExtension($exe)
$source = '{source}'
$version = '{version}'
$markerJson = '{marker}'
$expectedHash = '{executable_hash}'
$next = Join-Path $install ('.silence-update-' + [guid]::NewGuid() + '.exe')
$backup = $next + '.bak'
$lock = [System.Threading.Mutex]::new($false, 'Local\SilenceV2Update')
$owned = $false
$exited = $false
try {{
    try {{ $owned = $lock.WaitOne(0) }} catch [System.Threading.AbandonedMutexException] {{ $owned = $true }}
    if (!$owned) {{ return }}

    $deadline = (Get-Date).AddSeconds(20)
    while (@(Get-Process | Where-Object {{
        if ($_.ProcessName -ieq $processName) {{
            # A same-named process may have exited or deny access to its path.
            try {{ $_.Path -ieq $exe }} catch {{ $false }}
        }}
    }}).Count -gt 0) {{
        if ((Get-Date) -gt $deadline) {{ throw 'silence! did not exit before the update timeout' }}
        Start-Sleep -Milliseconds 250
    }}
    $exited = $true

    [IO.File]::Copy((Join-Path $source '{APP_EXE}'), $next)
    if ((Get-FileHash -LiteralPath $next -Algorithm SHA256).Hash -ine $expectedHash) {{
        throw 'Staged executable checksum mismatch'
    }}
    for ($attempt = 1; ; $attempt++) {{
        try {{
            [IO.File]::Replace($next, $exe, $backup)
            break
        }} catch [System.IO.IOException] {{
            if ($attempt -ge 10 -or !(Test-Path -LiteralPath $next) -or
                !(Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $backup)) {{ throw }}
            Start-Sleep -Milliseconds 250
        }}
    }}

    $stateDir = Join-Path $env:APPDATA 'SilenceV2'
    [IO.Directory]::CreateDirectory($stateDir) | Out-Null
    [IO.File]::WriteAllText((Join-Path $stateDir 'last_update.json'), $markerJson){rollback_block}

    $key = '{UNINSTALL_KEY}'
    $entry = Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue
    if ($entry -and $entry.InstallLocation -and
        ($entry.InstallLocation.TrimEnd('\') -ieq $install.TrimEnd('\'))) {{
        Set-ItemProperty -LiteralPath $key -Name DisplayVersion -Value $version
    }}
}} catch {{
    # ReplaceFile can leave the original at the backup path on a partial failure.
    if (!(Test-Path -LiteralPath $exe) -and (Test-Path -LiteralPath $backup)) {{
        [IO.File]::Move($backup, $exe)
    }}
    $log = Join-Path $env:TEMP 'silence-update-error.log'
    "$(Get-Date -Format o) $($_ | Out-String)" | Add-Content -LiteralPath $log -Encoding utf8
}} finally {{
    Remove-Item -LiteralPath $next -Force -ErrorAction SilentlyContinue
    if ($exited -and (Test-Path -LiteralPath $exe)) {{
        Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue
        Start-Process -FilePath $exe -WorkingDirectory $install
    }}
    if ($owned) {{ $lock.ReleaseMutex() }}
    $lock.Dispose()
    Remove-Item -LiteralPath $source -Recurse -Force -ErrorAction SilentlyContinue
}}
"#,
        current_exe = ps_quote(&current_exe.display().to_string()),
        source = ps_quote(&source_dir.display().to_string()),
        version = ps_quote(version.trim_start_matches(['v', 'V'])),
        marker = ps_quote(marker),
    )
}

#[cfg(windows)]
fn spawn_hidden_helper(script: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let utf16le: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    Command::new(crate::system_exe(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
        ])
        .arg(STANDARD.encode(utf16le))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .context("spawn update helper")
}

#[cfg(not(windows))]
fn spawn_hidden_helper(_script: &str) -> Result<()> {
    anyhow::bail!("in-place updates are only supported on Windows")
}

/// Escapes a value for a single-quoted PowerShell string.
fn ps_quote(value: &str) -> String {
    value.replace('\'', "''")
}

/// Releases ship an embedded executable, optionally inside one wrapper directory.
fn extract_executable(file: fs::File, target: &Path) -> Result<String> {
    let mut archive = ZipArchive::new(file).context("open update package")?;
    let mut matches = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .context("read update package entry")?;
        if entry.is_file()
            && let Some(path) = entry.enclosed_name()
            && path.components().count() <= 2
            && path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(APP_EXE))
        {
            matches.push(index);
        }
    }
    anyhow::ensure!(
        matches.len() == 1,
        "update package must contain exactly one {APP_EXE}"
    );
    let mut entry = archive
        .by_index(matches[0])
        .context("read update executable")?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = entry
            .read(&mut buffer)
            .context("extract update executable")?;
        if read == 0 {
            break;
        }
        output
            .write_all(&buffer[..read])
            .context("write staged executable")?;
        hasher.update(&buffer[..read]);
    }
    output.sync_all().context("flush update executable")?;
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Extracts the lowercase hex SHA-256 from a GitHub asset `digest` field.
fn parse_sha256_digest(digest: &str) -> Option<String> {
    let hex = digest.trim().strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| hex.to_ascii_lowercase())
}

pub fn should_prompt_update(update: &UpdateInfo) -> bool {
    let mut prompted = LAST_PROMPTED_TAG.lock().unwrap();
    if prompted.as_deref() == Some(update.tag_name.as_str()) {
        return false;
    }
    prompted.replace(update.tag_name.clone());
    true
}

pub fn current_version_text() -> String {
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

fn build_update_info(release: GitHubRelease, version: Version, asset: GitHubAsset) -> UpdateInfo {
    UpdateInfo {
        version: format!("v{version}"),
        tag_name: release.tag_name,
        release_url: release.html_url,
        asset_name: asset.name,
        download_url: asset.browser_download_url,
        asset_size: asset.size,
        sha256: asset.digest.as_deref().and_then(parse_sha256_digest),
    }
}

fn update_from_release(release: GitHubRelease, arch: &str) -> Result<UpdateCheck> {
    anyhow::ensure!(!release.draft, "latest release is a draft");
    let latest = parse_version(&release.tag_name)
        .with_context(|| format!("parse release version {}", release.tag_name))?;
    let current = parse_version(env!("CARGO_PKG_VERSION")).context("parse current app version")?;
    if release.prerelease || latest <= current {
        return Ok(UpdateCheck::UpToDate);
    }
    let asset = select_portable_asset(&release.assets, arch)
        .with_context(|| format!("find windows {arch} portable zip asset"))?;
    Ok(UpdateCheck::Available(build_update_info(
        release, latest, asset,
    )))
}

fn update_from_releases(
    releases: Vec<GitHubRelease>,
    arch: &str,
    current_version: &str,
    include_prereleases: bool,
) -> Result<UpdateCheck> {
    let current = parse_version(current_version).context("parse current app version")?;
    let best = releases
        .into_iter()
        .filter(|release| !release.draft && (include_prereleases || !release.prerelease))
        .filter_map(|release| {
            let version = parse_version(&release.tag_name).ok()?;
            (version > current).then_some((version, release))
        })
        .filter_map(|(version, release)| {
            let asset = select_portable_asset(&release.assets, arch)?;
            Some((version, release, asset))
        })
        .max_by(|(a, _, _), (b, _, _)| a.cmp(b));

    Ok(match best {
        Some((version, release, asset)) => {
            UpdateCheck::Available(build_update_info(release, version, asset))
        }
        None => UpdateCheck::UpToDate,
    })
}

fn stable_rollback_from_release(
    release: GitHubRelease,
    arch: &str,
    current_version: &str,
) -> Result<Option<UpdateInfo>> {
    anyhow::ensure!(!release.draft, "latest release is a draft");
    if release.prerelease {
        return Ok(None);
    }
    let stable = parse_version(&release.tag_name)
        .with_context(|| format!("parse release version {}", release.tag_name))?;
    let current = parse_version(current_version).context("parse current app version")?;
    if stable >= current {
        return Ok(None);
    }
    let asset = select_portable_asset(&release.assets, arch)
        .with_context(|| format!("find windows {arch} portable zip asset"))?;
    Ok(Some(build_update_info(release, stable, asset)))
}

fn parse_version(value: &str) -> Result<Version> {
    let value = value.trim().trim_start_matches('v').trim_start_matches('V');
    let mut parts = value.split('.').collect::<Vec<_>>();
    while parts.len() < 3 {
        parts.push("0");
    }
    Version::parse(&parts.join(".")).context("parse semver")
}

fn current_arch() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x64"
    } else if cfg!(target_arch = "x86") {
        "x86"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        std::env::consts::ARCH
    }
}

fn select_portable_asset(assets: &[GitHubAsset], arch: &str) -> Option<GitHubAsset> {
    let suffix = format!("-windows-{arch}-portable.zip");
    assets
        .iter()
        .find(|asset| asset.name.to_ascii_lowercase().ends_with(&suffix))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> GitHubAsset {
        GitHubAsset {
            name: name.to_string(),
            browser_download_url: format!("https://example.invalid/{name}"),
            size: 42,
            digest: None,
        }
    }

    fn package_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
    }

    fn package_response(chunks: Vec<std::io::Result<Vec<u8>>>) -> reqwest::Response {
        let stream = futures_util::stream::iter(chunks);
        http::Response::new(reqwest::Body::wrap_stream(stream)).into()
    }

    fn package_info(size: u64) -> UpdateInfo {
        let mut package = asset("package.zip");
        package.size = size;
        build_update_info(
            release("v3.0.0", false, false, &[]),
            Version::new(3, 0, 0),
            package,
        )
    }

    #[test]
    fn saves_mixed_chunks_and_flushes_the_tail_with_per_chunk_progress() {
        package_runtime().block_on(async {
            let chunks = [vec![1; 1024], vec![2; 512 * 1024], vec![3; 7]];
            let bytes = chunks.concat();
            let expected = hex(&Sha256::digest(&bytes));
            let info = package_info(bytes.len() as u64);
            let response = package_response(chunks.into_iter().map(Ok).collect());
            let mut progress = Vec::new();
            let package = save_update_package(response, &info, &expected, |p| progress.push(p))
                .await
                .unwrap();

            assert_eq!(
                fs::read(package.directory.join("package.zip")).unwrap(),
                bytes
            );
            let percent = |n: usize| n as f32 / bytes.len() as f32 * 100.0;
            assert_eq!(
                progress,
                [percent(1024), percent(bytes.len() - 7), 100.0, 100.0]
            );
        });
    }

    #[test]
    fn rejects_interrupted_empty_short_and_corrupt_packages() {
        package_runtime().block_on(async {
            let expected = hex(&Sha256::digest(b"abc"));
            for (chunks, size, error) in [
                (
                    vec![Ok(b"abc".to_vec()), Err(std::io::Error::other("reset"))],
                    3,
                    "download update chunk",
                ),
                (vec![], 0, "downloaded update size mismatch"),
                (
                    vec![Ok(b"abc".to_vec())],
                    4,
                    "downloaded update size mismatch",
                ),
                (
                    vec![Ok(b"abd".to_vec())],
                    3,
                    "update package checksum mismatch",
                ),
            ] {
                let result = save_update_package(
                    package_response(chunks),
                    &package_info(size),
                    &expected,
                    |_| {},
                )
                .await;
                assert_eq!(result.err().unwrap().to_string(), error);
            }
        });
    }

    // cargo test --release --locked measure_package_stream -- --ignored --nocapture
    #[test]
    #[ignore = "manual file I/O benchmark"]
    fn measure_package_stream() {
        package_runtime().block_on(async {
            let bytes = vec![5_u8; 16_219_889];
            let expected = hex(&Sha256::digest(&bytes));
            let info = package_info(bytes.len() as u64);
            for chunk_size in [1024, 16_384, 65_536, 131_072, 262_144, 1_048_576] {
                let mut times = Vec::new();
                for _ in 0..7 {
                    let chunks = bytes.chunks(chunk_size).map(|c| Ok(c.to_vec())).collect();
                    let response = package_response(chunks);
                    let (tx, rx) = flume::unbounded();
                    let start = std::time::Instant::now();
                    let package =
                        save_update_package(response, &info, &expected, |p| tx.send(p).unwrap())
                            .await
                            .unwrap();
                    times.push(start.elapsed());
                    assert_eq!(rx.len(), bytes.len().div_ceil(chunk_size) + 1);
                    assert_eq!(
                        fs::read(package.directory.join("package.zip")).unwrap(),
                        bytes
                    );
                }
                times.sort_unstable();
                println!(
                    "{chunk_size} bytes per chunk, median {:?}",
                    times[times.len() / 2]
                );
            }
        });
    }

    #[test]
    fn parses_short_and_prefixed_versions() {
        assert_eq!(parse_version("v2.1").unwrap(), Version::new(2, 1, 0));
        assert_eq!(parse_version("2.1.0").unwrap(), Version::new(2, 1, 0));
    }

    #[test]
    fn prerelease_is_below_stable() {
        assert!(parse_version("2.1.0-alpha.1").unwrap() < Version::new(2, 1, 0));
    }

    #[test]
    fn selects_portable_for_arch_not_setup() {
        let assets = vec![
            asset("silence-2.1.0-windows-x64-setup.exe"),
            asset("silence-2.1.0-windows-x86-portable.zip"),
            asset("silence-2.1.0-windows-x64-portable.zip"),
        ];
        let selected = select_portable_asset(&assets, "x64").unwrap();
        assert_eq!(selected.name, "silence-2.1.0-windows-x64-portable.zip");
    }

    #[test]
    fn missing_portable_is_none() {
        let assets = vec![asset("silence-2.1.0-windows-x64-setup.exe")];
        assert!(select_portable_asset(&assets, "x64").is_none());
    }

    #[test]
    fn parses_sha256_digest() {
        let hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(
            parse_sha256_digest(&format!("sha256:{}", hex.to_ascii_uppercase())).as_deref(),
            Some(hex)
        );
        assert_eq!(parse_sha256_digest("sha1:abc"), None);
        assert_eq!(parse_sha256_digest("sha256:zz"), None);
    }

    #[test]
    fn helper_script_quotes_paths_and_strips_version_prefix() {
        let script = helper_script(
            Path::new(r"C:\Users\O'Neil\silence\quiet [portable].exe"),
            Path::new(r"C:\Temp\payload"),
            "v2.5.0",
            "{}",
            "digest",
            false,
        );
        assert!(script.contains(r"$exe = 'C:\Users\O''Neil\silence\quiet [portable].exe'"));
        assert!(script.contains("if ($_.ProcessName -ieq $processName)"));
        assert!(script.contains("try { $_.Path -ieq $exe } catch { $false }"));
        assert!(script.contains("[IO.File]::Replace($next, $exe, $backup)"));
        assert!(script.contains("Start-Process -FilePath $exe -WorkingDirectory $install"));
        assert!(script.contains("$version = '2.5.0'"));
        assert!(!script.contains("beta_notice.json"));
        assert!(!script.contains("config.v2.backup.json"));
    }

    #[test]
    fn helper_script_rollback_restores_v2_backup_and_silences_beta_notice() {
        let script = helper_script(
            Path::new(r"C:\Program Files\silence\silence.exe"),
            Path::new(r"C:\Temp\payload"),
            "v2.5.1",
            "{}",
            "digest",
            true,
        );
        assert!(script.contains("beta_notice.json"));
        assert!(script.contains("config.v2.backup.json"));
        assert!(script.contains("[IO.File]::Copy($backupConfig, $liveConfig, $true)"));
    }

    #[test]
    fn rollback_to_stable_v3_preserves_live_settings_and_v2_backup() {
        let script = helper_script(
            Path::new(r"C:\silence\silence.exe"),
            Path::new(r"C:\Temp\payload"),
            "v3.0.0",
            "{}",
            "digest",
            true,
        );
        assert!(!script.contains("config.v2.backup.json"));
        assert!(!script.contains("beta_notice.json"));
        assert!(!rollback_restores_v2_config("invalid"));
    }

    #[test]
    fn detects_prerelease_versions() {
        assert!(is_prerelease_version("3.0.0-beta.1"));
        assert!(!is_prerelease_version("3.0.0"));
        assert!(!is_prerelease_version("2.5.1"));
    }

    fn release(tag: &str, prerelease: bool, draft: bool, asset_names: &[&str]) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.to_string(),
            html_url: format!("https://github.com/example/releases/tag/{tag}"),
            prerelease,
            draft,
            assets: asset_names.iter().map(|name| asset(name)).collect(),
        }
    }

    #[test]
    fn beta_update_picks_newer_prerelease_and_graduates_to_stable() {
        let releases = vec![
            release("v3.0.0-beta.3", true, true, &["silence-3.0.0-beta.3-windows-x64-portable.zip"]),
            release("non-semver", true, false, &["silence-x64-portable.zip"]),
            release("v3.0.0-beta.2", true, false, &["silence-3.0.0-beta.2-windows-x64-portable.zip"]),
            release("v3.0.0-beta.1", true, false, &["silence-3.0.0-beta.1-windows-x64-portable.zip"]),
            release("v2.5.1", false, false, &["silence-2.5.1-windows-x64-portable.zip"]),
        ];
        match update_from_releases(releases, "x64", "3.0.0-beta.1", true).unwrap() {
            UpdateCheck::Available(info) => assert_eq!(info.tag_name, "v3.0.0-beta.2"),
            UpdateCheck::UpToDate => panic!("expected beta.2 update"),
        }

        let graduate = vec![
            release("v3.0.0", false, false, &["silence-3.0.0-windows-x64-portable.zip"]),
            release("v3.0.0-beta.2", true, false, &["silence-3.0.0-beta.2-windows-x64-portable.zip"]),
        ];
        match update_from_releases(graduate, "x64", "3.0.0-beta.2", true).unwrap() {
            UpdateCheck::Available(info) => assert_eq!(info.tag_name, "v3.0.0"),
            UpdateCheck::UpToDate => panic!("expected stable 3.0.0 update"),
        }

        let none_newer = vec![
            release("v3.0.0-beta.2", true, false, &["silence-3.0.0-beta.2-windows-x64-portable.zip"]),
            release("v3.0.0-beta.3", true, false, &["silence-3.0.0-beta.3-windows-x86-portable.zip"]),
        ];
        assert_eq!(
            update_from_releases(none_newer, "x64", "3.0.0-beta.2", true).unwrap(),
            UpdateCheck::UpToDate
        );
    }

    #[test]
    fn stable_rollback_finds_lower_stable_release_only() {
        let stable_251 = release("v2.5.1", false, false, &["silence-2.5.1-windows-x64-portable.zip"]);
        let info = stable_rollback_from_release(stable_251, "x64", "3.0.0-beta.1")
            .unwrap()
            .expect("expected rollback target");
        assert_eq!(info.version, "v2.5.1");

        let pre = release("v3.0.0-beta.2", true, false, &["silence-3.0.0-beta.2-windows-x64-portable.zip"]);
        assert!(
            stable_rollback_from_release(pre, "x64", "3.0.0-beta.1")
                .unwrap()
                .is_none()
        );

        let stable_300 = release("v3.0.0", false, false, &["silence-3.0.0-windows-x64-portable.zip"]);
        assert!(
            stable_rollback_from_release(stable_300, "x64", "3.0.0-beta.1")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn newer_release_is_available() {
        let release = GitHubRelease {
            tag_name: "v99.0".to_string(),
            html_url: "https://github.com/example/releases/tag/v99.0".to_string(),
            prerelease: false,
            draft: false,
            assets: vec![asset("silence-2.1.0-windows-x64-portable.zip")],
        };
        let check = update_from_release(release, "x64").unwrap();
        assert!(matches!(check, UpdateCheck::Available(_)));
    }

    #[test]
    fn current_release_is_up_to_date() {
        let release = GitHubRelease {
            tag_name: env!("CARGO_PKG_VERSION").to_string(),
            html_url: "https://github.com/example/releases/latest".to_string(),
            prerelease: false,
            draft: false,
            assets: vec![asset("silence-2.0.0-windows-x64-portable.zip")],
        };
        let check = update_from_release(release, "x64").unwrap();
        assert_eq!(check, UpdateCheck::UpToDate);
    }

    #[test]
    fn newer_release_without_portable_errors() {
        let release = GitHubRelease {
            tag_name: "v99.0".to_string(),
            html_url: "https://github.com/example/releases/tag/v99.0".to_string(),
            prerelease: false,
            draft: false,
            assets: vec![asset("silence-2.1.0-windows-x64-setup.exe")],
        };
        let err = update_from_release(release, "x64").unwrap_err();
        assert!(err.to_string().contains("find windows x64 portable"));
    }
}
