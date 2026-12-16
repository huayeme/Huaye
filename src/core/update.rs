use eframe::egui;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{self, Cursor, Read};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

#[cfg(windows)]
mod install;

pub const SUPPORTED: bool = cfg!(all(windows, target_arch = "x86_64"));
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const AUTHOR: &str = env!("CARGO_PKG_AUTHORS");
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const RELEASES_API: &str = "https://api.github.com/repos/huayeme/Huaye/releases";
const MAX_RELEASE_BYTES: u64 = 512 * 1024;
const MAX_PACKAGE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_EXE_BYTES: u64 = 128 * 1024 * 1024;
const STAGING_PREFIX: &str = ".comet-update-";
const PENDING: &str = "comet.pending";

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Clone)]
struct Package {
    url: String,
    size: u64,
    checksum: String,
}

pub struct Release {
    pub notes: ReleaseNotes,
    package: Result<Package, String>,
}

pub struct ReleaseNotes {
    pub version: Version,
    pub body: String,
    pub page: String,
}

enum CheckedRelease {
    Newer(Release),
    Current(ReleaseNotes),
    Older,
}

impl GitHubRelease {
    fn version(&self) -> Result<Version, String> {
        Version::parse(self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name))
            .map_err(|error| format!("GitHub 版本号无效：{error}"))
    }

    fn compare_to(mut self, current: &Version) -> Result<CheckedRelease, String> {
        let version = self.version()?;
        if !self.draft && &version == current {
            return Ok(CheckedRelease::Current(self.take_notes(version)));
        }
        if self.draft
            || self.prerelease
            || !version.pre.is_empty()
            || !version.cmp_precedence(current).is_gt()
        {
            return Ok(CheckedRelease::Older);
        }

        let notes = self.take_notes(version);
        let tag = self.tag_name;
        let expected = format!("Comet-{tag}-windows-x86_64.zip");
        let asset = self.assets.into_iter().find(|asset| {
            asset.name == expected
                && asset.state == "uploaded"
                && (1..=MAX_PACKAGE_BYTES).contains(&asset.size)
        });
        let package = asset
            .ok_or_else(|| "发布页暂时没有可用的 Windows x64 更新包。".to_owned())
            .and_then(|asset| {
                let checksum = asset
                    .digest
                    .as_deref()
                    .and_then(|digest| digest.strip_prefix("sha256:"))
                    .filter(|hash| {
                        hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
                    .ok_or_else(|| "更新包缺少有效的 SHA-256 校验值。".to_owned())?;
                Ok(Package {
                    url: format!("{REPOSITORY}/releases/download/{tag}/{expected}"),
                    size: asset.size,
                    checksum: checksum.to_ascii_lowercase(),
                })
            });
        Ok(CheckedRelease::Newer(Release { notes, package }))
    }

    fn take_notes(&mut self, version: Version) -> ReleaseNotes {
        ReleaseNotes {
            version,
            body: self.body.take().unwrap_or_default(),
            page: format!("{REPOSITORY}/releases/tag/{}", self.tag_name),
        }
    }
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("Comet/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(timeout))
        .build()
        .into()
}

fn fetch_release(endpoint: &str) -> Result<GitHubRelease, String> {
    let mut response = agent(Duration::from_secs(20))
        .get(format!("{RELEASES_API}/{endpoint}"))
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| format!("无法查询 GitHub：{error}"))?;
    serde_json::from_reader(
        response
            .body_mut()
            .with_config()
            .limit(MAX_RELEASE_BYTES)
            .reader(),
    )
    .map_err(|error| format!("无法读取 GitHub 发布信息：{error}"))
}

fn check() -> Result<CheckedRelease, String> {
    fetch_release("latest")?
        .compare_to(&Version::parse(VERSION).expect("Cargo package version is valid"))
}

fn fetch_current_notes() -> Result<ReleaseNotes, String> {
    let mut release = fetch_release(&format!("tags/v{VERSION}"))?;
    let version = release.version()?;
    let installed = Version::parse(VERSION).expect("Cargo package version is valid");
    if release.draft || version != installed {
        return Err("未找到当前版本的发布说明。".to_owned());
    }
    Ok(release.take_notes(version))
}

fn download(package: &Package, progress: &AtomicU64) -> Result<Vec<u8>, String> {
    let mut response = agent(Duration::from_secs(120))
        .get(&package.url)
        .call()
        .map_err(|error| format!("无法下载更新包：{error}"))?;
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(package.size + 1)
        .reader();
    let mut bytes = Vec::new();
    let mut chunk = [0; 32 * 1024];
    loop {
        let size = reader
            .read(&mut chunk)
            .map_err(|error| format!("更新包下载中断：{error}"))?;
        if size == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..size]);
        progress.store(bytes.len() as u64, Ordering::Relaxed);
    }
    verify_package(package, &bytes)?;
    Ok(bytes)
}

