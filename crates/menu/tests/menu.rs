use focusviewer::formats::FORMATS;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use viewer::handlers::{MENU, MENU_LIBRARY, PREVIEW_VERB, PROGRAM};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HMODULE, S_FALSE, S_OK};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, IBindCtx, IClassFactory};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{ECF_DEFAULT, ECS_ENABLED, ECS_HIDDEN, IExplorerCommand, IShellItem, IShellItemArray, SHCreateItemFromParsingName, SHCreateShellItemArrayFromIDLists, SHGetIDListFromObject};
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PWSTR, s};

type GetClassObject = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
type CanUnloadNow = unsafe extern "system" fn() -> HRESULT;
type Test = fn(&Library);

const ENABLED: u32 = ECS_ENABLED.0 as u32;
const HIDDEN: u32 = ECS_HIDDEN.0 as u32;

struct Library {
    folder: PathBuf,
    get_class_object: GetClassObject,
    can_unload_now: CanUnloadNow,
}

impl Library {
    fn load(path: &Path) -> Library {
        let module: HMODULE = unsafe { LoadLibraryW(&HSTRING::from(path)) }.unwrap_or_else(|error| panic!("{} could not be loaded: {error}", path.display()));
        let get_class_object = unsafe { GetProcAddress(module, s!("DllGetClassObject")) }.expect("DllGetClassObject is not exported");
        let can_unload_now = unsafe { GetProcAddress(module, s!("DllCanUnloadNow")) }.expect("DllCanUnloadNow is not exported");
        Library {
            folder: path.parent().unwrap().to_path_buf(),
            get_class_object: unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, GetClassObject>(get_class_object) },
            can_unload_now: unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, CanUnloadNow>(can_unload_now) },
        }
    }

    fn class_object(&self, class: &GUID, iid: &GUID) -> (HRESULT, *mut c_void) {
        let mut object = std::ptr::dangling_mut::<c_void>();
        let result = unsafe { (self.get_class_object)(class, iid, &mut object) };
        (result, object)
    }

    fn factory(&self) -> IClassFactory {
        let (result, object) = self.class_object(&MENU, &IClassFactory::IID);
        assert_eq!(result, S_OK);
        unsafe { IClassFactory::from_raw(object) }
    }

    fn command(&self) -> IExplorerCommand {
        unsafe { self.factory().CreateInstance(None::<&IUnknown>) }.unwrap()
    }

    fn can_unload(&self) -> HRESULT {
        unsafe { (self.can_unload_now)() }
    }
}

fn build_library() -> PathBuf {
    let output = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().to_path_buf();
    let profile = match output.file_name().unwrap().to_str().unwrap() {
        "debug" => "dev",
        name => name,
    };
    let status = std::process::Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into()))
        .args(["build", "--lib", "-p", "focusviewer-menu", "--profile", profile, "--manifest-path"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
        .arg("--target-dir")
        .arg(output.parent().unwrap())
        .status()
        .unwrap();
    assert!(status.success(), "{MENU_LIBRARY} did not build");
    let library = output.join(MENU_LIBRARY);
    assert!(library.exists(), "{} is missing", library.display());
    library
}

fn built_library() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(build_library).clone()
}

