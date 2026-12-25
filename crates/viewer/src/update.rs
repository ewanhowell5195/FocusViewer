use crate::changelog;
use crate::handlers::PROGRAM;
use crate::install::{self, Place};
use crate::system::wide;
use anyhow::{Context, Result, bail, ensure};
use std::ffi::c_void;
use std::path::Path;
use std::time::{Duration, SystemTime};
use ui::changes::{Available, PutOff, Version};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{PCWSTR, PWSTR, w};

const REPOSITORY: &str = "ewanhowell5195/FocusViewer";
pub const UPDATE: &str = "--update";
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const TIMEOUT: i32 = 30_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub available: Available,
    download: String,
}

#[cfg(test)]
impl Release {
    pub fn named(version: &str) -> Self {
        Self { available: Available { version: version.into(), changes: Ok(Vec::new()) }, download: format!("https://github.com/{REPOSITORY}/releases/download/v{version}/{PROGRAM}") }
    }
}

fn version_of(tag: &str) -> Option<[u64; 3]> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.').map(|part| part.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

pub(crate) fn newer(version: &str, current: &str) -> bool {
    matches!((version_of(version), version_of(current)), (Some(version), Some(current)) if version > current)
}

fn release_of(json: &[u8]) -> Result<(String, String)> {
    let value: serde_json::Value = serde_json::from_slice(json).context("GitHub sent a release that could not be read")?;
    let tag = value["tag_name"].as_str().context("the latest release has no tag")?;
    let download = value["assets"].as_array().into_iter().flatten().find(|asset| asset["name"].as_str() == Some(PROGRAM)).and_then(|asset| asset["browser_download_url"].as_str()).with_context(|| format!("the latest release has no {PROGRAM}"))?;
    let expected = format!("https://github.com/{REPOSITORY}/releases/download/");
    ensure!(download.starts_with(&expected), "the latest release links to {download}, which is not a FocusViewer download");
    Ok((tag.strip_prefix('v').unwrap_or(tag).into(), download.into()))
}

pub(crate) fn due(place: &Place, now: SystemTime) -> Result<bool> {
    if !install::updates_on(place)? {
        return Ok(false);
    }
    Ok(install::last_check(place)?.is_none_or(|at| now.duration_since(at).is_ok_and(|since| since >= EVERY)))
}

pub(crate) fn check(place: &Place) -> Result<Option<Release>> {
    let now = SystemTime::now();
    if !due(place, now)? {
        return Ok(None);
    }
    install::checked_for_updates(place, now)?;
    let ignored = install::ignored_update(place)?;
    Ok(latest()?.filter(|release| worth_offering(&release.available.version, ignored.as_deref())))
}

fn worth_offering(version: &str, ignored: Option<&str>) -> bool {
    ignored.is_none_or(|ignored| newer(version, ignored))
}

pub(crate) fn put_off(place: &Place, version: &str, how: PutOff) -> Result<()> {
    match how {
        PutOff::Ignore => install::ignore_update(place, version),
        PutOff::RemindLater => {
            install::stop_ignoring_updates(place)?;
            install::checked_for_updates(place, SystemTime::now())
        }
    }
}

pub fn latest() -> Result<Option<Release>> {
    let Some(json) = get(&format!("https://api.github.com/repos/{REPOSITORY}/releases/latest"), "application/vnd.github+json")? else { return Ok(None) };
    let (version, download) = release_of(&json)?;
    let current = env!("CARGO_PKG_VERSION");
    if !newer(&version, current) {
        return Ok(None);
    }
    let changes = changes(current, &version).map_err(|error| format!("{error:#}"));
    Ok(Some(Release { available: Available { version, changes }, download }))
}

fn changes(current: &str, latest: &str) -> Result<Vec<Version>> {
    let url = format!("https://raw.githubusercontent.com/{REPOSITORY}/v{latest}/changelog.json");
    let json = get(&url, "application/json")?.with_context(|| format!("{url} could not be found"))?;
    changelog::since(&json, current, latest)
}

pub fn install(release: &Release) -> Result<()> {
    let version = &release.available.version;
    let bytes = get(&release.download, "application/octet-stream")?.with_context(|| format!("{} could not be found", release.download))?;
    ensure!(bytes.starts_with(b"MZ"), "the download of FocusViewer {version} is not a program");
    let folder = std::env::temp_dir().join(format!("FocusViewer-update-{version}"));
    std::fs::create_dir_all(&folder).with_context(|| format!("{} could not be created", folder.display()))?;
    let program = folder.join(PROGRAM);
    std::fs::write(&program, bytes).with_context(|| format!("{} could not be written", program.display()))?;
    let result = run(&program);
    let _ = std::fs::remove_dir_all(&folder);
    result.with_context(|| format!("FocusViewer {version} could not be installed"))
}

fn run(program: &Path) -> Result<()> {
    let output = std::process::Command::new(program).arg(UPDATE).output().with_context(|| format!("{} could not be started", program.display()))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("{}", if message.is_empty() { format!("it stopped with {}", output.status) } else { message });
    }
    Ok(())
}

