use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = "2.7.2";
const PACKAGES: [(&str, &str); 3] = [
    ("microsoft.windowsappsdk.foundation", "a9adc6a1b868aa3ff4b726a27998f2c6d40de025ca3aa5f695d7d93b04062b38"),
    ("microsoft.windowsappsdk.interactiveexperiences", "0c13e1aa123401481ae230b313d40304084002256013925aee96c89f372744b5"),
    ("microsoft.windowsappsdk.winui", "59eda5a550a80c0613d4ad8529b51241fbbbcec20da8a029fd9931e71f2b6435"),
];
const NATIVE: &str = "runtimes-framework/win-x64/native/";
const FRAGMENT: &str = "runtimes-framework/package.appxfragment";
// Microsoft.WindowsAppSDK.SelfContained.targets leaves these out of self-contained apps.
const LEFT_OUT: [&str; 4] = ["DeploymentAgent.exe", "RestartAgent.exe", "PushNotificationsLongRunningTask.ProxyStub.dll", "Microsoft.Windows.Widgets.dll"];
const METADATA: [&str; 4] = ["metadata/Microsoft.UI.Xaml.winmd", "metadata/Microsoft.UI.Text.winmd", "metadata/10.0.18362.0/", "metadata/Microsoft.Windows.ApplicationModel.Resources.winmd"];

