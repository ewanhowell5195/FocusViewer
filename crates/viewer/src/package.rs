use crate::handlers::{MENU, MENU_LIBRARY, PROGRAM};
use crate::install::read_text_in;
use crate::system::wide;
use anyhow::{Context, Result, bail, ensure};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use windows::ApplicationModel::Package;
use windows::Foundation::Uri;
use windows::Management::Deployment::{AddPackageOptions, DeploymentResult, PackageManager};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::Storage::Packaging::Appx::{APPX_COMPRESSION_OPTION_NONE, APPX_PACKAGE_SETTINGS, AppxFactory, IAppxFactory};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage, CreateUri, STGM_CREATE, STGM_SHARE_EXCLUSIVE, STGM_WRITE, Uri_CREATE_CANONICALIZE};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHCreateMemStream, SHCreateStreamOnFileEx, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, PCWSTR, w};

pub const ADD: &str = "--add-menu-package";
const NAME: &str = "FocusViewer";
// Windows only accepts an unsigned package whose publisher carries this OID.
const PUBLISHER: &str = "CN=FocusViewer, OID.2.25.311729368913984317654407730594956997722=1";
const LOGO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo.png"));

fn manifest(version: &str) -> String {
    let menu = format!("{MENU:?}");
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10" xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10" xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10" xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities" xmlns:com="http://schemas.microsoft.com/appx/manifest/com/windows10" xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4" xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5" IgnorableNamespaces="uap uap10 rescap com desktop4 desktop5">
  <Identity Name="{NAME}" Publisher="{PUBLISHER}" Version="{version}" ProcessorArchitecture="neutral" />
  <Properties>
    <DisplayName>{NAME}</DisplayName>
    <PublisherDisplayName>{NAME}</PublisherDisplayName>
    <Logo>logo.png</Logo>
    <uap10:AllowExternalContent>true</uap10:AllowExternalContent>
  </Properties>
  <Resources>
    <Resource Language="en-us" />
  </Resources>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.22000.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
    <rescap:Capability Name="unvirtualizedResources" />
  </Capabilities>
  <Applications>
    <Application Id="{NAME}" Executable="{PROGRAM}" uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">
      <uap:VisualElements AppListEntry="none" DisplayName="{NAME}" Description="{NAME}" BackgroundColor="transparent" Square150x150Logo="logo.png" Square44x44Logo="logo.png" />
      <Extensions>
        <com:Extension Category="windows.comServer">
          <com:ComServer>
            <com:SurrogateServer DisplayName="{NAME}">
              <com:Class Id="{menu}" Path="{MENU_LIBRARY}" ThreadingModel="STA" />
            </com:SurrogateServer>
          </com:ComServer>
        </com:Extension>
        <desktop4:Extension Category="windows.fileExplorerContextMenus">
          <desktop4:FileExplorerContextMenus>
            <desktop5:ItemType Type="*">
              <desktop5:Verb Id="Preview" Clsid="{menu}" />
            </desktop5:ItemType>
          </desktop4:FileExplorerContextMenus>
        </desktop4:Extension>
      </Extensions>
    </Application>
  </Applications>
</Package>
"#
    )
}

fn version() -> String {
    version_of(&manifest(""), LOGO)
}

fn version_of(manifest: &str, logo: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    manifest.hash(&mut hasher);
    logo.hash(&mut hasher);
    let hash = hasher.finish();
    let part = |shift: u32| (hash >> shift) as u16 % 65535;
    format!("1.{}.{}.{}", part(0), part(16), part(32))
}

fn start_com() -> Result<()> {
    unsafe { CoIncrementMTAUsage() }?;
    Ok(())
}

fn ours() -> Result<Vec<Package>> {
    start_com()?;
    let found = PackageManager::new()?.FindPackagesByUserSecurityIdNamePublisher(&HSTRING::new(), &HSTRING::from(NAME), &HSTRING::from(PUBLISHER))?;
    Ok(found.into_iter().collect())
}

fn is_current(package: &Package, folder: &Path) -> Result<bool> {
    let id = package.Id()?.Version()?;
    let version = format!("{}.{}.{}.{}", id.Major, id.Minor, id.Build, id.Revision);
    let external = package.EffectiveExternalPath().map(|path| path.to_string_lossy()).unwrap_or_default();
    Ok(version == self::version() && Path::new(&external) == folder)
}