struct Internet(*mut c_void);

impl Internet {
    fn new(handle: *mut c_void, what: &str) -> Result<Self> {
        if handle.is_null() { Err(windows::core::Error::from_thread()).with_context(|| format!("{what} failed")) } else { Ok(Self(handle)) }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn get(url: &str, accept: &str) -> Result<Option<Vec<u8>>> {
    let url_units: Vec<u16> = url.encode_utf16().collect();
    let mut host = vec![0u16; 256];
    let mut path = vec![0u16; 2048];
    let mut extra = vec![0u16; 2048];
    let mut parts = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host.as_mut_ptr()),
        dwHostNameLength: host.len() as u32,
        lpszUrlPath: PWSTR(path.as_mut_ptr()),
        dwUrlPathLength: path.len() as u32,
        lpszExtraInfo: PWSTR(extra.as_mut_ptr()),
        dwExtraInfoLength: extra.len() as u32,
        ..Default::default()
    };
    unsafe { WinHttpCrackUrl(&url_units, 0, &mut parts) }.with_context(|| format!("{url} is not a web address"))?;
    ensure!(parts.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS, "{url} is not a secure address");
    let object = wide(format!("{}{}", String::from_utf16_lossy(&path[..parts.dwUrlPathLength as usize]), String::from_utf16_lossy(&extra[..parts.dwExtraInfoLength as usize])));
    let session = Internet::new(unsafe { WinHttpOpen(w!("FocusViewer"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0) }, "Starting WinHTTP")?;
    unsafe { WinHttpSetTimeouts(session.0, TIMEOUT, TIMEOUT, TIMEOUT, TIMEOUT) }?;
    let connection = Internet::new(unsafe { WinHttpConnect(session.0, PCWSTR(host.as_ptr()), parts.nPort, 0) }, "Connecting")?;
    let request = Internet::new(unsafe { WinHttpOpenRequest(connection.0, w!("GET"), PCWSTR(object.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE) }, "Making a request")?;
    let headers: Vec<u16> = format!("Accept: {accept}").encode_utf16().collect();
    unsafe { WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0) }.with_context(|| format!("{url} could not be reached"))?;
    unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }.with_context(|| format!("{url} did not answer"))?;
    let mut status = 0u32;
    let mut size = 4u32;
    unsafe { WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as _), &mut size, std::ptr::null_mut()) }?;
    if status == 404 {
        return Ok(None);
    }
    ensure!(status == 200, "{url} answered with status {status}");
    let mut body = Vec::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let mut read = 0u32;
        unsafe { WinHttpReadData(request.0, buffer.as_mut_ptr() as _, buffer.len() as u32, &mut read) }.with_context(|| format!("{url} stopped part way"))?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..read as usize]);
    }
    Ok(Some(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_version_counts_as_newer() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("v0.1.1", "0.1.0"));
        assert!(newer("1.0.0", "0.9.9"));
        assert!(newer("0.10.0", "0.9.0"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("v0.0.9", "0.1.0"));
        assert!(!newer("0.2.0-beta", "0.1.0"));
        assert!(!newer("0.2", "0.1.0"));
        assert!(!newer("latest", "0.1.0"));
    }

    #[test]
    fn an_ignored_version_is_only_offered_again_once_a_newer_one_is_out() {
        assert!(worth_offering("0.3.0", None));
        assert!(!worth_offering("0.3.0", Some("0.3.0")));
        assert!(worth_offering("0.3.1", Some("0.3.0")));
        assert!(!worth_offering("0.2.9", Some("0.3.0")));
    }

    #[test]
    fn a_release_gives_its_version_and_program_download() {
        let download = format!("https://github.com/{REPOSITORY}/releases/download/v0.2.0/{PROGRAM}");
        let json = serde_json::json!({ "tag_name": "v0.2.0", "assets": [{ "name": "notes.txt", "browser_download_url": "https://example.com/notes.txt" }, { "name": PROGRAM, "browser_download_url": download }] });
        assert_eq!(release_of(json.to_string().as_bytes()).unwrap(), ("0.2.0".to_string(), download));
    }

    #[test]
    fn releases_without_the_program_or_from_elsewhere_are_refused() {
        let missing = serde_json::json!({ "tag_name": "v0.2.0", "assets": [] });
        assert_eq!(release_of(missing.to_string().as_bytes()).unwrap_err().to_string(), format!("the latest release has no {PROGRAM}"));
        let elsewhere = serde_json::json!({ "tag_name": "v0.2.0", "assets": [{ "name": PROGRAM, "browser_download_url": "https://example.com/focusviewer.exe" }] });
        assert!(release_of(elsewhere.to_string().as_bytes()).unwrap_err().to_string().contains("not a FocusViewer download"));
        assert!(release_of(b"<html>").is_err());
    }

    #[test]
    fn secure_addresses_only() {
        assert_eq!(get("http://github.com/", "text/html").unwrap_err().to_string(), "http://github.com/ is not a secure address");
    }
}