fn scratch(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR").replace('/', "\\")).join("menu").join(name);
    if folder.exists() {
        std::fs::remove_dir_all(&folder).unwrap();
    }
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn copied_library(name: &str, with_program: bool) -> Library {
    let folder = scratch(name);
    let library = folder.join(MENU_LIBRARY);
    std::fs::copy(built_library(), &library).unwrap();
    if with_program {
        std::fs::copy(std::env::current_exe().unwrap(), folder.join(PROGRAM)).unwrap();
    }
    Library::load(&library)
}

fn touch(folder: &Path, name: &str) -> PathBuf {
    let path = folder.join(name);
    std::fs::write(&path, b"").unwrap();
    path
}

fn selection(paths: &[PathBuf]) -> IShellItemArray {
    let lists: Vec<*const ITEMIDLIST> = paths
        .iter()
        .map(|path| {
            let item: IShellItem = unsafe { SHCreateItemFromParsingName(&HSTRING::from(path.as_path()), None::<&IBindCtx>) }.unwrap_or_else(|error| panic!("{} has no shell item: {error}", path.display()));
            unsafe { SHGetIDListFromObject(&item) }.unwrap() as *const ITEMIDLIST
        })
        .collect();
    let items = unsafe { SHCreateShellItemArrayFromIDLists(&lists) }.unwrap();
    for list in lists {
        unsafe { CoTaskMemFree(Some(list as *const c_void)) };
    }
    items
}

type Raw = *mut c_void;

#[repr(C)]
struct EmptyVtable {
    query_interface: unsafe extern "system" fn(Raw, *const GUID, *mut Raw) -> HRESULT,
    add_ref: unsafe extern "system" fn(Raw) -> u32,
    release: unsafe extern "system" fn(Raw) -> u32,
    bind_to_handler: unsafe extern "system" fn(Raw, Raw, *const GUID, *const GUID, *mut Raw) -> HRESULT,
    get_property_store: unsafe extern "system" fn(Raw, i32, *const GUID, *mut Raw) -> HRESULT,
    get_property_description_list: unsafe extern "system" fn(Raw, *const c_void, *const GUID, *mut Raw) -> HRESULT,
    get_attributes: unsafe extern "system" fn(Raw, i32, u32, *mut u32) -> HRESULT,
    get_count: unsafe extern "system" fn(Raw, *mut u32) -> HRESULT,
    get_item_at: unsafe extern "system" fn(Raw, u32, *mut Raw) -> HRESULT,
    enum_items: unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT,
}

#[repr(C)]
struct Empty {
    vtable: &'static EmptyVtable,
}

unsafe extern "system" fn empty_query_interface(this: Raw, iid: *const GUID, object: *mut Raw) -> HRESULT {
    let iid = unsafe { *iid };
    let found = iid == IUnknown::IID || iid == IShellItemArray::IID;
    unsafe { *object = if found { this } else { std::ptr::null_mut() } };
    if found { S_OK } else { E_NOINTERFACE }
}

unsafe extern "system" fn empty_reference(_: Raw) -> u32 {
    1
}

unsafe extern "system" fn empty_count(_: Raw, count: *mut u32) -> HRESULT {
    unsafe { *count = 0 };
    S_OK
}

unsafe extern "system" fn empty_bind(_: Raw, _: Raw, _: *const GUID, _: *const GUID, _: *mut Raw) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn empty_store(_: Raw, _: i32, _: *const GUID, _: *mut Raw) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn empty_descriptions(_: Raw, _: *const c_void, _: *const GUID, _: *mut Raw) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn empty_attributes(_: Raw, _: i32, _: u32, _: *mut u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn empty_item(_: Raw, _: u32, _: *mut Raw) -> HRESULT {
    E_INVALIDARG
}

unsafe extern "system" fn empty_enum(_: Raw, _: *mut Raw) -> HRESULT {
    E_NOTIMPL
}

static EMPTY: Empty = Empty {
    vtable: &EmptyVtable {
        query_interface: empty_query_interface,
        add_ref: empty_reference,
        release: empty_reference,
        bind_to_handler: empty_bind,
        get_property_store: empty_store,
        get_property_description_list: empty_descriptions,
        get_attributes: empty_attributes,
        get_count: empty_count,
        get_item_at: empty_item,
        enum_items: empty_enum,
    },
};

fn empty_selection() -> IShellItemArray {
    let items = unsafe { IShellItemArray::from_raw(&EMPTY as *const Empty as Raw) };
    assert_eq!(unsafe { items.GetCount() }.unwrap(), 0);
    items
}

fn take(text: PWSTR) -> String {
    let owned = unsafe { text.to_string() }.unwrap();
    unsafe { CoTaskMemFree(Some(text.0 as *const c_void)) };
    owned
}

fn state(command: &IExplorerCommand, paths: &[PathBuf]) -> u32 {
    unsafe { command.GetState(&selection(paths), false) }.unwrap()
}

fn calls(library: &Library) -> PathBuf {
    library.folder.join("calls")
}

fn recorded(library: &Library, expected: usize) -> Vec<Vec<String>> {
    let folder = calls(library);
    let started = Instant::now();
    let count = || std::fs::read_dir(&folder).map(|entries| entries.filter_map(Result::ok).filter(|entry| entry.path().extension().is_some_and(|extension| extension == "txt")).count()).unwrap_or(0);
    while count() < expected && started.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(750));
    let mut found: Vec<Vec<String>> = std::fs::read_dir(&folder)
        .map(|entries| entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|extension| extension == "txt")).map(|path| std::fs::read_to_string(path).unwrap().lines().map(str::to_string).collect()).collect())
        .unwrap_or_default();
    found.sort();
    found
}