const FILTERS: &[&str] = &[
    "Microsoft.UI.Xaml.Application",
    "Microsoft.UI.Xaml.IApplicationOverrides",
    "Microsoft.UI.Xaml.ApplicationInitializationCallback",
    "Microsoft.UI.Xaml.ApplicationInitializationCallbackParams",
    "Microsoft.UI.Xaml.LaunchActivatedEventArgs",
    "Microsoft.UI.Xaml.ResourceDictionary",
    "Microsoft.UI.Xaml.Window",
    "Microsoft.UI.Xaml.WindowEventArgs",
    "Microsoft.UI.Xaml.XamlRoot",
    "Microsoft.UI.Xaml.UIElement",
    "Microsoft.UI.Xaml.FrameworkElement",
    "Microsoft.UI.Xaml.DependencyObject",
    "Microsoft.UI.Xaml.Style",
    "Microsoft.UI.Xaml.Thickness",
    "Microsoft.UI.Xaml.CornerRadius",
    "Microsoft.UI.Xaml.GridLength",
    "Microsoft.UI.Xaml.GridUnitType",
    "Microsoft.UI.Xaml.HorizontalAlignment",
    "Microsoft.UI.Xaml.VerticalAlignment",
    "Microsoft.UI.Xaml.TextWrapping",
    "Microsoft.UI.Xaml.Visibility",
    "Microsoft.UI.Xaml.RoutedEventHandler",
    "Microsoft.UI.Xaml.RoutedEventArgs",
    "Microsoft.UI.Xaml.Automation.AutomationProperties",
    "Microsoft.UI.Xaml.Controls.Border",
    "Microsoft.UI.Xaml.Controls.Button",
    "Microsoft.UI.Xaml.Controls.CheckBox",
    "Microsoft.UI.Xaml.Controls.ColumnDefinition",
    "Microsoft.UI.Xaml.Controls.ColumnDefinitionCollection",
    "Microsoft.UI.Xaml.Controls.ContentControl",
    "Microsoft.UI.Xaml.Controls.ContentDialog",
    "Microsoft.UI.Xaml.Controls.ContentDialogButton",
    "Microsoft.UI.Xaml.Controls.ContentDialogClosedEventArgs",
    "Microsoft.UI.Xaml.Controls.ContentDialogResult",
    "Microsoft.UI.Xaml.Controls.Control",
    "Microsoft.UI.Xaml.Controls.Grid",
    "Microsoft.UI.Xaml.Controls.HyperlinkButton",
    "Microsoft.UI.Xaml.Controls.Panel",
    "Microsoft.UI.Xaml.Controls.ProgressRing",
    "Microsoft.UI.Xaml.Controls.RowDefinition",
    "Microsoft.UI.Xaml.Controls.RowDefinitionCollection",
    "Microsoft.UI.Xaml.Controls.ScrollViewer",
    "Microsoft.UI.Xaml.Controls.SelectorBar",
    "Microsoft.UI.Xaml.Controls.SelectorBarItem",
    "Microsoft.UI.Xaml.Controls.SelectorBarSelectionChangedEventArgs",
    "Microsoft.UI.Xaml.Controls.StackPanel",
    "Microsoft.UI.Xaml.Controls.TextBlock",
    "Microsoft.UI.Xaml.Controls.UIElementCollection",
    "Microsoft.UI.Xaml.Controls.XamlControlsResources",
    "Microsoft.UI.Xaml.Controls.Primitives.ButtonBase",
    "Microsoft.UI.Xaml.Controls.Primitives.ToggleButton",
    "Microsoft.UI.Xaml.Documents.Inline",
    "Microsoft.UI.Xaml.Documents.InlineCollection",
    "Microsoft.UI.Xaml.Documents.Run",
    "Microsoft.UI.Xaml.Documents.TextElement",
    "Microsoft.UI.Xaml.Input.KeyboardAccelerator",
    "Microsoft.UI.Xaml.Input.KeyboardAcceleratorPlacementMode",
    "Microsoft.UI.Xaml.Markup.IXamlMetadataProvider",
    "Microsoft.UI.Xaml.Markup.IXamlType",
    "Microsoft.UI.Xaml.Markup.IXamlMember",
    "Microsoft.UI.Xaml.Markup.XmlnsDefinition",
    "Microsoft.UI.Xaml.Media.CompositionTarget",
    "Microsoft.UI.Xaml.Media.FontFamily",
    "Microsoft.UI.Xaml.Media.MicaBackdrop",
    "Microsoft.UI.Xaml.Media.SystemBackdrop",
    "Microsoft.UI.Xaml.XamlTypeInfo.XamlControlsXamlMetaDataProvider",
    "Microsoft.UI.Dispatching.DispatcherQueue",
    "Microsoft.UI.Dispatching.DispatcherQueueController",
    "Microsoft.UI.Content.DesktopChildSiteBridge",
    "Microsoft.UI.Content.DesktopSiteBridge",
    "Microsoft.UI.WindowId",
    "Microsoft.UI.Xaml.ElementTheme",
    "Microsoft.UI.Xaml.Hosting.DesktopWindowXamlSource",
    "Microsoft.UI.Xaml.Hosting.WindowsXamlManager",
    "Microsoft.UI.Xaml.Controls.MenuFlyout",
    "Microsoft.UI.Xaml.Controls.MenuFlyoutItem",
    "Microsoft.UI.Xaml.Controls.MenuFlyoutItemBase",
    "Microsoft.UI.Xaml.Controls.MenuFlyoutSeparator",
    "Microsoft.UI.Xaml.Controls.MenuFlyoutSubItem",
    "Microsoft.UI.Xaml.Controls.RadioMenuFlyoutItem",
    "Microsoft.UI.Xaml.Controls.ToggleMenuFlyoutItem",
    "Microsoft.UI.Xaml.Controls.Primitives.FlyoutBase",
    "Microsoft.UI.Xaml.Controls.Primitives.FlyoutShowOptions",
    "Microsoft.UI.Xaml.Controls.Primitives.FlyoutShowMode",
    "Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode",
    "Microsoft.UI.Xaml.Input.PointerEventHandler",
    "Microsoft.UI.Xaml.Input.PointerRoutedEventArgs",
    "Microsoft.UI.Xaml.Media.VisualTreeHelper",
    "Windows.Foundation.Point",
    "Microsoft.UI.Dispatching.DispatcherQueueHandler",
    "Microsoft.UI.Windowing.AppWindow",
    "Microsoft.UI.Windowing.AppWindowClosingEventArgs",
    "Microsoft.UI.Windowing.AppWindowTitleBar",
    "Microsoft.UI.Windowing.TitleBarTheme",
    "Microsoft.UI.Windowing.DisplayArea",
    "Microsoft.UI.Windowing.DisplayAreaFallback",
    "Microsoft.UI.Windowing.OverlappedPresenter",
    "Windows.Foundation.PropertyValue",
    "Windows.Graphics.PointInt32",
    "Windows.Graphics.RectInt32",
    "Windows.Graphics.SizeInt32",
    "Windows.System.VirtualKey",
    "Windows.System.VirtualKeyModifiers",
    "!Windows.ApplicationModel.Activation",
];