fn write_package(to: &Path) -> Result<()> {
    start_com()?;
    let factory: IAppxFactory = unsafe { CoCreateInstance(&AppxFactory, None, CLSCTX_INPROC_SERVER)? };
    let file = wide(to.display().to_string());
    let output = unsafe { SHCreateStreamOnFileEx(PCWSTR(file.as_ptr()), (STGM_CREATE | STGM_WRITE | STGM_SHARE_EXCLUSIVE).0, FILE_ATTRIBUTE_NORMAL.0, true, None)? };
    let hash = unsafe { CreateUri(w!("http://www.w3.org/2001/04/xmlenc#sha256"), Uri_CREATE_CANONICALIZE, None)? };
    let settings = APPX_PACKAGE_SETTINGS { forceZip32: true.into(), hashMethod: std::mem::ManuallyDrop::new(Some(hash)) };
    let writer = unsafe { factory.CreatePackageWriter(&output, &settings) };
    drop(std::mem::ManuallyDrop::into_inner(settings.hashMethod));
    let writer = writer?;
    let logo = unsafe { SHCreateMemStream(Some(LOGO)) }.context("the logo could not be read")?;
    unsafe { writer.AddPayloadFile(w!("logo.png"), w!("image/png"), APPX_COMPRESSION_OPTION_NONE, &logo)? };
    let manifest = manifest(&version());
    let manifest = unsafe { SHCreateMemStream(Some(manifest.as_bytes())) }.context("the package manifest could not be read")?;
    unsafe { writer.Close(&manifest)? };
    Ok(())
}

fn checked(result: DeploymentResult) -> Result<()> {
    let code = result.ExtendedErrorCode()?;
    ensure!(code.is_ok(), "{} ({code})", result.ErrorText()?.to_string_lossy().trim());
    Ok(())
}

pub fn error_file(package: &Path) -> PathBuf {
    package.with_extension("error")
}

pub fn add(package: &Path, folder: &Path) -> Result<()> {
    start_com()?;
    let options = AddPackageOptions::new()?;
    options.SetExternalLocationUri(&Uri::CreateUri(&HSTRING::from(folder.display().to_string()))?)?;
    options.SetAllowUnsigned(true)?;
    options.SetForceUpdateFromAnyVersion(true)?;
    let result = PackageManager::new()?.AddPackageByUriAsync(&Uri::CreateUri(&HSTRING::from(package.display().to_string()))?, &options)?.join()?;
    checked(result)
}