fn invoke(library: &Library, command: &IExplorerCommand, items: Option<&IShellItemArray>) -> windows::core::Result<()> {
    let folder = calls(library);
    if folder.exists() {
        std::fs::remove_dir_all(&folder).unwrap();
    }
    unsafe { command.Invoke(items, None::<&IBindCtx>) }
}

fn record() {
    let program = std::env::current_exe().unwrap();
    let folder = program.with_file_name("calls");
    std::fs::create_dir_all(&folder).unwrap();
    let arguments: Vec<String> = std::env::args_os().skip(1).map(|argument| argument.to_string_lossy().into_owned()).collect();
    let partial = folder.join(format!("{}.part", std::process::id()));
    std::fs::write(&partial, arguments.join("\n")).unwrap();
    std::fs::rename(&partial, folder.join(format!("{}.txt", std::process::id()))).unwrap();
}

fn title_and_canonical_name(library: &Library) {
    let command = library.command();
    assert_eq!(take(unsafe { command.GetTitle(None::<&IShellItemArray>) }.unwrap()), PREVIEW_VERB);
    let folder = scratch("title");
    assert_eq!(take(unsafe { command.GetTitle(&selection(&[touch(&folder, "model.glb")])) }.unwrap()), PREVIEW_VERB);
    assert_eq!(unsafe { command.GetCanonicalName() }.unwrap(), MENU);
}

fn flags_and_unimplemented(library: &Library) {
    let command = library.command();
    assert_eq!(unsafe { command.GetFlags() }.unwrap(), ECF_DEFAULT.0 as u32);
    assert_eq!(unsafe { command.GetToolTip(None::<&IShellItemArray>) }.unwrap_err().code(), E_NOTIMPL);
    assert_eq!(unsafe { command.EnumSubCommands() }.unwrap_err().code(), E_NOTIMPL);
}

fn icon_program(library: &Library) -> PathBuf {
    let icon = take(unsafe { library.command().GetIcon(None::<&IShellItemArray>) }.unwrap());
    let program = icon.strip_suffix(",0").unwrap_or_else(|| panic!("{icon} has no icon index"));
    assert!(program.ends_with(&format!("\\{PROGRAM}")), "{icon}");
    PathBuf::from(program)
}

fn icon_beside_library(built: &Library) {
    let library = copied_library("icon", true);
    assert_eq!(std::fs::canonicalize(icon_program(&library)).unwrap(), std::fs::canonicalize(library.folder.join(PROGRAM)).unwrap());
    let program = icon_program(built);
    assert_eq!(std::fs::canonicalize(program.parent().unwrap()).unwrap(), std::fs::canonicalize(&built.folder).unwrap());
}

fn state_single_model(library: &Library) {
    let command = library.command();
    let folder = scratch("single");
    assert_eq!(state(&command, &[touch(&folder, "model.glb")]), ENABLED);
}