fn digest(path: &Path) -> String {
    let mut hasher = Sha256::new();
    std::io::copy(&mut File::open(path).unwrap(), &mut hasher).unwrap();
    hasher.finalize().iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn download(packages: &Path, id: &str, sha256: &str) -> PathBuf {
    let path = packages.join(format!("{id}.{VERSION}.nupkg"));
    if path.is_file() && digest(&path) == sha256 {
        return path;
    }
    let partial = packages.join(format!("{id}.{VERSION}.{}.part", std::process::id()));
    let url = format!("https://api.nuget.org/v3-flatcontainer/{id}/{VERSION}/{id}.{VERSION}.nupkg");
    let status = Command::new("curl.exe").args(["--fail", "--silent", "--show-error", "--location", "--output"]).arg(&partial).arg(&url).status().expect("curl.exe could not be started");
    assert!(status.success(), "{url} could not be downloaded");
    let found = digest(&partial);
    assert_eq!(found, sha256, "{url} does not match its known hash");
    fs::rename(&partial, &path).unwrap();
    path
}

fn write_entry(entry: &mut impl std::io::Read, to: &Path) {
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::io::copy(entry, &mut File::create(to).unwrap()).unwrap();
}

struct Unpacked {
    fragments: Vec<String>,
}

fn unpack(package: &Path, runtime: &Path, pri: &Path, metadata: &Path) -> Unpacked {
    let mut archive = zip::ZipArchive::new(File::open(package).unwrap()).unwrap();
    let mut fragments = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().unwrap().replace("%20", " ");
        if let Some(relative) = name.strip_prefix(NATIVE) {
            let file = relative.rsplit('/').next().unwrap();
            if LEFT_OUT.contains(&file) {
                continue;
            }
            if relative.ends_with(".pri") {
                write_entry(&mut entry, &pri.join(file));
            } else {
                write_entry(&mut entry, &runtime.join(relative));
            }
        } else if name == FRAGMENT {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
            fragments.push(text);
        } else if METADATA.iter().any(|wanted| if wanted.ends_with('/') { name.starts_with(wanted) && name.ends_with(".winmd") && !name[wanted.len()..].contains('/') } else { name == *wanted }) {
            write_entry(&mut entry, &metadata.join(name.rsplit('/').next().unwrap()));
        }
    }
    Unpacked { fragments }
}

fn makepri() -> PathBuf {
    let kits = PathBuf::from(std::env::var("ProgramFiles(x86)").expect("ProgramFiles(x86) is not set")).join("Windows Kits").join("10").join("bin");
    let mut found: Vec<PathBuf> = fs::read_dir(&kits).unwrap_or_else(|_| panic!("{} is missing, install the Windows SDK", kits.display())).filter_map(|entry| Some(entry.ok()?.path().join("x64").join("makepri.exe"))).filter(|path| path.is_file()).collect();
    found.sort();
    found.pop().expect("makepri.exe is missing, install the Windows SDK")
}

const PRI_CONFIG: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<resources targetOsVersion="10.0.0" majorVersion="1">
  <index root="\" startIndexAt="pri.resfiles">
    <default>
      <qualifier name="Language" value="en-US"/>
      <qualifier name="Contrast" value="standard"/>
      <qualifier name="Scale" value="100"/>
      <qualifier name="HomeRegion" value="001"/>
      <qualifier name="TargetSize" value="256"/>
      <qualifier name="LayoutDirection" value="LTR"/>
      <qualifier name="Theme" value="dark"/>
      <qualifier name="AlternateForm" value=""/>
      <qualifier name="DXFeatureLevel" value="DX9"/>
      <qualifier name="Configuration" value=""/>
      <qualifier name="DeviceFamily" value="Universal"/>
      <qualifier name="Custom" value=""/>
    </default>
    <indexer-config type="RESFILES" qualifierDelimiter="."/>
    <indexer-config type="PRI"/>
  </index>
