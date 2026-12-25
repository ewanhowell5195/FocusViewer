use crate::claim::{self, Attempts};
use crate::handlers::*;
use crate::package;
use crate::shortcut;
use crate::system::wide;
use crate::watcher;
use anyhow::{Context, Result, ensure};
use focusviewer::formats::{FORMATS, Format};
use focusviewer::image::IMAGES;
use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use windows::core::{GUID, PCWSTR, PWSTR};

pub(crate) const THUMBNAIL_SLOT: &str = "{E357FCCD-A995-4576-B01F-234630154E96}";
pub(crate) const PREVIEW_SLOT: &str = "{8895B1C6-B41F-4C1C-A562-0D564250836F}";
const PREVIEW_HOST: &str = "{6D2B5079-2F0B-48DD-AB7F-97CEC514D30B}";
const PROGID: &str = "FocusViewer.Model";
const NAME: &str = "FocusViewer";
const START_MENU: &str = "start menu";
const EDITED: [&str; 4] = ["bbmodel", "json", "jem", "jpm"];
const HANDLERS: [(u64, &str); 7] = [(STREAM_THUMBNAIL, "thumbnails"), (FILE_THUMBNAIL, "thumbnails for models with other files"), (STREAM_PREVIEW, "preview"), (FILE_PREVIEW, "preview for images and models with other files"), (IMAGE_THUMBNAIL, "thumbnails for images"), (TEXTURE_THUMBNAIL, "thumbnails for textures"), (APP_THUMBNAIL, "thumbnails for the files an app opens")];

pub enum Shared {
    WholePc,
    User(String),
}

pub struct Place {
    pub software: String,
    pub low_software: String,
    pub folder: PathBuf,
    pub start_menu: PathBuf,
    pub menu: bool,
    pub watch: bool,
    pub shared: Shared,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choices {
    pub thumbnails: Vec<&'static str>,
    pub first_frames: bool,
    pub opening: Vec<&'static str>,
    pub classic_menu: bool,
    pub new_menu: bool,
    pub start_menu: bool,
    pub updates: bool,
}

pub struct Installed {
    pub menu_declined: bool,
    pub chosen_elsewhere: Vec<&'static str>,
}

impl Place {
    pub fn standard() -> Result<Self> {
        let local = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?;
        Ok(Self { software: "Software".into(), low_software: r"Software\AppDataLow\Software".into(), folder: Path::new(&local).join("Programs").join(NAME), start_menu: shortcut::start_menu()?, menu: true, watch: true, shared: Shared::WholePc })
    }

    pub(crate) fn classes(&self, key: &str) -> String {
        format!("{}\\Classes\\{key}", self.software)
    }

    fn windows(&self, key: &str) -> String {
        format!("{}\\Microsoft\\Windows\\CurrentVersion\\{key}", self.software)
    }

    pub(crate) fn own(&self) -> String {
        format!("{}\\{NAME}", self.software)
    }

    // Explorer's preview pane runs at low integrity, which can only write under AppDataLow.
    fn own_low(&self) -> String {
        format!("{}\\{NAME}", self.low_software)
    }

    fn slots_of(&self, format: &Format) -> [(String, u64); 2] {
        let (thumbnail, preview) = if format.needs_folder { (FILE_THUMBNAIL, FILE_PREVIEW) } else { (STREAM_THUMBNAIL, STREAM_PREVIEW) };
        [(THUMBNAIL_SLOT, thumbnail), (PREVIEW_SLOT, preview)].map(|(slot, handler)| (self.slot(format.extension, slot), handler))
    }

    pub(crate) fn slot(&self, extension: &str, slot: &str) -> String {
        self.classes(&format!(".{extension}\\ShellEx\\{slot}"))
    }

    fn slots(&self) -> Vec<(&'static str, String, u64)> {
        let models = FORMATS.iter().flat_map(|format| self.slots_of(format).map(|(slot, handler)| (format.extension, slot, handler)));
        models.chain(IMAGES.into_iter().flat_map(|extension| [(THUMBNAIL_SLOT, IMAGE_THUMBNAIL), (PREVIEW_SLOT, FILE_PREVIEW)].map(|(slot, handler)| (extension, self.slot(extension, slot), handler)))).collect()
    }

    pub(crate) fn extension(&self, extension: &str) -> String {
        self.classes(&format!(".{extension}"))
    }

    fn list(&self, extension: &str) -> String {
        self.classes(&format!(".{extension}\\OpenWithProgids"))
    }

    fn verb(&self, extension: &str) -> String {
        self.classes(&format!("SystemFileAssociations\\.{extension}\\shell\\{NAME}"))
    }

    pub(crate) fn user_choice(&self, extension: &str) -> String {
        self.windows(&format!("Explorer\\FileExts\\.{extension}\\UserChoice"))
    }

    fn latest_user_choice(&self, extension: &str) -> String {
        self.windows(&format!("Explorer\\FileExts\\.{extension}\\UserChoiceLatest\\ProgId"))
    }

    fn chosen_app(&self, extension: &str) -> Result<Option<String>> {
        match read_text(&self.latest_user_choice(extension), "ProgId")? {
            Some(class) => Ok(Some(class)),
            None => read_text(&self.user_choice(extension), "ProgId"),
        }
    }

    pub(crate) fn opening_app(&self, extension: &str) -> Result<Option<String>> {
        let app = match self.chosen_app(extension)? {
            Some(class) => Some(class),
            None => self.class_text(&format!(".{extension}"))?,
        };
        Ok(app.filter(|class| !class.is_empty()))
    }

    fn shared(&self) -> (HKEY, &str) {
        match &self.shared {
            Shared::WholePc => (HKEY_LOCAL_MACHINE, r"Software\Classes"),
            Shared::User(key) => (HKEY_CURRENT_USER, key),
        }
    }

    pub(crate) fn shared_text(&self, key: &str) -> Result<Option<String>> {
        let (root, classes) = self.shared();
        read_text_in(root, &format!("{classes}\\{key}"), "")
    }

    pub(crate) fn class_text(&self, key: &str) -> Result<Option<String>> {
        self.class_value(key, "")
    }

    pub(crate) fn class_value(&self, key: &str, name: &str) -> Result<Option<String>> {
        if let Some(text) = read_text(&self.classes(key), name)? {
            return Ok(Some(text));
        }
        let (root, classes) = self.shared();
        read_text_in(root, &format!("{classes}\\{key}"), name)
    }

    pub(crate) fn ticked_handler(&self, extension: &str) -> Result<Option<u64>> {
        let ticked = ticked(self)?.unwrap_or_default();
        let Some(ticked) = ticked.split(',').find(|name| name.eq_ignore_ascii_case(extension)) else { return Ok(None) };
        let key = self.slot(ticked, THUMBNAIL_SLOT);
        let handler = self.slots().into_iter().find(|(_, slot, _)| *slot == key).map(|(.., handler)| handler);
        let first_frames = first_frames(self)?;
        Ok(handler.map(|handler| with_first_frames(ticked, handler, first_frames)))
    }

    fn user_choices(&self) -> String {
        self.windows("Explorer\\FileExts")
    }

    pub(crate) fn known_extensions(&self) -> Result<BTreeSet<String>> {
        let (root, classes) = self.shared();
        let mut found = BTreeSet::new();
        for (root, key) in [(root, classes), (HKEY_CURRENT_USER, &format!("{}\\Classes", self.software)), (HKEY_CURRENT_USER, &self.user_choices())] {
            found.extend(subkeys(root, key)?.iter().filter_map(|name| Some(name.strip_prefix('.')?.to_ascii_lowercase())));
        }
        Ok(found)
    }

    pub(crate) fn watched_keys(&self) -> [String; 2] {
        [format!("{}\\Classes", self.software), self.user_choices()]
    }

    pub(crate) fn wanted(&self, choices: &Choices, build: u64) -> Vec<(&'static str, &'static str, String)> {
        let ticked = self.slots().into_iter().filter(|(extension, ..)| choices.thumbnails.contains(extension));
        let wanted = ticked.map(|(extension, key, handler)| {
            let slot = if key.ends_with(THUMBNAIL_SLOT) { THUMBNAIL_SLOT } else { PREVIEW_SLOT };
            (extension, slot, braced(&class_id(with_first_frames(extension, handler, choices.first_frames), build)))
        });
        wanted.collect()
    }

    fn capabilities(&self) -> String {
        format!("{}\\Capabilities", self.own())
    }

    fn registered(&self) -> String {
        format!("{}\\RegisteredApplications", self.software)
    }

    fn sign_in(&self) -> String {
        self.windows("Run")
    }

    pub fn shortcut(&self) -> PathBuf {
        self.start_menu.join(format!("{NAME}.lnk"))
    }

    fn uninstall_entry(&self) -> String {
        self.windows(&format!("Uninstall\\{NAME}"))
    }
}

fn extensions() -> impl Iterator<Item = &'static str> {
    FORMATS.iter().map(|format| format.extension)
}

fn with_thumbnails() -> impl Iterator<Item = &'static str> {
    extensions().chain(IMAGES)
}

pub(crate) fn braced(id: &GUID) -> String {
    format!("{{{id:?}}}")
}

pub(crate) fn is_ours(class: &str) -> bool {
    let start = "{00000000-0000-0000-".len();
    HANDLERS.iter().any(|(handler, _)| class.get(..start) == braced(&class_id(*handler, 0)).get(..start))
}

fn checked(result: WIN32_ERROR, key: &str) -> Result<()> {
    result.ok().with_context(|| format!("the registry key {key} could not be changed"))
}

fn write(key: &str, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<()> {
    let (wide_key, wide_name) = (wide(key), wide(name));
    checked(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(wide_key.as_ptr()), PCWSTR(wide_name.as_ptr()), kind.0, Some(data.as_ptr() as _), data.len() as u32) }, key)
}

pub(crate) fn write_text(key: &str, name: &str, text: &str) -> Result<()> {
    let bytes: Vec<u8> = wide(text).iter().flat_map(|unit| unit.to_le_bytes()).collect();
    write(key, name, REG_SZ, &bytes)
}