fn state_every_format(library: &Library) {
    let command = library.command();
    let folder = scratch("formats");
    for format in FORMATS {
        assert_eq!(state(&command, &[touch(&folder, &format!("model.{}", format.extension))]), ENABLED, "{}", format.extension);
        assert_eq!(state(&command, &[touch(&folder, &format!("upper.{}", format.extension.to_ascii_uppercase()))]), ENABLED, "{}", format.extension);
    }
}

fn state_several_models(library: &Library) {
    let command = library.command();
    let folder = scratch("several");
    let other = scratch("several_other");
    assert_eq!(state(&command, &[touch(&folder, "a.obj"), touch(&folder, "b.FBX"), touch(&other, "c.bbmodel")]), ENABLED);
}

fn state_mixed(library: &Library) {
    let command = library.command();
    let folder = scratch("mixed");
    assert_eq!(state(&command, &[touch(&folder, "a.glb"), touch(&folder, "notes.txt")]), HIDDEN);
    assert_eq!(state(&command, &[touch(&folder, "readme"), touch(&folder, "b.stl")]), HIDDEN);
}

fn state_non_model(library: &Library) {
    let command = library.command();
    let folder = scratch("non_model");
    assert_eq!(state(&command, &[touch(&folder, "notes.txt")]), HIDDEN);
    assert_eq!(state(&command, &[touch(&folder, "readme")]), HIDDEN);
    assert_eq!(state(&command, &[touch(&folder, "glb")]), HIDDEN);
    assert_eq!(state(&command, &[touch(&folder, "model.glb.txt")]), HIDDEN);
}

fn state_upper_case(library: &Library) {
    let command = library.command();
    let folder = scratch("upper");
    assert_eq!(state(&command, &[touch(&folder, "MODEL.GLB")]), ENABLED);
    assert_eq!(state(&command, &[touch(&folder, "Model.Gltf"), touch(&folder, "other.OBJ")]), ENABLED);
}

fn state_folder(library: &Library) {
    let command = library.command();
    let folder = scratch("folder");
    let inner = folder.join("models");
    std::fs::create_dir(&inner).unwrap();
    assert_eq!(state(&command, std::slice::from_ref(&inner)), HIDDEN);
    assert_eq!(state(&command, &[inner, touch(&folder, "a.glb")]), HIDDEN);
}

fn state_empty_and_null(library: &Library) {
    let command = library.command();
    assert_eq!(unsafe { command.GetState(None::<&IShellItemArray>, false) }.unwrap(), HIDDEN);
    assert_eq!(unsafe { command.GetState(None::<&IShellItemArray>, true) }.unwrap(), HIDDEN);
    assert_eq!(unsafe { command.GetState(&empty_selection(), false) }.unwrap(), HIDDEN);
}

fn invoke_launches_models(_: &Library) {
    let library = copied_library("invoke", true);
    let command = library.command();
    let folder = scratch("invoke_items");
    let single = touch(&folder, "model.glb");
    invoke(&library, &command, Some(&selection(std::slice::from_ref(&single)))).unwrap();
    assert_eq!(recorded(&library, 1), vec![vec![single.display().to_string()]]);

    let spaced = touch(&folder, "with space \u{e9}.OBJ");
    let other = touch(&folder, "second.bbmodel");
    let skipped = touch(&folder, "notes.txt");
    let bare = touch(&folder, "readme");
    invoke(&library, &command, Some(&selection(&[spaced.clone(), skipped, other.clone(), bare]))).unwrap();
    let mut expected = vec![vec![spaced.display().to_string()], vec![other.display().to_string()]];
    expected.sort();
    assert_eq!(recorded(&library, 2), expected);
}