</resources>
"#;

fn merge_resources(pri: &Path, to: &Path) {
    let mut names: Vec<String> = fs::read_dir(pri).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).filter(|name| name.ends_with(".pri")).collect();
    names.sort();
    fs::write(pri.join("pri.resfiles"), names.iter().map(|name| format!("{name}\n")).collect::<String>()).unwrap();
    let config = pri.parent().unwrap().join("priconfig.xml");
    fs::write(&config, PRI_CONFIG).unwrap();
    let output = Command::new(makepri()).arg("new").arg("/pr").arg(pri).arg("/cf").arg(&config).arg("/of").arg(to).arg("/o").output().expect("makepri.exe could not be started");
    assert!(output.status.success(), "makepri.exe failed: {}", String::from_utf16_lossy(&output.stdout.chunks(2).map(|pair| u16::from_le_bytes([pair[0], *pair.get(1).unwrap_or(&0)])).collect::<Vec<_>>()));
}

fn attribute<'a>(tag: &'a str, name: &str) -> &'a str {
    let start = tag.find(&format!("{name}=\"")).unwrap_or_else(|| panic!("{name} is missing from {tag}")) + name.len() + 2;
    &tag[start..start + tag[start..].find('"').unwrap()]
}

fn inside<'a>(text: &'a str, tag: &str) -> &'a str {
    let start = text.find(&format!("<{tag}>")).unwrap_or_else(|| panic!("<{tag}> is missing")) + tag.len() + 2;
    &text[start..start + text[start..].find(&format!("</{tag}>")).unwrap()]
}

fn blocks<'a>(text: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        let end = start + rest[start..].find(&close).unwrap() + close.len();
        found.push(&rest[start..end]);
        rest = &rest[end..];
    }
    found
}

fn tags<'a>(text: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag} ");
    text.match_indices(&open).map(|(start, _)| &text[start..start + text[start..].find('>').unwrap()]).collect()
}

fn without_comments(text: &str) -> String {
    let mut kept = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        kept.push_str(&rest[..start]);
        rest = &rest[start + rest[start..].find("-->").unwrap() + 3..];
    }
    kept + rest
}

fn activation(fragments: &[String]) -> String {
    let mut out = String::new();
    for fragment in fragments {
        let fragment = without_comments(fragment);
        for server in blocks(&fragment, "InProcessServer") {
            let file = inside(server, "Path").trim();
            if LEFT_OUT.contains(&file) {
                continue;
            }
            let _ = writeln!(out, "  <asmv3:file name=\"{file}\">");
            for class in tags(server, "ActivatableClass") {
                let _ = writeln!(out, "    <winrtv1:activatableClass name=\"{}\" threadingModel=\"both\"/>", attribute(class, "ActivatableClassId"));
            }
            out.push_str("  </asmv3:file>\n");
        }
        for stub in blocks(&fragment, "ProxyStub") {
            let file = inside(stub, "Path").trim();
            if LEFT_OUT.contains(&file) {
                continue;
            }
            let _ = writeln!(out, "  <asmv3:file name=\"{file}\">");
            let _ = writeln!(out, "    <asmv3:comClass clsid=\"{{{}}}\"/>", attribute(stub, "ClassId"));
            for interface in tags(stub, "Interface") {
                let _ = writeln!(out, "    <asmv3:comInterfaceProxyStub name=\"{}\" iid=\"{{{}}}\"/>", attribute(interface, "Name"), attribute(interface, "InterfaceId"));
            }
            out.push_str("  </asmv3:file>\n");
        }
    }
    out
}

fn files_under(root: &Path, folder: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_under(root, &path, found);
        } else {
            found.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('/', "\\"));
        }
    }
}