fn verify_package(package: &Package, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() as u64 != package.size
        || format!("{:x}", Sha256::digest(bytes)) != package.checksum
    {
        return Err("更新包校验失败，请重新下载。".to_owned());
    }
    Ok(())
}

fn extract_executable(package: &[u8], output: &mut impl io::Write) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(package))
        .map_err(|error| format!("无法打开更新包：{error}"))?;
    let mut entry = archive
        .by_name("comet.exe")
        .map_err(|error| format!("更新包缺少 comet.exe：{error}"))?;
    let size = entry.size();
    if !entry.is_file() || !(2..=MAX_EXE_BYTES).contains(&size) {
        return Err("更新包中的 comet.exe 无效。".to_owned());
    }
    let result = (|| -> io::Result<_> {
        let mut header = [0; 2];
        entry.read_exact(&mut header)?;
        if &header != b"MZ" {
            return Ok(false);
        }
        output.write_all(&header)?;
        let copied = io::copy(&mut entry.take(size - 1), output)?;
        Ok(copied + 2 == size)
    })()
    .map_err(|error| format!("无法提取 comet.exe：{error}"))?;
    result
        .then_some(())
        .ok_or_else(|| "更新包中的 comet.exe 无效。".to_owned())
}

struct StagedUpdate {
    directory: tempfile::TempDir,
    target: std::path::PathBuf,
}

impl StagedUpdate {
    fn stage(package: &Package, progress: &AtomicU64) -> Result<Self, String> {
        let archive = download(package, progress)?;
        let target = std::env::current_exe().map_err(|error| error.to_string())?;
        let directory = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempdir_in(super::program_directory().map_err(|error| error.to_string())?)
            .map_err(|error| format!("无法在程序目录准备更新：{error}"))?;
        let pending = directory.path().join(PENDING);
        let mut output = std::fs::File::create_new(&pending)
            .map_err(|error| format!("无法创建更新文件：{error}"))?;
        extract_executable(&archive, &mut output)?;
        output
            .sync_all()
            .map_err(|error| format!("无法写入更新文件：{error}"))?;
        Ok(Self { directory, target })
    }
}

enum JobResult {
    Checked(Result<CheckedRelease, String>, bool),
    Downloaded(Result<StagedUpdate, String>),
}

#[derive(Default)]
pub struct Updater {
    startup_attempted: bool,
    status: String,
    job: Option<flume::Receiver<JobResult>>,
    notes_job: Option<flume::Receiver<Result<ReleaseNotes, String>>>,
    current_notes: Option<Result<ReleaseNotes, String>>,
    available: Option<Release>,
    progress: Option<Arc<AtomicU64>>,
    staged: Option<StagedUpdate>,
    restart_at: Option<Instant>,
    pub install_outcome: Option<InstallOutcome>,
}

pub enum InstallOutcome {
    Installed,
    Failed(String),
}

pub enum UpdateNotice {
    Available(String),
    Ready,
}

impl Updater {
    pub fn check_at_startup(&mut self, ctx: &egui::Context) {
        if !self.startup_attempted {
            self.startup_attempted = true;
            self.check(ctx, true);
        }
    }

    pub fn can_check(&self) -> bool {
        SUPPORTED && self.job.is_none() && self.staged.is_none()
    }

    pub fn release(&self) -> Option<&Release> {
        self.available.as_ref()
    }

    pub fn current_notes(&self) -> Option<&Result<ReleaseNotes, String>> {
        self.current_notes.as_ref()
    }

    pub fn load_current_notes(&mut self, ctx: &egui::Context) {
        if self.current_notes.is_none() && self.notes_job.is_none() && self.job.is_none() {
            match spawn_job(ctx, "comet-release-notes", fetch_current_notes) {
                Ok(job) => self.notes_job = Some(job),
                Err(error) => self.current_notes = Some(Err(format!("无法读取发布说明：{error}"))),
            }
        }
    }