fn write_number(key: &str, name: &str, value: u32) -> Result<()> {
    write(key, name, REG_DWORD, &value.to_le_bytes())
}

fn read_number(key: &str, name: &str) -> Result<Option<u32>> {
    let (wide_key, wide_name) = (wide(key), wide(name));
    let mut value = 0u32;
    let mut size = 4u32;
    let result = unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(wide_key.as_ptr()), PCWSTR(wide_name.as_ptr()), RRF_RT_REG_DWORD, None, Some(&mut value as *mut u32 as _), Some(&mut size)) };
    if missing(result) {
        return Ok(None);
    }
    checked(result, key)?;
    Ok(Some(value))
}

fn missing(result: WIN32_ERROR) -> bool {
    result == ERROR_FILE_NOT_FOUND || result == ERROR_PATH_NOT_FOUND
}

pub(crate) fn read_text(key: &str, name: &str) -> Result<Option<String>> {
    read_text_in(HKEY_CURRENT_USER, key, name)
}

pub(crate) fn read_text_in(root: HKEY, key: &str, name: &str) -> Result<Option<String>> {
    let (wide_key, wide_name) = (wide(key), wide(name));
    let mut data = vec![0u16; 2048];
    let mut size = data.len() as u32 * 2;
    let result = unsafe { RegGetValueW(root, PCWSTR(wide_key.as_ptr()), PCWSTR(wide_name.as_ptr()), RRF_RT_REG_SZ, None, Some(data.as_mut_ptr() as _), Some(&mut size)) };
    if missing(result) {
        return Ok(None);
    }
    checked(result, key)?;
    Ok(Some(String::from_utf16_lossy(&data[..(size as usize / 2).saturating_sub(1)])))
}

fn entries<T>(root: HKEY, key: &str, mut read: impl FnMut(HKEY, u32) -> (WIN32_ERROR, T)) -> Result<Vec<T>> {
    let wide_key = wide(key);
    let mut opened = HKEY::default();
    let result = unsafe { RegOpenKeyExW(root, PCWSTR(wide_key.as_ptr()), None, KEY_READ, &mut opened) };
    if missing(result) {
        return Ok(Vec::new());
    }
    checked(result, key)?;
    let mut found = Vec::new();
    let ended = loop {
        let (result, entry) = read(opened, found.len() as u32);
        if result.is_err() {
            break result;
        }
        found.push(entry);
    };
    let _ = unsafe { RegCloseKey(opened) };
    if ended == ERROR_NO_MORE_ITEMS { Ok(found) } else { checked(ended, key).map(|()| found) }
}

fn subkeys(root: HKEY, key: &str) -> Result<Vec<String>> {
    entries(root, key, |key, index| {
        let mut name = [0u16; 256];
        let mut size = name.len() as u32;
        let result = unsafe { RegEnumKeyExW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut size, None, None, None, None) };
        (result, until_nul(&name))
    })
}

pub(crate) fn texts(key: &str) -> Result<Vec<(String, String)>> {
    let names = entries(HKEY_CURRENT_USER, key, |key, index| {
        let mut name = vec![0u16; 16384];
        let mut size = name.len() as u32;
        let result = unsafe { RegEnumValueW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut size, None, None, None, None) };
        (result, until_nul(&name))
    })?;
    names.into_iter().filter_map(|name| read_text(key, &name).map(|text| Some((name, text?))).transpose()).collect()
}

pub(crate) fn remove_tree(key: &str) -> Result<()> {
    let wide_key = wide(key);
    let result = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(wide_key.as_ptr())) };
    if missing(result) { Ok(()) } else { checked(result, key) }
}

pub(crate) fn remove_value(key: &str, name: &str) -> Result<()> {
    let (wide_key, wide_name) = (wide(key), wide(name));
    let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(wide_key.as_ptr()), PCWSTR(wide_name.as_ptr())) };
    if missing(result) { Ok(()) } else { checked(result, key) }
}

pub(crate) fn take(place: &Place, key: &str, value: &str, ours: impl Fn(&str) -> bool) -> Result<()> {
    if let Some(previous) = read_text(key, "")?
        && !ours(&previous)
    {
        write_text(&place.own(), key, &previous)?;
    }
    write_text(key, "", value)
}

pub(crate) fn release(place: &Place, key: &str, ours: impl Fn(&str) -> bool, whole: bool) -> Result<()> {
    if !read_text(key, "")?.is_some_and(|value| ours(&value)) {
        return Ok(());
    }
    match read_text(&place.own(), key)? {
        Some(previous) => {
            write_text(key, "", &previous)?;
            remove_value(&place.own(), key)
        }
        None if whole => remove_tree(key),
        None => remove_value(key, ""),
    }
}

fn with_first_frames(extension: &str, handler: u64, first_frames: bool) -> u64 {
    if first_frames && extension == "png" && handler == IMAGE_THUMBNAIL { TEXTURE_THUMBNAIL } else { handler }
}

fn first_frames(place: &Place) -> Result<bool> {
    Ok(read_number(&place.own(), "FirstFrames")?.is_none_or(|value| value != 0))
}

fn ticked(place: &Place) -> Result<Option<String>> {
    read_text(&place.own(), "Thumbnails")
}

fn is_installed(place: &Place) -> Result<bool> {
    Ok(read_text(&place.uninstall_entry(), "DisplayName")?.is_some())
}

pub fn current(place: &Place) -> Result<Option<Choices>> {
    if !is_installed(place)? {
        return Ok(None);
    }
    let offered = read_text(&place.own(), "Offered")?;
    let new = |name: &str| offered.as_ref().is_some_and(|offered| offered.split(',').all(|known| known != name));
    let mut choices = Choices { thumbnails: Vec::new(), first_frames: first_frames(place)?, opening: Vec::new(), classic_menu: false, new_menu: place.menu && package::is_registered()?, start_menu: place.shortcut().is_file() || new(START_MENU), updates: updates_on(place)? };
    for format in &FORMATS {
        let starts_on = new(format.extension) && !EDITED.contains(&format.extension);
        if starts_on || read_text(&place.extension(format.extension), "")?.as_deref() == Some(PROGID) {
            choices.opening.push(format.extension);
        }
        choices.classic_menu |= read_text(&place.verb(format.extension), "")?.is_some();
    }
    let ticked = ticked(place)?;
    for extension in with_thumbnails() {
        let on = match &ticked {
            Some(ticked) => ticked.split(',').any(|name| name == extension),
            None => read_text(&place.slot(extension, THUMBNAIL_SLOT), "")?.is_some_and(|class| is_ours(&class)),
        };
        if on || new(extension) {
            choices.thumbnails.push(extension);
        }
    }
    Ok(Some(choices))
}

pub(crate) fn hold_current(place: &Place, attempts: &mut Attempts) -> Result<Option<usize>> {
    let Some(choices) = current(place)?.filter(|choices| !choices.thumbnails.is_empty()) else { return Ok(None) };
    let library = libraries(&place.folder)?.into_iter().next().with_context(|| format!("{LIBRARY} is missing from {}", place.folder.display()))?;
    let build = build_of(&library).with_context(|| format!("{} has no build in its name", library.display()))?;
    claim::hold(place, &choices, build, Some(attempts)).map(Some)
}

pub(crate) fn updates_on(place: &Place) -> Result<bool> {
    Ok(is_installed(place)? && read_number(&place.own(), "Updates")?.is_none_or(|value| value != 0))
}

pub(crate) fn last_check(place: &Place) -> Result<Option<SystemTime>> {
    Ok(read_text(&place.own(), "UpdateChecked")?.and_then(|text| text.parse().ok()).map(|seconds| UNIX_EPOCH + Duration::from_secs(seconds)))
}

pub(crate) fn ignored_update(place: &Place) -> Result<Option<String>> {
    read_text(&place.own(), "UpdateDeclined")
}

pub(crate) fn ignore_update(place: &Place, version: &str) -> Result<()> {
    write_text(&place.own(), "UpdateDeclined", version)
}

pub(crate) fn stop_ignoring_updates(place: &Place) -> Result<()> {
    remove_value(&place.own(), "UpdateDeclined")
}

pub fn previous_version(place: &Place) -> Result<Option<String>> {
    read_text(&place.uninstall_entry(), "DisplayVersion")
}

pub fn newer_version(place: &Place) -> Result<Option<String>> {
    Ok(previous_version(place)?.filter(|installed| crate::update::newer(installed, env!("CARGO_PKG_VERSION"))))
}

pub fn field_of_view(place: &Place) -> Result<Option<u32>> {
    let kept = read_number(&place.own_low(), "FieldOfView")?;
    if kept.is_some() { Ok(kept) } else { read_number(&place.own(), "FieldOfView") }
}

pub fn keep_field_of_view(place: &Place, degrees: u32) -> Result<()> {
    write_number(&place.own_low(), "FieldOfView", degrees)
}

pub(crate) fn checked_for_updates(place: &Place, at: SystemTime) -> Result<()> {
    write_text(&place.own(), "UpdateChecked", &at.duration_since(UNIX_EPOCH)?.as_secs().to_string())
}

pub fn defaults(place: &Place) -> Result<Choices> {
    let opening = extensions().filter(|extension| !EDITED.contains(extension)).collect();
    Ok(Choices { thumbnails: with_thumbnails().collect(), first_frames: true, opening, classic_menu: true, new_menu: place.menu && package::supported(), start_menu: true, updates: true })
}

pub(crate) fn refresh_shell() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

// Windows lets a file that is in use be renamed but not deleted or replaced.
fn clear_away(file: &Path) -> Result<()> {
    if !file.exists() || std::fs::remove_file(file).is_ok() {
        return Ok(());
    }
    static MOVED: AtomicU32 = AtomicU32::new(0);
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let name = format!("{NAME}-{stamp}-{}-{}", MOVED.fetch_add(1, Ordering::Relaxed), file.file_name().unwrap_or_default().to_string_lossy());
    std::fs::rename(file, std::env::temp_dir().join(name)).with_context(|| format!("{} is in use and could not be moved", file.display()))
}