fn add_elevated(package: &Path, folder: &Path) -> Result<bool> {
    let program = wide(folder.join(PROGRAM).display().to_string());
    let arguments = wide(format!("{ADD} \"{}\" \"{}\"", package.display(), folder.display()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        if error.code() == ERROR_CANCELLED.to_hresult() {
            return Ok(false);
        }
        return Err(error).context("the context menu package could not be registered");
    }
    let mut code = 1;
    unsafe {
        let waited = WaitForSingleObject(info.hProcess, INFINITE);
        let read = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        ensure!(waited == WAIT_OBJECT_0, "the context menu package registration did not finish");
        read?;
    }
    if code != 0 {
        let reason = std::fs::read_to_string(error_file(package)).unwrap_or_default();
        let _ = std::fs::remove_file(error_file(package));
        bail!("the context menu package could not be registered: {}", reason.trim());
    }
    Ok(true)
}

pub fn supported() -> bool {
    let build = read_text_in(HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "CurrentBuildNumber");
    build.ok().flatten().and_then(|build| build.parse::<u32>().ok()).is_some_and(|build| build >= 22000)
}

pub(crate) fn is_registered() -> Result<bool> {
    Ok(!ours()?.is_empty())
}

pub fn needs_admin(folder: &Path) -> Result<bool> {
    Ok(!ours()?.iter().any(|package| is_current(package, folder).unwrap_or(false)))
}

pub(crate) fn register(folder: &Path) -> Result<bool> {
    if !needs_admin(folder)? {
        return Ok(true);
    }
    let package = folder.join("menu.msix");
    write_package(&package).context("the context menu package could not be written")?;
    let added = add_elevated(&package, folder);
    let _ = std::fs::remove_file(&package);
    added
}

pub(crate) fn unregister() -> Result<()> {
    let manager = PackageManager::new()?;
    for package in ours()? {
        checked(manager.RemovePackageAsync(&package.Id()?.FullName()?)?.join()?).context("the context menu package could not be removed")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tests::Folder;
    use windows::Win32::Storage::Packaging::Appx::{APPX_PACKAGE_ARCHITECTURE_NEUTRAL, IAppxPackageReader};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IStream, STGM_READ, STGM_SHARE_DENY_WRITE};

    #[test]
    fn looking_for_the_package_leaves_the_thread_free_for_a_window() {
        let window = std::thread::spawn(|| {
            ours().unwrap();
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        });
        window.join().unwrap().unwrap();
    }

    fn balanced(xml: &str) -> Result<(), String> {
        let mut open = Vec::new();
        let mut rest = xml;
        while let Some(start) = rest.find('<') {
            let end = rest[start..].find('>').ok_or("a tag is never closed")? + start;
            let tag = &rest[start + 1..end];
            rest = &rest[end + 1..];
            if tag.starts_with('?') {
                if !tag.ends_with('?') {
                    return Err(format!("bad declaration <{tag}>"));
                }
                continue;
            }
            if !tag.matches('"').count().is_multiple_of(2) {
                return Err(format!("unbalanced quotes in <{tag}>"));
            }
            if let Some(name) = tag.strip_prefix('/') {
                if open.pop() != Some(name.trim().to_string()) {
                    return Err(format!("</{name}> does not close the open tag"));
                }
            } else if !tag.ends_with('/') {
                open.push(tag.split_whitespace().next().unwrap_or_default().to_string());
            }
        }
        if open.is_empty() { Ok(()) } else { Err(format!("{open:?} are never closed")) }
    }

    fn read_all(stream: &IStream) -> Vec<u8> {
        let mut bytes = Vec::new();
        loop {
            let mut chunk = [0u8; 4096];
            let mut read = 0u32;
            let _ = unsafe { stream.Read(chunk.as_mut_ptr() as _, chunk.len() as u32, Some(&mut read)) };
            if read == 0 {
                return bytes;
            }
            bytes.extend_from_slice(&chunk[..read as usize]);
        }
    }

    fn text(value: windows::core::PWSTR) -> String {
        unsafe { value.to_string() }.unwrap()
    }

    #[test]
    fn the_manifest_is_well_formed_and_names_the_menu() {
        let version = version();
        let manifest = manifest(&version);
        assert!(manifest.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<Package "));
        balanced(&manifest).unwrap();
        assert_eq!(balanced("<a><b></a></b>").err().as_deref(), Some("</a> does not close the open tag"));
        assert!(balanced("<a>").is_err());
        let menu = format!("{MENU:?}");
        for expected in [
            format!("<Identity Name=\"FocusViewer\" Publisher=\"{PUBLISHER}\" Version=\"{version}\" ProcessorArchitecture=\"neutral\" />"),
            format!("<Application Id=\"FocusViewer\" Executable=\"{PROGRAM}\""),
            format!("<com:Class Id=\"{menu}\" Path=\"{MENU_LIBRARY}\" ThreadingModel=\"STA\" />"),
            "<desktop5:ItemType Type=\"*\">".to_string(),
            format!("<desktop5:Verb Id=\"Preview\" Clsid=\"{menu}\" />"),
            "<uap10:AllowExternalContent>true</uap10:AllowExternalContent>".to_string(),
            "<rescap:Capability Name=\"unvirtualizedResources\" />".to_string(),
            "<Logo>logo.png</Logo>".to_string(),
        ] {
            assert!(manifest.contains(&expected), "{expected}");
        }
        assert_eq!(menu, "5A3C0E5B-2B9F-4E61-9C1D-3F7A8B2E4D10");
        assert_eq!(manifest.matches(&menu).count(), 2);
    }

    #[test]
    fn the_version_is_stable_and_shaped_for_windows() {
        assert_eq!(version(), version());
        assert_eq!(version(), version_of(&manifest(""), LOGO));
        for version in [version(), version_of("a", b"b"), version_of("", b"")] {
            let parts: Vec<&str> = version.split('.').collect();
            assert_eq!(parts.len(), 4, "{version}");
            assert_eq!(parts[0], "1");
            for part in &parts[1..] {
                assert!(part.parse::<u16>().is_ok_and(|part| part < 65535), "{version}");
            }
        }
        assert_ne!(version_of(&manifest(""), LOGO), version_of(&manifest(""), b"another logo"));
        assert_ne!(version_of(&manifest(""), LOGO), version_of(&manifest("x"), LOGO));
    }

    #[test]
    fn the_logo_is_a_256_pixel_png() {
        assert_eq!(&LOGO[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&LOGO[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(LOGO[16..20].try_into().unwrap()), 256);
        assert_eq!(u32::from_be_bytes(LOGO[20..24].try_into().unwrap()), 256);
        assert_eq!(LOGO[24], 8);
        assert_eq!(LOGO[25], 6);
    }

    #[test]
    fn writes_a_package_windows_can_read() {
        let folder = Folder::new("package");
        let file = folder.0.join("menu.msix");
        write_package(&file).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        assert_eq!(&bytes[..4], b"PK\x03\x04");

        let factory: IAppxFactory = unsafe { CoCreateInstance(&AppxFactory, None, CLSCTX_INPROC_SERVER) }.unwrap();
        let path = wide(file.display().to_string());
        let input = unsafe { SHCreateStreamOnFileEx(PCWSTR(path.as_ptr()), (STGM_READ | STGM_SHARE_DENY_WRITE).0, 0, false, None) }.unwrap();
        let reader: IAppxPackageReader = unsafe { factory.CreatePackageReader(&input) }.unwrap();
        let manifest = unsafe { reader.GetManifest() }.unwrap();
        let id = unsafe { manifest.GetPackageId() }.unwrap();
        assert_eq!(text(unsafe { id.GetName() }.unwrap()), "FocusViewer");
        assert_eq!(text(unsafe { id.GetPublisher() }.unwrap()), PUBLISHER);
        assert_eq!(unsafe { id.GetArchitecture() }.unwrap(), APPX_PACKAGE_ARCHITECTURE_NEUTRAL);
        let packed = unsafe { id.GetVersion() }.unwrap();
        let parts = [48, 32, 16, 0].map(|shift| ((packed >> shift) & 0xffff).to_string());
        assert_eq!(parts.join("."), version());
        assert_eq!(read_all(&unsafe { manifest.GetStream() }.unwrap()), self::manifest(&version()).into_bytes());
        let applications = unsafe { manifest.GetApplications() }.unwrap();
        assert!(unsafe { applications.GetHasCurrent() }.unwrap().as_bool());
        let application = unsafe { applications.GetCurrent() }.unwrap();
        assert_eq!(text(unsafe { application.GetStringValue(w!("Id")) }.unwrap()), "FocusViewer");
        assert_eq!(text(unsafe { application.GetStringValue(w!("Executable")) }.unwrap()), PROGRAM);
        assert!(!unsafe { applications.MoveNext() }.unwrap().as_bool());

        let logo = unsafe { reader.GetPayloadFile(w!("logo.png")) }.unwrap();
        assert_eq!(text(unsafe { logo.GetContentType() }.unwrap()), "image/png");
        assert_eq!(read_all(&unsafe { logo.GetStream() }.unwrap()), LOGO);
        let files = unsafe { reader.GetPayloadFiles() }.unwrap();
        let mut names = Vec::new();
        while unsafe { files.GetHasCurrent() }.unwrap().as_bool() {
            names.push(text(unsafe { files.GetCurrent().unwrap().GetName() }.unwrap()));
            let _ = unsafe { files.MoveNext() }.unwrap();
        }
        assert_eq!(names, ["logo.png"]);
        drop((files, logo, application, applications, id, manifest, reader, input));

        write_package(&file).unwrap();
        assert_eq!(std::fs::read(&file).unwrap().len(), bytes.len());
    }

    #[test]
    fn supported_matches_the_windows_build() {
        let output = std::process::Command::new("cmd").args(["/c", "ver"]).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let version = text.split("Version ").nth(1).unwrap().trim().trim_end_matches(']');
        let build: u32 = version.split('.').nth(2).unwrap().parse().unwrap();
        assert_eq!(supported(), build >= 22000, "{text}");
    }

    #[test]
    fn a_folder_no_package_points_at_needs_admin() {
        let folder = std::env::temp_dir().join(format!("focusviewer-test-nopackage-{}", std::process::id()));
        assert!(needs_admin(&folder).unwrap());
    }
}