    pub fn can_update(&self) -> bool {
        self.can_check()
            && self
                .release()
                .is_some_and(|release| release.package.is_ok())
    }

    pub fn progress(&self) -> Option<(u64, u64)> {
        let received = self.progress.as_ref()?.load(Ordering::Relaxed);
        let total = self.release()?.package.as_ref().ok()?.size;
        Some((received.min(total), total))
    }

    pub fn status(&self) -> &str {
        if !SUPPORTED {
            "版本更新适用于 Windows x64。"
        } else if self.status.is_empty() {
            "尚未检查更新。"
        } else {
            &self.status
        }
    }

    pub fn check(&mut self, ctx: &egui::Context, startup: bool) {
        if self.can_check() {
            self.startup_attempted = true;
            if self.current_notes.as_ref().is_some_and(Result::is_err) {
                self.current_notes = None;
            }
            self.start_job(ctx, "正在检查更新…", move || {
                JobResult::Checked(check(), startup)
            });
        }
    }

    pub fn update(&mut self, ctx: &egui::Context) {
        if self.can_update() {
            let release = self.available.as_ref().expect("update is available");
            let package = release
                .package
                .as_ref()
                .expect("package is available")
                .clone();
            let progress = Arc::new(AtomicU64::new(0));
            let worker_progress = Arc::clone(&progress);
            self.install_outcome = None;
            if self.start_job(ctx, "正在下载更新…", move || {
                JobResult::Downloaded(StagedUpdate::stage(&package, &worker_progress))
            }) {
                self.progress = Some(progress);
            }
        }
    }

    fn start_job(
        &mut self,
        ctx: &egui::Context,
        status: &str,
        work: impl FnOnce() -> JobResult + Send + 'static,
    ) -> bool {
        match spawn_job(ctx, "comet-update", work) {
            Ok(rx) => {
                self.status = status.to_owned();
                self.job = Some(rx);
                true
            }
            Err(error) => {
                self.status = format!("无法启动更新任务：{error}");
                false
            }
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) -> Option<UpdateNotice> {
        if let Some(notes_job) = &self.notes_job {
            let notes = match notes_job.try_recv() {
                Ok(result) => Some(result),
                Err(flume::TryRecvError::Disconnected) => {
                    Some(Err("读取发布说明的任务中断，请重试。".to_owned()))
                }
                Err(flume::TryRecvError::Empty) => None,
            };
            if let Some(notes) = notes {
                self.notes_job = None;
                self.current_notes.get_or_insert(notes);
            }
        }
        if let Some(restart_at) = self.restart_at {
            let remaining = restart_at.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.restart_at = None;
                return Some(UpdateNotice::Ready);
            }
            ctx.request_repaint_after(remaining);
        }
        let outcome = match self.job.as_ref()?.try_recv() {
            Err(flume::TryRecvError::Empty) => return None,
            outcome => outcome,
        };
        self.job = None;
        self.progress = None;
        match outcome {
            Ok(JobResult::Checked(Ok(CheckedRelease::Newer(release)), startup)) => {
                let notice = format!("发现新版本 v{}", release.notes.version);
                self.status = match &release.package {
                    Ok(_) => "更新完成后，Comet 会重新打开。".to_owned(),
                    Err(error) => error.clone(),
                };
                self.available = Some(release);
                return startup.then(|| {
                    UpdateNotice::Available(format!(
                        "{notice}，可在「设置 → 关于 → 当前版本」中查看。"
                    ))
                });
            }
            Ok(JobResult::Checked(Ok(CheckedRelease::Current(notes)), _)) => {
                self.available = None;
                self.current_notes = Some(Ok(notes));
                self.status = "当前已是最新版本。".to_owned();
            }
            Ok(JobResult::Checked(Ok(CheckedRelease::Older), _)) => {
                self.available = None;
                self.status = "当前已是最新版本。".to_owned();
            }
            Ok(JobResult::Downloaded(Ok(staged))) => {
                self.status = "更新包已校验，正在安装并重启 Comet…".to_owned();
                self.staged = Some(staged);
                let delay = Duration::from_millis(600);
                self.restart_at = Some(Instant::now() + delay);
                ctx.request_repaint_after(delay);
            }
            Ok(JobResult::Checked(Err(error), _) | JobResult::Downloaded(Err(error))) => {
                self.status = error
            }
            Err(_) => self.status = "更新任务意外结束，请重试。".to_owned(),
        }
        None
    }