fn place_beside(runtime: &Path, files: &[String], folder: &Path) {
    for file in files {
        let (from, to) = (runtime.join(file), folder.join(file));
        if to.metadata().is_ok_and(|meta| meta.len() == from.metadata().unwrap().len()) && fs::read(&to).unwrap() == fs::read(&from).unwrap() {
            continue;
        }
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        let _ = fs::remove_file(&to);
        if fs::hard_link(&from, &to).is_err() {
            fs::copy(&from, &to).unwrap_or_else(|error| panic!("{} could not be written: {error}", to.display()));
        }
    }
}

fn bundle(runtime: &Path, files: &[String], to: &Path) {
    let mut writer = zip::ZipWriter::new(File::create(to).unwrap());
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(9));
    for file in files {
        writer.start_file(file.replace('\\', "/"), options).unwrap();
        writer.write_all(&fs::read(runtime.join(file)).unwrap()).unwrap();
    }
    writer.finish().unwrap();
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let profile = out.ancestors().nth(3).unwrap();
    let packages = out.ancestors().nth(4).unwrap().join("winappsdk");
    let (runtime, pri, metadata) = (out.join("runtime"), out.join("pri"), out.join("metadata"));
    for folder in [&runtime, &pri, &metadata] {
        let _ = fs::remove_dir_all(folder);
        fs::create_dir_all(folder).unwrap();
    }
    fs::create_dir_all(&packages).unwrap();

    let mut fragments = Vec::new();
    for (id, sha256) in PACKAGES {
        let package = download(&packages, id, sha256);
        fragments.extend(unpack(&package, &runtime, &pri, &metadata).fragments);
    }
    merge_resources(&pri, &runtime.join("resources.pri"));

    let mut files = Vec::new();
    files_under(&runtime, &runtime, &mut files);
    files.sort();
    let mut listing = String::from("pub const FILES: &[&str] = &[\n");
    for file in &files {
        let _ = writeln!(listing, "    {file:?},");
    }
    listing.push_str("];\n");
    fs::write(out.join("files.rs"), listing).unwrap();

    let activation = activation(&fragments);
    fs::write(out.join("activation.xml"), &activation).unwrap();
    let manifest = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<assembly xmlns=\"urn:schemas-microsoft-com:asm.v1\" xmlns:asmv3=\"urn:schemas-microsoft-com:asm.v3\" xmlns:winrtv1=\"urn:schemas-microsoft-com:winrt.v1\" manifestVersion=\"1.0\">\n{activation}  <compatibility xmlns=\"urn:schemas-microsoft-com:compatibility.v1\">\n    <application>\n      <supportedOS Id=\"{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}\"/>\n    </application>\n  </compatibility>\n  <asmv3:application>\n    <asmv3:windowsSettings>\n      <dpiAwareness xmlns=\"http://schemas.microsoft.com/SMI/2016/WindowsSettings\">PerMonitorV2</dpiAwareness>\n    </asmv3:windowsSettings>\n  </asmv3:application>\n</assembly>\n"
    );
    let test_manifest = out.join("test.manifest");
    fs::write(&test_manifest, manifest).unwrap();
    println!("cargo:rustc-link-arg-tests=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-tests=/MANIFESTINPUT:{}", test_manifest.display());
    println!("cargo:rustc-link-arg-tests=/MANIFESTUAC:NO");

    windows_bindgen::builder().input_default().inputs(fs::read_dir(&metadata).unwrap().map(|entry| entry.unwrap().path())).output(out.join("bindings.rs")).filters(FILTERS).implements(["Microsoft.UI.Xaml.IApplicationOverrides", "Microsoft.UI.Xaml.Markup.IXamlMetadataProvider"]).compose("Microsoft.UI.Xaml.Application").write();

    if std::env::var_os("CARGO_FEATURE_BUNDLE").is_some() {
        bundle(&runtime, &files, &out.join("runtime.zip"));
    }
    place_beside(&runtime, &files, profile);
    place_beside(&runtime, &files, &profile.join("deps"));
    println!("cargo::metadata=activation={}", out.join("activation.xml").display());
}