fn invoke_skips_without_models(_: &Library) {
    let library = copied_library("invoke_none", true);
    let command = library.command();
    let folder = scratch("invoke_none_items");
    let inner = folder.join("models");
    std::fs::create_dir(&inner).unwrap();
    invoke(&library, &command, Some(&selection(&[touch(&folder, "notes.txt"), inner]))).unwrap();
    assert_eq!(recorded(&library, 0), Vec::<Vec<String>>::new());
    invoke(&library, &command, None).unwrap();
    assert_eq!(recorded(&library, 0), Vec::<Vec<String>>::new());
    invoke(&library, &command, Some(&empty_selection())).unwrap();
    assert_eq!(recorded(&library, 0), Vec::<Vec<String>>::new());
}

fn invoke_without_program(_: &Library) {
    let library = copied_library("invoke_missing", false);
    let command = library.command();
    let folder = scratch("invoke_missing_items");
    let error = invoke(&library, &command, Some(&selection(&[touch(&folder, "model.glb")]))).unwrap_err();
    assert_eq!(error.code(), HRESULT::from_win32(2));
    invoke(&library, &command, Some(&selection(&[touch(&folder, "notes.txt")]))).unwrap();
}

fn factory_rejects(library: &Library) {
    let factory = library.factory();
    let folder = scratch("factory");
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(&HSTRING::from(touch(&folder, "outer.txt").as_path()), None::<&IBindCtx>) }.unwrap();
    let outer: IUnknown = item.cast().unwrap();
    assert_eq!(unsafe { factory.CreateInstance::<_, IExplorerCommand>(&outer) }.unwrap_err().code(), CLASS_E_NOAGGREGATION);
    assert_eq!(unsafe { factory.CreateInstance::<_, IShellItem>(None::<&IUnknown>) }.unwrap_err().code(), E_NOINTERFACE);
    assert_eq!(unsafe { factory.CreateInstance::<_, IClassFactory>(None::<&IUnknown>) }.unwrap_err().code(), E_NOINTERFACE);
    let unknown: IUnknown = unsafe { factory.CreateInstance(None::<&IUnknown>) }.unwrap();
    assert!(unknown.cast::<IExplorerCommand>().is_ok());

    let create = factory.vtable().CreateInstance;
    let mut object = std::ptr::dangling_mut::<c_void>();
    assert_eq!(unsafe { create(factory.as_raw(), std::ptr::null_mut(), &IExplorerCommand::IID, std::ptr::null_mut()) }, E_POINTER);
    assert_eq!(unsafe { create(factory.as_raw(), std::ptr::null_mut(), std::ptr::null(), &mut object) }, E_POINTER);
    let mut object = std::ptr::dangling_mut::<c_void>();
    assert_eq!(unsafe { create(factory.as_raw(), outer.as_raw(), &IExplorerCommand::IID, &mut object) }, CLASS_E_NOAGGREGATION);
    assert!(object.is_null());
    let mut object = std::ptr::dangling_mut::<c_void>();
    assert_eq!(unsafe { create(factory.as_raw(), std::ptr::null_mut(), &IShellItem::IID, &mut object) }, E_NOINTERFACE);
    assert!(object.is_null());
}

fn class_object_rejects(library: &Library) {
    let (result, object) = library.class_object(&GUID::from_u128(0x12345678_1234_1234_1234_123456789abc), &IClassFactory::IID);
    assert_eq!(result, CLASS_E_CLASSNOTAVAILABLE);
    assert!(object.is_null());
    let (result, object) = library.class_object(&IExplorerCommand::IID, &IClassFactory::IID);
    assert_eq!(result, CLASS_E_CLASSNOTAVAILABLE);
    assert!(object.is_null());
    let (result, object) = library.class_object(&MENU, &IExplorerCommand::IID);
    assert_eq!(result, E_NOINTERFACE);
    assert!(object.is_null());
    let (result, object) = library.class_object(&MENU, &IUnknown::IID);
    assert_eq!(result, S_OK);
    let unknown = unsafe { IUnknown::from_raw(object) };
    assert!(unknown.cast::<IClassFactory>().is_ok());
    drop(unknown);

    let mut object = std::ptr::dangling_mut::<c_void>();
    assert_eq!(unsafe { (library.get_class_object)(std::ptr::null(), &IClassFactory::IID, &mut object) }, E_POINTER);
    assert_eq!(unsafe { (library.get_class_object)(&MENU, std::ptr::null(), &mut object) }, E_POINTER);
    assert_eq!(unsafe { (library.get_class_object)(&MENU, &IClassFactory::IID, std::ptr::null_mut()) }, E_POINTER);
}