fn is_library(name: &str) -> bool {
    name.starts_with(LIBRARY.trim_end_matches(".dll")) && name.ends_with(".dll")
}

fn until_nul(units: &[u16]) -> String {
    String::from_utf16_lossy(&units[..units.iter().position(|unit| *unit == 0).unwrap_or(units.len())])
}

fn stale(modules: &[String], installed: &[String]) -> bool {
    modules.iter().any(|module| {
        let module = module.to_ascii_lowercase();
        is_library(&module) && !installed.iter().any(|name| name.eq_ignore_ascii_case(&module))
    })
}

fn modules_of(process: u32) -> Vec<String> {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, process) }) else { return Vec::new() };
    let mut entry = MODULEENTRY32W { dwSize: size_of::<MODULEENTRY32W>() as u32, ..Default::default() };
    let mut names = Vec::new();
    let mut found = unsafe { Module32FirstW(snapshot, &mut entry) }.is_ok();
    while found {
        names.push(until_nul(&entry.szModule));
        found = unsafe { Module32NextW(snapshot, &mut entry) }.is_ok();
    }
    let _ = unsafe { CloseHandle(snapshot) };
    names
}

pub fn restart_previews(place: &Place) -> Result<usize> {
    let installed: Vec<String> = libraries(&place.folder)?.iter().filter_map(|library| Some(library.file_name()?.to_str()?.to_string())).collect();
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)? };
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut ended = 0;
    let mut found = unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok();
    while found {
        if until_nul(&entry.szExeFile).eq_ignore_ascii_case("prevhost.exe")
            && stale(&modules_of(entry.th32ProcessID), &installed)
            && let Ok(process) = unsafe { OpenProcess(PROCESS_TERMINATE, false, entry.th32ProcessID) }
        {
            if unsafe { TerminateProcess(process, 0) }.is_ok() {
                ended += 1;
            }
            let _ = unsafe { CloseHandle(process) };
        }
        found = unsafe { Process32NextW(snapshot, &mut entry) }.is_ok();
    }
    let _ = unsafe { CloseHandle(snapshot) };
    Ok(ended)
}

fn libraries(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let name = entry?.file_name();
        if name.to_str().is_some_and(is_library) {
            found.push(folder.join(name));
        }
    }
    Ok(found)
}

fn build_of(library: &Path) -> Option<u64> {
    u64::from_str_radix(library.file_stem()?.to_str()?.rsplit('_').next()?, 16).ok()
}

fn remove_library(library: &Path, place: &Place) -> Result<()> {
    if let Some(build) = build_of(library) {
        for (handler, _) in HANDLERS {
            let id = braced(&class_id(handler, build));
            remove_tree(&place.classes(&format!("CLSID\\{id}")))?;
            remove_value(&place.windows("PreviewHandlers"), &id)?;
        }
    }
    clear_away(library)
}

fn library_name(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    LIBRARY.replace(".dll", &format!("_{:016x}.dll", hasher.finish()))
}

pub fn differs(from: &Path, place: &Place) -> Result<bool> {
    if !is_installed(place)? || std::fs::canonicalize(from).ok() == std::fs::canonicalize(&place.folder).ok() {
        return Ok(false);
    }
    for name in [PROGRAM, MENU_LIBRARY].into_iter().chain(ui::runtime::FILES.iter().copied()) {
        if !same(&from.join(name), &place.folder.join(name)) {
            return Ok(true);
        }
    }
    let Some(source) = libraries(from)?.into_iter().next() else { return Ok(true) };
    Ok(!place.folder.join(library_name(&std::fs::read(source)?)).is_file())
}

fn same(a: &Path, b: &Path) -> bool {
    let (Ok(first), Ok(second)) = (std::fs::metadata(a), std::fs::metadata(b)) else { return false };
    first.len() == second.len() && std::fs::read(a).ok() == std::fs::read(b).ok()
}

fn copy_runtime(from: &Path, place: &Place) -> Result<()> {
    for name in ui::runtime::FILES {
        let (source, to) = (from.join(name), place.folder.join(name));
        if same(&source, &to) {
            continue;
        }
        if let Some(folder) = to.parent() {
            std::fs::create_dir_all(folder).with_context(|| format!("{} could not be created", folder.display()))?;
        }
        clear_away(&to)?;
        std::fs::copy(&source, &to).with_context(|| format!("{} could not be written", to.display()))?;
    }
    Ok(())
}

fn remove_runtime(place: &Place) -> Result<()> {
    for name in ui::runtime::FILES {
        clear_away(&place.folder.join(name))?;
    }
    let mut folders: Vec<&Path> = ui::runtime::FILES.iter().flat_map(|name| Path::new(name).ancestors().skip(1)).filter(|folder| !folder.as_os_str().is_empty()).collect();
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
    folders.dedup();
    for folder in folders {
        let _ = std::fs::remove_dir(place.folder.join(folder));
    }
    Ok(())
}

fn copy_library(from: &Path, place: &Place) -> Result<PathBuf> {
    let bytes = std::fs::read(from)?;
    let to = place.folder.join(library_name(&bytes));
    for old in libraries(&place.folder)?.iter().filter(|old| **old != to) {
        remove_library(old, place)?;
    }
    if !to.is_file() {
        std::fs::write(&to, bytes).with_context(|| format!("{} could not be written", to.display()))?;
    }
    Ok(to)
}

pub fn install(from: &Path, place: &Place, choices: &Choices) -> Result<Installed> {
    if !place.watch {
        return put_in_place(from, place, choices);
    }
    watcher::stop()?;
    let installed = put_in_place(from, place, choices);
    let started = if read_text(&place.sign_in(), NAME)?.is_some() { watcher::start(place) } else { Ok(()) };
    installed.and_then(|installed| started.map(|()| installed))
}