    pub fn install_on_exit(&mut self) {
        if let Some(staged) = self.staged.take() {
            #[cfg(windows)]
            if let Err(error) = install::launch(staged) {
                install::show_error(&format!("无法启动更新：{error}。请重新打开 Comet 后重试。"));
            }
            #[cfg(not(windows))]
            drop((staged.directory, staged.target));
        }
    }
}

fn spawn_job<T: Send + 'static>(
    ctx: &egui::Context,
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<flume::Receiver<T>> {
    let (tx, rx) = flume::bounded(1);
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        })?;
    Ok(rx)
}

#[cfg(windows)]
pub use install::handle_arguments;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    fn github_release(tag: &str, package: &[u8]) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.to_owned(),
            body: Some("## 本版改动\n\n已改进串口收发。".to_owned()),
            draft: false,
            prerelease: false,
            assets: vec![GitHubAsset {
                name: format!("Comet-{tag}-windows-x86_64.zip"),
                state: "uploaded".to_owned(),
                size: package.len() as u64,
                digest: Some(format!("sha256:{:x}", Sha256::digest(package))),
            }],
        }
    }

    pub(crate) fn updater_with_release() -> Updater {
        let CheckedRelease::Newer(release) = github_release("v9.0.0", b"zip")
            .compare_to(&Version::new(0, 0, 0))
            .unwrap()
        else {
            panic!("expected an update")
        };
        Updater {
            available: Some(release),
            ..Default::default()
        }
    }

    pub(crate) fn updater_with_current_notes() -> Updater {
        let mut release = github_release(&format!("v{VERSION}"), b"zip");
        release.body = Some("当前版本的发布说明。".to_owned());
        let current = Version::parse(VERSION).unwrap();
        let CheckedRelease::Current(notes) = release.compare_to(&current).unwrap() else {
            panic!("expected the installed release")
        };
        Updater {
            current_notes: Some(Ok(notes)),
            ..Default::default()
        }
    }

    #[test]
    fn selects_only_newer_stable_releases_with_a_verified_windows_asset() {
        let current = Version::new(0, 6, 9);
        for version in ["v0.6.2", "v0.7.0-beta.1"] {
            assert!(matches!(
                github_release(version, b"zip")
                    .compare_to(&current)
                    .unwrap(),
                CheckedRelease::Older
            ));
        }
        assert!(
            matches!(github_release("v0.6.9", b"zip").compare_to(&current).unwrap(), CheckedRelease::Current(notes) if notes.version == current && !notes.body.is_empty())
        );
        let CheckedRelease::Newer(release) = github_release("v0.6.10", b"zip")
            .compare_to(&current)
            .unwrap()
        else {
            panic!("expected an update")
        };
        assert_eq!(release.notes.version, Version::new(0, 6, 10));
        assert!(release.notes.body.contains("已改进串口收发。"));
        assert!(release.notes.page.ends_with("/releases/tag/v0.6.10"));
        let package = release.package.unwrap();
        assert!(package
            .url
            .ends_with("/v0.6.10/Comet-v0.6.10-windows-x86_64.zip"));
        assert!(verify_package(&package, b"zip").is_ok());
        assert!(verify_package(&package, b"bad").is_err());

        let mut unverified = github_release("v0.6.10", b"zip");
        unverified.assets[0].digest = None;
        let CheckedRelease::Newer(release) = unverified.compare_to(&current).unwrap() else {
            panic!("expected notes for the newer release")
        };
        assert!(release.package.is_err());
        assert!(!release.notes.body.is_empty());
    }

    #[test]
    fn extracting_an_update_copies_only_the_executable() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("comet_config.json", options).unwrap();
        zip.write_all(b"config in the archive").unwrap();
        zip.start_file("comet.exe", options).unwrap();
        zip.write_all(b"MZ executable contents").unwrap();
        let package = zip.finish().unwrap().into_inner();
        let mut result = Vec::new();
        extract_executable(&package, &mut result).unwrap();
        assert_eq!(result, b"MZ executable contents");
    }
}