fn can_unload_follows_use(library: &Library) {
    assert_eq!(library.can_unload(), S_OK);
    let factory = library.factory();
    assert_eq!(library.can_unload(), S_FALSE);
    let command: IExplorerCommand = unsafe { factory.CreateInstance(None::<&IUnknown>) }.unwrap();
    let second: IExplorerCommand = unsafe { factory.CreateInstance(None::<&IUnknown>) }.unwrap();
    drop(factory);
    assert_eq!(library.can_unload(), S_FALSE);
    let copy = command.clone();
    drop(command);
    assert_eq!(library.can_unload(), S_FALSE);
    drop(copy);
    assert_eq!(library.can_unload(), S_FALSE);
    drop(second);
    assert_eq!(library.can_unload(), S_OK);

    let factory = library.factory();
    unsafe { factory.LockServer(true) }.unwrap();
    drop(factory);
    assert_eq!(library.can_unload(), S_FALSE);
    let factory = library.factory();
    unsafe { factory.LockServer(false) }.unwrap();
    drop(factory);
    assert_eq!(library.can_unload(), S_OK);

    let (result, _) = library.class_object(&MENU, &IExplorerCommand::IID);
    assert_eq!(result, E_NOINTERFACE);
    assert_eq!(library.can_unload(), S_OK);
    let factory = library.factory();
    assert!(unsafe { factory.CreateInstance::<_, IShellItem>(None::<&IUnknown>) }.is_err());
    drop(factory);
    assert_eq!(library.can_unload(), S_OK);
}

fn main() {
    let program = std::env::current_exe().unwrap();
    if program.file_name().is_some_and(|name| name.eq_ignore_ascii_case(PROGRAM)) {
        record();
        return;
    }
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
    let library = Library::load(&built_library());
    let tests: [(&str, Test); 18] = [
        ("can_unload_follows_use", can_unload_follows_use),
        ("title_and_canonical_name", title_and_canonical_name),
        ("flags_and_unimplemented", flags_and_unimplemented),
        ("icon_beside_library", icon_beside_library),
        ("state_single_model", state_single_model),
        ("state_every_format", state_every_format),
        ("state_several_models", state_several_models),
        ("state_mixed", state_mixed),
        ("state_non_model", state_non_model),
        ("state_upper_case", state_upper_case),
        ("state_folder", state_folder),
        ("state_empty_and_null", state_empty_and_null),
        ("invoke_launches_models", invoke_launches_models),
        ("invoke_skips_without_models", invoke_skips_without_models),
        ("invoke_without_program", invoke_without_program),
        ("factory_rejects", factory_rejects),
        ("class_object_rejects", class_object_rejects),
        ("can_unload_after_everything", can_unload_follows_use),
    ];
    let filters: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    let mut failed = Vec::new();
    let mut ran = 0;
    for (name, test) in tests {
        if !filters.is_empty() && !filters.iter().any(|filter| name.contains(filter.as_str())) {
            continue;
        }
        ran += 1;
        match catch_unwind(AssertUnwindSafe(|| test(&library))) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed.push(name);
            }
        }
    }
    println!("\ntest result: {}. {} passed; {} failed", if failed.is_empty() { "ok" } else { "FAILED" }, ran - failed.len(), failed.len());
    if !failed.is_empty() {
        println!("failures: {}", failed.join(", "));
        std::process::exit(1);
    }
}