fn put_in_place(from: &Path, place: &Place, choices: &Choices) -> Result<Installed> {
    ensure!(from.join(PROGRAM).is_file(), "{PROGRAM} is missing from {}", from.display());
    ensure!(from.join(MENU_LIBRARY).is_file(), "{MENU_LIBRARY} is missing from {}", from.display());
    ensure!(ui::runtime::is_beside(from), "the WinUI runtime is missing from {}", from.display());
    let source = libraries(from)?.into_iter().next().with_context(|| format!("{LIBRARY} is missing from {}", from.display()))?;
    std::fs::create_dir_all(&place.folder).with_context(|| format!("{} could not be created", place.folder.display()))?;
    let in_place = std::fs::canonicalize(from)? == std::fs::canonicalize(&place.folder)?;
    if !in_place {
        for name in [PROGRAM, MENU_LIBRARY] {
            let to = place.folder.join(name);
            clear_away(&to)?;
            std::fs::copy(from.join(name), &to).with_context(|| format!("{} could not be written", to.display()))?;
        }
        copy_runtime(from, place)?;
    }
    let library = match source.file_name() {
        Some(name) if in_place && build_of(&source).is_some() => place.folder.join(name),
        _ => copy_library(&source, place)?,
    };
    let build = build_of(&library).with_context(|| format!("{} has no build in its name", library.display()))?;
    let library = library.display().to_string();
    let program = place.folder.join(PROGRAM).display().to_string();
    let icon = format!("{program},0");
    let open = format!("\"{program}\" \"%1\"");

    for (handler, name) in HANDLERS {
        let id = class_id(handler, build);
        let class = place.classes(&format!("CLSID\\{}", braced(&id)));
        let name = format!("{NAME} {name}");
        write_text(&class, "", &name)?;
        write_text(&format!("{class}\\InprocServer32"), "", &library)?;
        write_text(&format!("{class}\\InprocServer32"), "ThreadingModel", "Apartment")?;
        if handler == STREAM_PREVIEW || handler == FILE_PREVIEW {
            write_text(&class, "AppID", PREVIEW_HOST)?;
            write_text(&place.windows("PreviewHandlers"), &braced(&id), &name)?;
        }
        if [FILE_THUMBNAIL, TEXTURE_THUMBNAIL, APP_THUMBNAIL].contains(&handler) {
            write_number(&class, "DisableProcessIsolation", 1)?;
        }
    }

    let progid = place.classes(PROGID);
    write_text(&progid, "", "3D model")?;
    write_text(&format!("{progid}\\DefaultIcon"), "", &icon)?;
    write_text(&format!("{progid}\\shell\\open\\command"), "", &open)?;
    let capabilities = place.capabilities();
    write_text(&capabilities, "ApplicationName", NAME)?;
    write_text(&capabilities, "ApplicationDescription", "3D model viewer")?;
    write_text(&place.registered(), NAME, &capabilities)?;
    for format in &FORMATS {
        let extension = format.extension;
        write_text(&place.list(extension), PROGID, "")?;
        write_text(&format!("{capabilities}\\FileAssociations"), &format!(".{extension}"), PROGID)?;
        if choices.opening.contains(&extension) {
            take(place, &place.extension(extension), PROGID, |class| class == PROGID)?;
        } else {
            release(place, &place.extension(extension), |class| class == PROGID, false)?;
        }
        let verb = place.verb(extension);
        if choices.classic_menu {
            write_text(&verb, "", PREVIEW_VERB)?;
            write_text(&verb, "Icon", &icon)?;
            write_text(&format!("{verb}\\command"), "", &open)?;
        } else {
            remove_tree(&verb)?;
        }
    }
    claim::restore_apps(place)?;
    for (extension, slot, _) in place.slots().iter().filter(|(extension, ..)| !choices.thumbnails.contains(extension)) {
        release(place, slot, is_ours, true)?;
        claim::forget(place, extension)?;
    }
    claim::hold(place, choices, build, None)?;
    write_text(&place.own(), "Thumbnails", &choices.thumbnails.join(","))?;
    if choices.thumbnails.is_empty() {
        remove_value(&place.sign_in(), NAME)?;
    } else {
        write_text(&place.sign_in(), NAME, &watcher::command(place))?;
    }

    if choices.start_menu {
        shortcut::create(&place.shortcut(), &place.folder.join(PROGRAM), "3D model viewer")?;
    } else {
        shortcut::remove(&place.shortcut())?;
    }
    write_number(&place.own(), "Updates", choices.updates.into())?;
    write_number(&place.own(), "FirstFrames", choices.first_frames.into())?;
    write_text(&place.own(), "Offered", &with_thumbnails().chain([START_MENU]).collect::<Vec<_>>().join(","))?;
    let entry = place.uninstall_entry();
    write_text(&entry, "DisplayName", NAME)?;
    write_text(&entry, "DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    write_text(&entry, "DisplayIcon", &program)?;
    write_text(&entry, "InstallLocation", &place.folder.display().to_string())?;
    write_text(&entry, "UninstallString", &format!("\"{program}\" --uninstall"))?;
    write_number(&entry, "NoModify", 1)?;
    write_number(&entry, "NoRepair", 1)?;
    refresh_shell();
    let menu_declined = match (place.menu, choices.new_menu) {
        (true, true) => !package::register(&place.folder)?,
        (true, false) => {
            package::unregister()?;
            false
        }
        (false, _) => false,
    };
    let mut chosen_elsewhere = Vec::new();
    for extension in &choices.opening {
        if place.chosen_app(extension)?.is_some_and(|class| class != PROGID) {
            chosen_elsewhere.push(*extension);
        }
    }
    Ok(Installed { menu_declined, chosen_elsewhere })
}

pub fn uninstall(place: &Place) -> Result<()> {
    if place.watch {
        watcher::stop()?;
    }
    if place.menu {
        package::unregister()?;
    }
    remove_value(&place.sign_in(), NAME)?;
    claim::restore_apps(place)?;
    for (_, slot, _) in place.slots() {
        release(place, &slot, is_ours, true)?;
    }
    for format in &FORMATS {
        release(place, &place.extension(format.extension), |class| class == PROGID, false)?;
        remove_value(&place.list(format.extension), PROGID)?;
        remove_tree(&place.verb(format.extension))?;
    }
    remove_tree(&place.classes(PROGID))?;
    remove_value(&place.registered(), NAME)?;
    shortcut::remove(&place.shortcut())?;
    remove_tree(&place.own())?;
    remove_tree(&place.own_low())?;
    remove_tree(&place.uninstall_entry())?;
    refresh_shell();
    if place.folder.is_dir() {
        clear_away(&place.folder.join(PROGRAM))?;
        clear_away(&place.folder.join(MENU_LIBRARY))?;
        remove_runtime(place)?;
        for library in libraries(&place.folder)? {
            remove_library(&library, place)?;
        }
        std::fs::remove_dir(&place.folder).with_context(|| format!("{} could not be removed", place.folder.display()))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::update::{due, put_off};
    use std::collections::BTreeMap;
    use ui::changes::PutOff;
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW};
    use windows::Win32::Security::{CreateWellKnownSid, DuplicateTokenEx, PSID, RevertToSelf, SECURITY_MAX_SID_SIZE, SID_AND_ATTRIBUTES, SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenImpersonation, TokenIntegrityLevel, WinLowLabelSid};
    use windows::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken, SetThreadToken};

    pub(crate) struct Sandbox {
        software: String,
        shared: String,
        base: PathBuf,
        pub(crate) from: PathBuf,
        pub(crate) place: Place,
    }

    impl Sandbox {
        pub(crate) fn new(name: &str) -> Self {
            let software = format!("Software\\FocusViewerTest{name}{}", std::process::id());
            let base = std::env::temp_dir().join(format!("focusviewer-test-{name}-{}", std::process::id()));
            let from = base.join("from");
            std::fs::create_dir_all(&from).unwrap();
            std::fs::create_dir_all(base.join("start menu")).unwrap();
            for name in [PROGRAM, LIBRARY, MENU_LIBRARY].into_iter().chain(ui::runtime::FILES.iter().copied()) {
                let file = from.join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, name).unwrap();
            }
            let low_software = format!("Software\\AppDataLow\\Software\\FocusViewerTest{name}{}", std::process::id());
            let shared = format!("{software}Shared");
            let place = Place { software: software.clone(), low_software, folder: base.join("to"), start_menu: base.join("start menu"), menu: false, watch: false, shared: Shared::User(shared.clone()) };
            Self { software, shared, base, from, place }
        }

        pub(crate) fn write_shared(&self, key: &str, text: &str) {
            write_text(&format!("{}\\{key}", self.shared), "", text).unwrap();
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = remove_tree(&self.software);
            let _ = remove_tree(&self.shared);
            let _ = remove_tree(&self.place.low_software);
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn at_low_integrity<T>(work: impl FnOnce() -> T) -> T {
        unsafe {
            let (mut own, mut low) = (Default::default(), Default::default());
            OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &mut own).unwrap();
            DuplicateTokenEx(own, TOKEN_IMPERSONATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT, None, SecurityImpersonation, TokenImpersonation, &mut low).unwrap();
            let mut label = [0u32; SECURITY_MAX_SID_SIZE as usize / 4];
            let mut size = SECURITY_MAX_SID_SIZE;
            let label = PSID(label.as_mut_ptr().cast());
            CreateWellKnownSid(WinLowLabelSid, None, Some(label), &mut size).unwrap();
            let level = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: label, Attributes: SE_GROUP_INTEGRITY as u32 } };
            SetTokenInformation(low, TokenIntegrityLevel, (&raw const level).cast(), size_of_val(&level) as u32).unwrap();
            SetThreadToken(None, Some(low)).unwrap();
            let result = work();
            RevertToSelf().unwrap();
            CloseHandle(low).unwrap();
            CloseHandle(own).unwrap();
            result
        }
    }

    #[test]
    fn the_field_of_view_can_be_kept_from_the_preview_pane() {
        let sandbox = Sandbox::new("LowFov");
        let place = &sandbox.place;
        write_number(&place.own(), "FieldOfView", 60).unwrap();
        assert_eq!(at_low_integrity(|| field_of_view(place)).unwrap(), Some(60));
        for degrees in [90, 0] {
            at_low_integrity(|| keep_field_of_view(place, degrees)).unwrap();
            assert_eq!(at_low_integrity(|| field_of_view(place)).unwrap(), Some(degrees));
            assert_eq!(field_of_view(place).unwrap(), Some(degrees));
        }
        remove_tree(&place.low_software).unwrap();
        keep_field_of_view(place, 30).unwrap();
        at_low_integrity(|| keep_field_of_view(place, 45)).unwrap();
        assert_eq!(field_of_view(place).unwrap(), Some(45));
    }

    const OTHER: &str = "{F3D0F3D0-7D37-4CCC-8999-4FDDDEBC5BE6}";

    fn glb() -> &'static Format {
        FORMATS.iter().find(|format| format.extension == "glb").unwrap()
    }

    pub(crate) fn everything() -> Choices {
        Choices { thumbnails: with_thumbnails().collect(), first_frames: false, opening: extensions().collect(), classic_menu: true, new_menu: false, start_menu: true, updates: true }
    }

    #[test]
    fn puts_everything_back() {
        let sandbox = Sandbox::new("back");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let slots: Vec<(String, u64)> = place.slots().into_iter().map(|(_, slot, handler)| (slot, handler)).collect();
        write_text(&slots[0].0, "", OTHER).unwrap();
        let glb = place.extension("glb");
        write_text(&glb, "", "Other.Viewer").unwrap();
        let choices = everything();

        install(from, place, &choices).unwrap();
        install(from, place, &choices).unwrap();
        let old = libraries(&place.folder).unwrap();
        std::fs::write(from.join(LIBRARY), "newer").unwrap();
        install(from, place, &choices).unwrap();
        let new = libraries(&place.folder).unwrap();
        assert!(old.len() == 1 && new.len() == 1 && old != new);
        assert_eq!(std::fs::read(&new[0]).unwrap(), b"newer");
        install(&place.folder, place, &choices).unwrap();
        assert_eq!(libraries(&place.folder).unwrap(), new);
        let class = |library: &Path, handler: u64| braced(&class_id(handler, build_of(library).unwrap()));
        for (slot, handler) in &slots {
            assert_eq!(read_text(slot, "").unwrap(), Some(class(&new[0], *handler)));
        }
        let server = |library: &Path| read_text(&place.classes(&format!("CLSID\\{}\\InprocServer32", class(library, STREAM_THUMBNAIL))), "").unwrap();
        assert_eq!(server(&new[0]), Some(new[0].display().to_string()));
        assert_eq!(server(&old[0]), None);
        assert_eq!(read_text(&place.own(), &slots[0].0).unwrap().as_deref(), Some(OTHER));
        assert_eq!(read_text(&glb, "").unwrap().as_deref(), Some(PROGID));
        let verb = place.verb("glb");
        assert_eq!(read_text(&verb, "").unwrap().as_deref(), Some(PREVIEW_VERB));
        assert_eq!(current(place).unwrap(), Some(choices));

        uninstall(place).unwrap();
        assert_eq!(read_text(&slots[0].0, "").unwrap().as_deref(), Some(OTHER));
        for (slot, _) in &slots[1..] {
            assert_eq!(read_text(slot, "").unwrap(), None);
        }
        assert_eq!(read_text(&glb, "").unwrap().as_deref(), Some("Other.Viewer"));
        assert_eq!(read_text(&place.extension("stl"), "").unwrap(), None);
        assert_eq!(read_text(&place.classes(PROGID), "").unwrap(), None);
        assert_eq!(read_text(&verb, "").unwrap(), None);
        assert_eq!(read_text(&place.registered(), NAME).unwrap(), None);
        assert!(!place.folder.exists());
        assert_eq!(server(&new[0]), None);
        assert_eq!(current(place).unwrap(), None);
        uninstall(place).unwrap();
    }

    #[test]
    fn a_different_build_is_an_update() {
        let sandbox = Sandbox::new("differs");
        let (from, place) = (&sandbox.from, &sandbox.place);
        assert!(!differs(from, place).unwrap());
        install(from, place, &everything()).unwrap();
        assert!(!differs(from, place).unwrap());
        assert!(!differs(&place.folder, place).unwrap());
        for name in [PROGRAM, MENU_LIBRARY, LIBRARY] {
            let before = std::fs::read(from.join(name)).unwrap();
            std::fs::write(from.join(name), "a newer build").unwrap();
            assert!(differs(from, place).unwrap(), "{name}");
            assert!(!differs(&place.folder, place).unwrap(), "{name}");
            std::fs::write(from.join(name), before).unwrap();
            assert!(!differs(from, place).unwrap(), "{name}");
        }
        uninstall(place).unwrap();
        assert!(!differs(from, place).unwrap());
    }

    #[test]
    fn a_rerun_changes_only_what_was_unticked() {
        let sandbox = Sandbox::new("rerun");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let [(thumbnail, _), (preview, _)] = place.slots_of(glb());
        write_text(&thumbnail, "", OTHER).unwrap();
        write_text(&place.extension("glb"), "", "Other.Viewer").unwrap();
        install(from, place, &everything()).unwrap();

        let mut fewer = everything();
        fewer.thumbnails.retain(|extension| *extension != "glb");
        fewer.opening.retain(|extension| *extension != "glb" && *extension != "stl");
        fewer.classic_menu = false;
        install(from, place, &fewer).unwrap();
        assert_eq!(read_text(&thumbnail, "").unwrap().as_deref(), Some(OTHER));
        assert_eq!(read_text(&preview, "").unwrap(), None);
        assert_eq!(read_text(&place.extension("glb"), "").unwrap().as_deref(), Some("Other.Viewer"));
        assert_eq!(read_text(&place.extension("stl"), "").unwrap(), None);
        assert_eq!(read_text(&place.list("glb"), PROGID).unwrap().as_deref(), Some(""));
        assert_eq!(read_text(&place.verb("obj"), "").unwrap(), None);
        assert_eq!(read_text(&place.extension("obj"), "").unwrap().as_deref(), Some(PROGID));
        assert_eq!(current(place).unwrap(), Some(fewer));

        install(from, place, &everything()).unwrap();
        assert_eq!(current(place).unwrap(), Some(everything()));
        assert_eq!(read_text(&place.own(), &thumbnail).unwrap().as_deref(), Some(OTHER));
        uninstall(place).unwrap();
        assert_eq!(read_text(&thumbnail, "").unwrap().as_deref(), Some(OTHER));
        assert_eq!(read_text(&place.extension("glb"), "").unwrap().as_deref(), Some("Other.Viewer"));
    }

    #[test]
    fn updates_stay_on_until_turned_off_and_check_once_a_day() {
        let sandbox = Sandbox::new("updates");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let now = SystemTime::now();
        assert!(!due(place, now).unwrap(), "nothing is installed yet");
        assert!(defaults(place).unwrap().updates);
        install(from, place, &everything()).unwrap();
        assert!(current(place).unwrap().unwrap().updates);
        assert!(due(place, now).unwrap(), "a new install has never checked");
        checked_for_updates(place, now).unwrap();
        assert!(!due(place, now + Duration::from_secs(23 * 60 * 60)).unwrap());
        assert!(due(place, now + Duration::from_secs(25 * 60 * 60)).unwrap());
        install(from, place, &Choices { updates: false, ..everything() }).unwrap();
        assert!(!current(place).unwrap().unwrap().updates);
        assert!(!due(place, now + Duration::from_secs(25 * 60 * 60)).unwrap());
    }

    #[test]
    fn an_install_leaves_its_version_for_the_next_one() {
        let sandbox = Sandbox::new("previous");
        let (from, place) = (&sandbox.from, &sandbox.place);
        assert_eq!(previous_version(place).unwrap(), None);
        install(from, place, &everything()).unwrap();
        assert_eq!(previous_version(place).unwrap().as_deref(), Some(env!("CARGO_PKG_VERSION")));
        for (version, newer) in [(env!("CARGO_PKG_VERSION"), false), ("0.0.1", false), ("99.0.0", true)] {
            write_text(&place.uninstall_entry(), "DisplayVersion", version).unwrap();
            assert_eq!(newer_version(place).unwrap().as_deref(), newer.then_some(version));
        }
        uninstall(place).unwrap();
        assert_eq!(previous_version(place).unwrap(), None);
    }

    #[test]
    fn an_update_turns_on_what_is_new_and_keeps_the_rest() {
        let sandbox = Sandbox::new("newdefaults");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let old = Choices { thumbnails: vec!["glb", "obj"], first_frames: true, opening: vec!["stl"], classic_menu: false, new_menu: false, start_menu: false, updates: false };
        install(from, place, &old).unwrap();
        assert_eq!(current(place).unwrap().unwrap(), old);

        write_text(&place.own(), "Offered", &extensions().collect::<Vec<_>>().join(",")).unwrap();
        remove_value(&place.own(), "FirstFrames").unwrap();
        let updated = current(place).unwrap().unwrap();
        assert_eq!(updated, Choices { thumbnails: ["glb", "obj"].into_iter().chain(IMAGES).collect(), start_menu: true, ..old.clone() });
        install(from, place, &updated).unwrap();
        assert!(place.shortcut().is_file());
        assert_eq!(current(place).unwrap().unwrap(), updated);
        install(from, place, &old).unwrap();
        assert_eq!(current(place).unwrap().unwrap(), old, "what is turned off after that stays off");

        let before_two_formats: Vec<_> = with_thumbnails().filter(|extension| !["fbx", "json"].contains(extension)).chain([START_MENU]).collect();
        write_text(&place.own(), "Offered", &before_two_formats.join(",")).unwrap();
        let updated = current(place).unwrap().unwrap();
        assert!(["fbx", "json"].iter().all(|extension| updated.thumbnails.contains(extension)));
        assert_eq!((updated.thumbnails.len(), updated.start_menu), (4, false));
        assert!(updated.opening.contains(&"fbx") && updated.opening.contains(&"stl") && updated.opening.len() == 2);
    }

    #[test]
    fn an_ignored_update_is_remembered_until_uninstall() {
        let sandbox = Sandbox::new("ignored");
        let (from, place) = (&sandbox.from, &sandbox.place);
        install(from, place, &everything()).unwrap();
        assert_eq!(ignored_update(place).unwrap(), None);
        put_off(place, "9.9.9", PutOff::Ignore).unwrap();
        assert_eq!(ignored_update(place).unwrap().as_deref(), Some("9.9.9"));
        install(from, place, &everything()).unwrap();
        assert_eq!(ignored_update(place).unwrap().as_deref(), Some("9.9.9"), "saving settings forgot the ignored update");
        uninstall(place).unwrap();
        assert_eq!(ignored_update(place).unwrap(), None);
    }

    #[test]
    fn reminding_later_waits_a_day_even_for_an_ignored_update() {
        let sandbox = Sandbox::new("later");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let now = SystemTime::now();
        install(from, place, &everything()).unwrap();
        checked_for_updates(place, now - Duration::from_secs(48 * 60 * 60)).unwrap();
        put_off(place, "9.9.9", PutOff::Ignore).unwrap();
        assert!(due(place, now).unwrap());
        put_off(place, "9.9.9", PutOff::RemindLater).unwrap();
        assert_eq!(ignored_update(place).unwrap(), None);
        install(from, place, &everything()).unwrap();
        assert!(!due(place, now + Duration::from_secs(23 * 60 * 60)).unwrap());
        assert!(due(place, now + Duration::from_secs(25 * 60 * 60)).unwrap());
    }

    #[test]
    fn defaults_open_every_format_except_ones_edited_in_other_apps() {
        let sandbox = Sandbox::new("defaults");
        let place = &sandbox.place;
        write_text(&place.extension("glb"), "", "Other.Viewer").unwrap();
        write_text(&place.user_choice("stl"), "ProgId", "Other.Slicer").unwrap();
        let choices = defaults(place).unwrap();
        assert_eq!(choices.thumbnails.len(), FORMATS.len() + IMAGES.len());
        let left: Vec<&str> = FORMATS.iter().map(|format| format.extension).filter(|extension| !choices.opening.contains(extension)).collect();
        assert_eq!(left, ["bbmodel", "json", "jem", "jpm"]);
        assert!(choices.classic_menu && !choices.new_menu);
    }

    #[test]
    fn reports_formats_whose_default_only_the_user_can_change() {
        let sandbox = Sandbox::new("elsewhere");
        let (from, place) = (&sandbox.from, &sandbox.place);
        write_text(&place.user_choice("stl"), "ProgId", "Other.Slicer").unwrap();
        let installed = install(from, place, &everything()).unwrap();
        assert_eq!(installed.chosen_elsewhere, ["stl"]);
        assert!(!installed.menu_declined);
        uninstall(place).unwrap();
    }

    #[derive(Clone, Debug, PartialEq)]
    pub(crate) enum Value {
        Text(String),
        Number(u32),
        Other(u32, Vec<u8>),
    }

    pub(crate) type Snapshot = BTreeMap<String, BTreeMap<String, Value>>;

    fn snapshot(root: &str) -> Snapshot {
        let mut found = Snapshot::new();
        walk(root, "", &mut found);
        found
    }

    fn walk(root: &str, path: &str, found: &mut Snapshot) {
        let full = if path.is_empty() { root.to_string() } else { format!("{root}\\{path}") };
        let wide_key = wide(&full);
        let mut key = HKEY::default();
        let opened = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(wide_key.as_ptr()), None, KEY_READ, &mut key) };
        if missing(opened) {
            return;
        }
        checked(opened, &full).unwrap();
        let mut values = BTreeMap::new();
        for index in 0.. {
            let mut name = vec![0u16; 16384];
            let mut name_size = name.len() as u32;
            let mut kind = 0u32;
            let mut data = vec![0u8; 65536];
            let mut data_size = data.len() as u32;
            let result = unsafe { RegEnumValueW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut name_size, None, Some(&mut kind), Some(data.as_mut_ptr()), Some(&mut data_size)) };
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }
            checked(result, &full).unwrap();
            data.truncate(data_size as usize);
            let value = match REG_VALUE_TYPE(kind) {
                REG_SZ => Value::Text(String::from_utf16_lossy(&data.chunks(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect::<Vec<u16>>()).trim_end_matches('\0').to_string()),
                REG_DWORD => Value::Number(u32::from_le_bytes(data[..4].try_into().unwrap())),
                _ => Value::Other(kind, data),
            };
            values.insert(String::from_utf16_lossy(&name[..name_size as usize]), value);
        }
        let mut children = Vec::new();
        for index in 0.. {
            let mut name = vec![0u16; 256];
            let mut name_size = name.len() as u32;
            let result = unsafe { RegEnumKeyExW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut name_size, None, None, None, None) };
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }
            checked(result, &full).unwrap();
            children.push(String::from_utf16_lossy(&name[..name_size as usize]));
        }
        let _ = unsafe { RegCloseKey(key) };
        found.insert(path.to_string(), values);
        for child in children {
            walk(root, &if path.is_empty() { child.clone() } else { format!("{path}\\{child}") }, found);
        }
    }

    pub(crate) fn with_values(snapshot: &Snapshot) -> Snapshot {
        snapshot.iter().filter(|(_, values)| !values.is_empty()).map(|(key, values)| (key.clone(), values.clone())).collect()
    }

    fn same(actual: &Snapshot, expected: &Snapshot) {
        for key in expected.keys().chain(actual.keys()) {
            assert_eq!(actual.get(key), expected.get(key), "{key}");
        }
    }

    impl Sandbox {
        fn relative(&self, key: &str) -> String {
            key.strip_prefix(&format!("{}\\", self.software)).unwrap().to_string()
        }

        pub(crate) fn snapshot(&self) -> Snapshot {
            snapshot(&self.software)
        }
    }

    pub(crate) fn nothing() -> Choices {
        Choices { thumbnails: Vec::new(), first_frames: false, opening: Vec::new(), classic_menu: false, new_menu: false, start_menu: false, updates: true }
    }

    fn installed_library(place: &Place) -> PathBuf {
        let found = libraries(&place.folder).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        found.into_iter().next().unwrap()
    }

    #[test]
    fn the_start_menu_shortcut_follows_the_choice_and_opens_the_program() {
        let sandbox = Sandbox::new("shortcut");
        let (from, place) = (&sandbox.from, &sandbox.place);
        install(from, place, &everything()).unwrap();
        assert!(current(place).unwrap().unwrap().start_menu);
        let program = std::fs::canonicalize(place.folder.join(PROGRAM)).unwrap();
        assert_eq!(std::fs::canonicalize(shortcut::target(&place.shortcut())).unwrap(), program);
        install(from, place, &Choices { start_menu: false, ..everything() }).unwrap();
        assert!(!place.shortcut().exists() && !current(place).unwrap().unwrap().start_menu);
        install(from, place, &everything()).unwrap();
        uninstall(place).unwrap();
        assert!(!place.shortcut().exists());
    }

    #[test]
    fn writes_exactly_the_expected_registry() {
        let sandbox = Sandbox::new("exact");
        let (from, place) = (&sandbox.from, &sandbox.place);
        install(from, place, &everything()).unwrap();
        let library = installed_library(place);
        let build = build_of(&library).unwrap();
        let program = place.folder.join(PROGRAM).display().to_string();

        let mut expected = Snapshot::new();
        let mut text = |key: String, name: &str, value: &str| {
            expected.entry(sandbox.relative(&key)).or_default().insert(name.to_string(), Value::Text(value.to_string()));
        };
        for (handler, name) in HANDLERS {
            let id = braced(&class_id(handler, build));
            let class = place.classes(&format!("CLSID\\{id}"));
            text(class.clone(), "", &format!("FocusViewer {name}"));
            text(format!("{class}\\InprocServer32"), "", &library.display().to_string());
            text(format!("{class}\\InprocServer32"), "ThreadingModel", "Apartment");
            if handler == STREAM_PREVIEW || handler == FILE_PREVIEW {
                text(class.clone(), "AppID", PREVIEW_HOST);
                text(place.windows("PreviewHandlers"), &id, &format!("FocusViewer {name}"));
            }
        }
        text(place.classes(PROGID), "", "3D model");
        text(place.classes(&format!("{PROGID}\\DefaultIcon")), "", &format!("{program},0"));
        text(place.classes(&format!("{PROGID}\\shell\\open\\command")), "", &format!("\"{program}\" \"%1\""));
        text(place.capabilities(), "ApplicationName", "FocusViewer");
        text(place.capabilities(), "ApplicationDescription", "3D model viewer");
        text(place.registered(), "FocusViewer", &format!("{}\\FocusViewer\\Capabilities", sandbox.software));
        for format in &FORMATS {
            let extension = format.extension;
            let (thumbnail, preview) = if format.needs_folder { (FILE_THUMBNAIL, FILE_PREVIEW) } else { (STREAM_THUMBNAIL, STREAM_PREVIEW) };
            text(place.list(extension), PROGID, "");
            text(format!("{}\\FileAssociations", place.capabilities()), &format!(".{extension}"), PROGID);
            text(place.classes(&format!(".{extension}\\ShellEx\\{THUMBNAIL_SLOT}")), "", &braced(&class_id(thumbnail, build)));
            text(place.classes(&format!(".{extension}\\ShellEx\\{PREVIEW_SLOT}")), "", &braced(&class_id(preview, build)));
            text(place.extension(extension), "", PROGID);
            text(place.verb(extension), "", "Preview with FocusViewer");
            text(place.verb(extension), "Icon", &format!("{program},0"));
            text(format!("{}\\command", place.verb(extension)), "", &format!("\"{program}\" \"%1\""));
        }
        for extension in IMAGES {
            text(place.classes(&format!(".{extension}\\ShellEx\\{THUMBNAIL_SLOT}")), "", &braced(&class_id(IMAGE_THUMBNAIL, build)));
            text(place.classes(&format!(".{extension}\\ShellEx\\{PREVIEW_SLOT}")), "", &braced(&class_id(FILE_PREVIEW, build)));
        }
        let entry = place.windows("Uninstall\\FocusViewer");
        text(entry.clone(), "DisplayName", "FocusViewer");
        text(entry.clone(), "DisplayVersion", env!("CARGO_PKG_VERSION"));
        text(entry.clone(), "DisplayIcon", &program);
        text(entry.clone(), "InstallLocation", &place.folder.display().to_string());
        text(entry.clone(), "UninstallString", &format!("\"{program}\" --uninstall"));
        text(place.own(), "Thumbnails", &FORMATS.iter().map(|format| format.extension).chain(IMAGES).collect::<Vec<_>>().join(","));
        text(place.windows("Run"), "FocusViewer", &format!("\"{program}\" --watch"));
        text(place.own(), "Offered", &FORMATS.iter().map(|format| format.extension).chain(IMAGES).chain(["start menu"]).collect::<Vec<_>>().join(","));
        let mut number = |key: String, name: &str, value: u32| {
            expected.entry(sandbox.relative(&key)).or_default().insert(name.to_string(), Value::Number(value));
        };
        for handler in [FILE_THUMBNAIL, TEXTURE_THUMBNAIL, APP_THUMBNAIL] {
            number(place.classes(&format!("CLSID\\{}", braced(&class_id(handler, build)))), "DisableProcessIsolation", 1);
        }
        number(entry.clone(), "NoModify", 1);
        number(entry, "NoRepair", 1);
        number(place.own(), "Updates", 1);
        number(place.own(), "FirstFrames", 0);

        same(&with_values(&sandbox.snapshot()), &expected);
        for handler in [STREAM_THUMBNAIL, IMAGE_THUMBNAIL] {
            assert_eq!(read_number(&place.classes(&format!("CLSID\\{}", braced(&class_id(handler, build)))), "DisableProcessIsolation").unwrap(), None);
        }
        for (handler, _) in HANDLERS {
            assert!(is_ours(&braced(&class_id(handler, build))));
            assert_eq!(handler_of(&class_id(handler, build)), handler);
        }
        assert!(!is_ours(OTHER));
        assert!(!is_ours(""));
        uninstall(place).unwrap();
    }

    #[test]
    fn empty_choices_register_the_app_but_take_nothing() {
        let sandbox = Sandbox::new("empty");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let installed = install(from, place, &nothing()).unwrap();
        assert!(installed.chosen_elsewhere.is_empty() && !installed.menu_declined);
        for format in &FORMATS {
            assert_eq!(read_text(&place.extension(format.extension), "").unwrap(), None);
            assert_eq!(read_text(&place.verb(format.extension), "").unwrap(), None);
            assert_eq!(read_text(&place.list(format.extension), PROGID).unwrap().as_deref(), Some(""));
        }
        for (_, slot, _) in place.slots() {
            assert_eq!(read_text(&slot, "").unwrap(), None);
        }
        assert_eq!(read_text(&place.classes(PROGID), "").unwrap().as_deref(), Some("3D model"));
        let build = build_of(&installed_library(place)).unwrap();
        assert!(read_text(&place.classes(&format!("CLSID\\{}", braced(&class_id(STREAM_THUMBNAIL, build)))), "").unwrap().is_some());
        assert!(is_installed(place).unwrap());
        assert_eq!(current(place).unwrap(), Some(nothing()));
        uninstall(place).unwrap();
        assert!(sandbox.snapshot().values().all(|values| values.is_empty()));
    }

    #[test]
    fn toggling_back_and_forth_is_idempotent() {
        let sandbox = Sandbox::new("toggle");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let [(thumbnail, _), _] = place.slots_of(glb());
        write_text(&thumbnail, "", OTHER).unwrap();
        write_text(&place.extension("glb"), "", "Other.Viewer").unwrap();

        install(from, place, &everything()).unwrap();
        let all = sandbox.snapshot();
        install(from, place, &everything()).unwrap();
        same(&sandbox.snapshot(), &all);
        install(from, place, &nothing()).unwrap();
        let none = sandbox.snapshot();
        assert_eq!(read_text(&thumbnail, "").unwrap().as_deref(), Some(OTHER));
        assert_eq!(read_text(&place.extension("glb"), "").unwrap().as_deref(), Some("Other.Viewer"));
        for _ in 0..3 {
            install(from, place, &everything()).unwrap();
            same(&sandbox.snapshot(), &all);
            assert_eq!(current(place).unwrap(), Some(everything()));
            install(from, place, &nothing()).unwrap();
            same(&sandbox.snapshot(), &none);
            assert_eq!(current(place).unwrap(), Some(nothing()));
        }
        let mut only_menu = nothing();
        only_menu.classic_menu = true;
        install(from, place, &only_menu).unwrap();
        assert_eq!(current(place).unwrap(), Some(only_menu));
        install(from, place, &nothing()).unwrap();
        same(&sandbox.snapshot(), &none);
        uninstall(place).unwrap();
        assert_eq!(read_text(&thumbnail, "").unwrap().as_deref(), Some(OTHER));
        assert_eq!(read_text(&place.extension("glb"), "").unwrap().as_deref(), Some("Other.Viewer"));
    }

    #[test]
    fn a_new_library_build_keeps_the_choices() {
        let sandbox = Sandbox::new("upgrade");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let [(thumbnail, _), _] = place.slots_of(glb());
        write_text(&thumbnail, "", OTHER).unwrap();
        let mut some = everything();
        some.thumbnails.retain(|extension| !["obj", "gif"].contains(extension));
        some.opening.retain(|extension| *extension != "stl");
        install(from, place, &some).unwrap();
        let old = build_of(&installed_library(place)).unwrap();

        std::fs::write(from.join(LIBRARY), "a different build").unwrap();
        let kept = current(place).unwrap().unwrap();
        assert_eq!(kept, some);
        install(from, place, &kept).unwrap();
        let new = build_of(&installed_library(place)).unwrap();
        assert_ne!(old, new);
        assert_eq!(current(place).unwrap(), Some(some.clone()));
        for (extension, slot, handler) in place.slots() {
            let expected = some.thumbnails.contains(&extension).then(|| braced(&class_id(handler, new)));
            assert_eq!(read_text(&slot, "").unwrap(), expected, "{slot}");
        }
        for (handler, _) in HANDLERS {
            assert_eq!(read_text(&place.classes(&format!("CLSID\\{}", braced(&class_id(handler, old)))), "").unwrap(), None);
            assert_eq!(read_text(&place.windows("PreviewHandlers"), &braced(&class_id(handler, old))).unwrap(), None);
        }
        assert_eq!(read_text(&place.own(), &thumbnail).unwrap().as_deref(), Some(OTHER));
        uninstall(place).unwrap();
        assert_eq!(read_text(&thumbnail, "").unwrap().as_deref(), Some(OTHER));
    }

    #[test]
    fn installs_from_its_own_folder() {
        let sandbox = Sandbox::new("inplace");
        let place = &sandbox.place;
        for name in [PROGRAM, LIBRARY, MENU_LIBRARY].into_iter().chain(ui::runtime::FILES.iter().copied()) {
            let file = place.folder.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, name).unwrap();
        }
        install(&place.folder, place, &everything()).unwrap();
        let library = installed_library(place);
        assert!(build_of(&library).is_some());
        assert_eq!(std::fs::read(&library).unwrap(), LIBRARY.as_bytes());
        assert_eq!(std::fs::read(place.folder.join(PROGRAM)).unwrap(), PROGRAM.as_bytes());
        let server = read_text(&place.classes(&format!("CLSID\\{}\\InprocServer32", braced(&class_id(STREAM_THUMBNAIL, build_of(&library).unwrap())))), "").unwrap();
        assert_eq!(server, Some(library.display().to_string()));
        assert_eq!(current(place).unwrap(), Some(everything()));

        let before = sandbox.snapshot();
        install(&place.folder.join("."), place, &everything()).unwrap();
        assert_eq!(installed_library(place), library);
        same(&sandbox.snapshot(), &before);

        uninstall(place).unwrap();
        assert!(!place.folder.exists());
    }

    #[test]
    fn a_missing_file_stops_the_install_before_it_changes_anything() {
        for name in [PROGRAM, LIBRARY, MENU_LIBRARY] {
            let sandbox = Sandbox::new(&format!("missing{}", name.len()));
            let (from, place) = (&sandbox.from, &sandbox.place);
            std::fs::remove_file(from.join(name)).unwrap();
            let error = install(from, place, &everything()).err().expect("the install should fail");
            assert!(format!("{error:#}").contains(name), "{error:#}");
            assert_eq!(sandbox.snapshot(), Snapshot::new());
            assert!(!place.folder.exists());
        }
    }

    #[test]
    fn uninstall_leaves_only_what_was_there_before() {
        let sandbox = Sandbox::new("leftover");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let [(thumbnail, _), _] = place.slots_of(glb());
        write_text(&thumbnail, "", OTHER).unwrap();
        write_text(&place.extension("glb"), "", "Other.Viewer").unwrap();
        write_text(&place.list("glb"), "Other.Viewer", "").unwrap();
        write_text(&place.user_choice("stl"), "ProgId", "Other.Slicer").unwrap();
        write_text(&place.windows("PreviewHandlers"), "{11111111-2222-3333-4444-555555555555}", "Other preview").unwrap();
        write_text(&place.registered(), "Other", "Software\\Other\\Capabilities").unwrap();
        write_text(&place.classes("SystemFileAssociations\\.obj\\shell\\Other"), "", "Open in Other").unwrap();
        write_text(&place.classes("Other.Viewer\\shell\\open\\command"), "", "other.exe \"%1\"").unwrap();
        write_number(&place.classes("Other.Viewer"), "EditFlags", 2).unwrap();
        let before = sandbox.snapshot();

        install(from, place, &everything()).unwrap();
        let mut fewer = everything();
        fewer.thumbnails.truncate(3);
        fewer.opening.truncate(5);
        install(from, place, &fewer).unwrap();
        keep_field_of_view(place, 60).unwrap();
        uninstall(place).unwrap();
        assert_eq!(field_of_view(place).unwrap(), None);

        let after = sandbox.snapshot();
        same(&with_values(&after), &with_values(&before));
        let gone = [place.own(), place.classes(PROGID), place.windows("Uninstall\\FocusViewer"), place.verb("glb")];
        for key in gone {
            let key = sandbox.relative(&key);
            assert!(after.keys().all(|found| *found != key && !found.starts_with(&format!("{key}\\"))), "{key} is left behind");
        }
        assert!(after.keys().all(|found| !found.starts_with("Classes\\CLSID\\")));
        assert!(!place.folder.exists());
    }

    #[test]
    fn uninstalling_when_not_installed_changes_nothing() {
        let sandbox = Sandbox::new("notinstalled");
        let place = &sandbox.place;
        assert!(!is_installed(place).unwrap());
        assert_eq!(current(place).unwrap(), None);
        uninstall(place).unwrap();
        assert_eq!(sandbox.snapshot(), Snapshot::new());
    }

    #[test]
    fn a_handler_another_app_takes_over_is_left_alone() {
        let sandbox = Sandbox::new("takeover");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let [(thumbnail, _), (preview, _)] = place.slots_of(glb());
        write_text(&thumbnail, "", "{AAAAAAAA-0000-0000-0000-000000000001}").unwrap();
        install(from, place, &everything()).unwrap();

        let later = "{BBBBBBBB-0000-0000-0000-000000000002}";
        write_text(&thumbnail, "", later).unwrap();
        write_text(&preview, "", later).unwrap();
        write_text(&place.extension("glb"), "", "Later.Viewer").unwrap();
        let mut fewer = everything();
        fewer.thumbnails.retain(|extension| *extension != "glb");
        fewer.opening.retain(|extension| *extension != "glb");
        install(from, place, &fewer).unwrap();
        assert_eq!(read_text(&thumbnail, "").unwrap().as_deref(), Some(later));
        assert_eq!(read_text(&preview, "").unwrap().as_deref(), Some(later));
        assert_eq!(read_text(&place.extension("glb"), "").unwrap().as_deref(), Some("Later.Viewer"));
        assert!(!current(place).unwrap().unwrap().thumbnails.contains(&"glb"));

        uninstall(place).unwrap();
        assert_eq!(read_text(&thumbnail, "").unwrap().as_deref(), Some(later));
        assert_eq!(read_text(&preview, "").unwrap().as_deref(), Some(later));
        assert_eq!(read_text(&place.extension("glb"), "").unwrap().as_deref(), Some("Later.Viewer"));
    }

    #[test]
    fn first_frames_change_the_png_handler_only() {
        let sandbox = Sandbox::new("frames");
        let (from, place) = (&sandbox.from, &sandbox.place);
        write_text(&place.slot("png", THUMBNAIL_SLOT), "", OTHER).unwrap();
        let handler = |extension: &str| {
            let class = read_text(&place.slot(extension, THUMBNAIL_SLOT), "").unwrap().unwrap();
            handler_of(&GUID::try_from(class.trim_matches(['{', '}'])).unwrap())
        };
        assert!(defaults(place).unwrap().first_frames);
        for first_frames in [false, true, false, true] {
            let choices = Choices { first_frames, ..everything() };
            install(from, place, &choices).unwrap();
            assert_eq!(current(place).unwrap(), Some(choices));
            assert_eq!(handler("png"), if first_frames { TEXTURE_THUMBNAIL } else { IMAGE_THUMBNAIL });
            for extension in IMAGES.into_iter().filter(|extension| *extension != "png") {
                assert_eq!(handler(extension), IMAGE_THUMBNAIL, "{extension}");
            }
        }
        install(from, place, &everything()).unwrap();
        remove_value(&place.own(), "FirstFrames").unwrap();
        assert!(current(place).unwrap().unwrap().first_frames, "an install from before the setting gets the default");
        let without = Choices { thumbnails: vec!["glb"], first_frames: true, ..everything() };
        install(from, place, &without).unwrap();
        assert_eq!(current(place).unwrap(), Some(without));
        assert_eq!(read_text(&place.slot("png", THUMBNAIL_SLOT), "").unwrap().as_deref(), Some(OTHER));
        install(from, place, &Choices { first_frames: true, ..everything() }).unwrap();
        uninstall(place).unwrap();
        assert_eq!(read_text(&place.slot("png", THUMBNAIL_SLOT), "").unwrap().as_deref(), Some(OTHER));
    }

    #[test]
    fn images_get_thumbnails_and_previews_and_give_back_the_handlers_before() {
        let sandbox = Sandbox::new("images");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let slots = [THUMBNAIL_SLOT, PREVIEW_SLOT].map(|slot| place.slot("webp", slot));
        for slot in &slots {
            write_text(slot, "", OTHER).unwrap();
        }
        write_text(&place.extension("png"), "", "Other.Images").unwrap();
        install(from, place, &everything()).unwrap();
        for slot in &slots {
            assert!(is_ours(&read_text(slot, "").unwrap().unwrap()), "{slot}");
        }
        assert_eq!(read_text(&place.extension("png"), "").unwrap().as_deref(), Some("Other.Images"));
        for extension in IMAGES {
            assert_eq!(read_text(&place.list(extension), PROGID).unwrap(), None, "{extension}");
            assert_eq!(read_text(&place.verb(extension), "").unwrap(), None, "{extension}");
        }
        let models = Choices { thumbnails: extensions().collect(), ..everything() };
        install(from, place, &models).unwrap();
        assert_eq!(current(place).unwrap(), Some(models));
        for slot in &slots {
            assert_eq!(read_text(slot, "").unwrap().as_deref(), Some(OTHER), "{slot}");
        }
        for slot in [THUMBNAIL_SLOT, PREVIEW_SLOT] {
            assert_eq!(read_text(&place.slot("png", slot), "").unwrap(), None, "{slot}");
        }
        install(from, place, &everything()).unwrap();
        uninstall(place).unwrap();
        for slot in &slots {
            assert_eq!(read_text(slot, "").unwrap().as_deref(), Some(OTHER), "{slot}");
        }
    }

    #[test]
    fn retaking_a_format_saves_the_handler_that_was_there_last() {
        let sandbox = Sandbox::new("retake");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let [(thumbnail, _), _] = place.slots_of(glb());
        write_text(&thumbnail, "", "{AAAAAAAA-0000-0000-0000-000000000001}").unwrap();
        install(from, place, &everything()).unwrap();
        let later = "{BBBBBBBB-0000-0000-0000-000000000002}";
        write_text(&thumbnail, "", later).unwrap();
        write_text(&place.extension("glb"), "", "Later.Viewer").unwrap();
        install(from, place, &everything()).unwrap();
        assert_eq!(read_text(&place.own(), &thumbnail).unwrap().as_deref(), Some(later));
        assert_eq!(read_text(&place.own(), &place.extension("glb")).unwrap().as_deref(), Some("Later.Viewer"));
        uninstall(place).unwrap();
        assert_eq!(read_text(&thumbnail, "").unwrap().as_deref(), Some(later));
        assert_eq!(read_text(&place.extension("glb"), "").unwrap().as_deref(), Some("Later.Viewer"));
    }

    #[test]
    fn only_formats_ticked_for_opening_are_reported_as_chosen_elsewhere() {
        let sandbox = Sandbox::new("reported");
        let (from, place) = (&sandbox.from, &sandbox.place);
        write_text(&place.user_choice("stl"), "ProgId", "Other.Slicer").unwrap();
        write_text(&place.user_choice("obj"), "ProgId", "Other.Viewer").unwrap();
        write_text(&place.user_choice("glb"), "ProgId", PROGID).unwrap();
        let mut choices = everything();
        choices.opening.retain(|extension| *extension != "obj");
        let installed = install(from, place, &choices).unwrap();
        assert_eq!(installed.chosen_elsewhere, ["stl"]);
        let installed = install(from, place, &nothing()).unwrap();
        assert!(installed.chosen_elsewhere.is_empty());
        uninstall(place).unwrap();
        assert_eq!(read_text(&place.user_choice("stl"), "ProgId").unwrap().as_deref(), Some("Other.Slicer"));
    }

    #[test]
    fn only_preview_hosts_holding_an_older_build_are_stale() {
        let installed = vec!["focusviewer_shell_00ff.dll".to_string()];
        let modules = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<String>>();
        assert!(stale(&modules(&["prevhost.exe", "FocusViewer_Shell_00aa.dll"]), &installed));
        assert!(!stale(&modules(&["prevhost.exe", "FOCUSVIEWER_SHELL_00FF.DLL"]), &installed));
        assert!(!stale(&modules(&["prevhost.exe", "pdfpreview.dll"]), &installed));
        assert!(stale(&modules(&["focusviewer_shell_00ff.dll", "focusviewer_shell_00aa.dll"]), &installed));
    }

    #[test]
    fn the_latest_user_choice_wins_over_the_older_one() {
        let sandbox = Sandbox::new("latest");
        let (from, place) = (&sandbox.from, &sandbox.place);
        write_text(&place.user_choice("glb"), "ProgId", "Other.Viewer").unwrap();
        write_text(&place.latest_user_choice("glb"), "ProgId", PROGID).unwrap();
        write_text(&place.user_choice("obj"), "ProgId", PROGID).unwrap();
        write_text(&place.latest_user_choice("obj"), "ProgId", "Old.Name").unwrap();
        let installed = install(from, place, &everything()).unwrap();
        assert_eq!(installed.chosen_elsewhere, ["obj"]);
        uninstall(place).unwrap();
    }

    struct Loaded(Vec<HMODULE>);

    impl Drop for Loaded {
        fn drop(&mut self) {
            for module in &self.0 {
                let _ = unsafe { FreeLibrary(*module) };
            }
        }
    }

    fn load(files: &[&Path]) -> Loaded {
        Loaded(files.iter().map(|file| unsafe { LoadLibraryExW(PCWSTR(wide(file).as_ptr()), None, LOAD_LIBRARY_AS_IMAGE_RESOURCE) }.unwrap()).collect())
    }

    fn moved_aside() -> Vec<PathBuf> {
        std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().map(|entry| entry.path()).filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("FocusViewer-"))).collect()
    }

    #[test]
    fn files_in_use_are_moved_aside() {
        let sandbox = Sandbox::new("inuse");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let real = std::env::current_exe().unwrap();
        std::fs::copy(&real, from.join(PROGRAM)).unwrap();
        std::fs::copy(&real, from.join(LIBRARY)).unwrap();
        install(from, place, &everything()).unwrap();
        let program = place.folder.join(PROGRAM);
        let old = installed_library(place);
        let earlier = moved_aside();

        let loaded = load(&[&program, &old]);
        assert!(std::fs::remove_file(&program).is_err());
        assert!(std::fs::write(&program, "replaced").is_err());
        std::fs::write(from.join(PROGRAM), "newer program").unwrap();
        std::fs::write(from.join(LIBRARY), "newer library").unwrap();
        install(from, place, &everything()).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"newer program");
        let new = installed_library(place);
        assert_ne!(new, old);
        assert_eq!(std::fs::read(&new).unwrap(), b"newer library");
        assert!(!old.exists());
        assert_eq!(read_text(&place.classes(&format!("CLSID\\{}", braced(&class_id(STREAM_THUMBNAIL, build_of(&old).unwrap())))), "").unwrap(), None);

        let moved: Vec<PathBuf> = moved_aside().into_iter().filter(|path| !earlier.contains(path)).collect();
        let names: Vec<String> = moved.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(moved.len(), 2, "{names:?}");
        assert!(names.iter().any(|name| name.ends_with(&format!("-{PROGRAM}"))), "{names:?}");
        assert!(names.iter().any(|name| name.ends_with(&format!("-{}", old.file_name().unwrap().to_string_lossy()))), "{names:?}");
        assert_eq!(std::fs::read(moved.iter().find(|path| path.to_string_lossy().ends_with(PROGRAM)).unwrap()).unwrap().len(), std::fs::metadata(&real).unwrap().len() as usize);

        std::fs::copy(&real, from.join(PROGRAM)).unwrap();
        install(from, place, &everything()).unwrap();
        let running = load(&[&program]);
        uninstall(place).unwrap();
        assert!(!place.folder.exists());
        let moved_again: Vec<PathBuf> = moved_aside().into_iter().filter(|path| !earlier.contains(path) && !moved.contains(path)).collect();
        assert_eq!(moved_again.len(), 1, "{moved_again:?}");

        drop(running);
        drop(loaded);
        for file in moved.iter().chain(&moved_again) {
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn clear_away_ignores_a_missing_file_and_deletes_a_free_one() {
        let sandbox = Sandbox::new("clear");
        let file = sandbox.base.join("free.txt");
        clear_away(&file).unwrap();
        std::fs::write(&file, "free").unwrap();
        clear_away(&file).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn library_names_carry_their_build() {
        assert_eq!(build_of(Path::new("focusviewer_shell_00000000000000ff.dll")), Some(255));
        assert_eq!(build_of(Path::new("focusviewer_shell.dll")), None);
        assert_eq!(build_of(Path::new("focusviewer_shell_xyz.dll")), None);
        let sandbox = Sandbox::new("names");
        for name in ["focusviewer_shell_1.dll", "focusviewer_shell.dll", "focusviewer_shell_2.txt", "other.dll", "focusviewer_menu.dll"] {
            std::fs::write(sandbox.base.join(name), name).unwrap();
        }
        let mut found: Vec<String> = libraries(&sandbox.base).unwrap().iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        found.sort();
        assert_eq!(found, ["focusviewer_shell.dll", "focusviewer_shell_1.dll"]);
    }
}
