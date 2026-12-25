use crate::bindings::*;
use crate::changes::{self, Available, Decision, PutOff};
use std::cell::RefCell;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, mpsc};
use windows_collections::{IMap, IVector};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateRectRgn, SetWindowRgn};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::{ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON};
use windows_core::{HRESULT, IInspectable, IUnknown, Interface, Result, interface};

#[interface("EECDBF0E-BAE9-4CB6-A68E-9598E1CB57BB")]
unsafe trait IWindowNative: IUnknown {
    fn window_handle(&self, handle: *mut HWND) -> HRESULT;
}

pub const THUMBNAILS_HEADER: &str = "Thumbnails";
pub const OPENING_HEADER: &str = "Opening";
pub const MODELS_NOTE: &str = "Thumbnails covers the preview pane too. Opening makes FocusViewer the app that opens the file.";
pub const IMAGES_NOTE: &str = "Thumbnails covers the preview pane too, where animated images play. Small images are scaled up to fill the space.";
pub const FIRST_FRAMES_TEXT: &str = "Only show the first frame in thumbnails";
pub const FIRST_FRAMES_NOTE: &str = "Applies to .png textures with a .png.mcmeta animation file. Needs Thumbnails ticked for .png in the Images tab.";
pub const TURN_ON_PNG_TEXT: &str = "Turn on .png in the Images tab";
pub const CLASSIC_TEXT: &str = "Preview with FocusViewer in the classic menu";
pub const NEW_MENU_TEXT: &str = "Preview with FocusViewer in the Windows 11 menu";
pub const NEW_MENU_ADMIN_TEXT: &str = "Preview with FocusViewer in the Windows 11 menu (asks for admin approval)";
pub const START_MENU_TEXT: &str = "Add FocusViewer to the Start menu";
pub const UPDATES_TEXT: &str = "Check for new versions automatically";
pub const UNINSTALL_QUESTION: &str = "Uninstall FocusViewer?";
pub const UNINSTALL_TEXT: &str = "FocusViewer and its settings are removed, and whatever handled these files before is put back.";
pub const CHECK_UPDATES_TEXT: &str = "Check for updates";
pub const UP_TO_DATE: &str = "FocusViewer is up to date";
pub const CHECK_FAILED: &str = "Update check failed";
pub const UPDATE_FAILED: &str = "Update failed";
pub const PUT_OFF_FAILED: &str = "Your choice could not be saved";
pub const FAILED: &str = "Setup failed";
pub const UPDATED: &str = "FocusViewer is updated";
pub const NEWER_INSTALLED: &str = "A newer version is already installed";
pub const CLEAR_QUESTION: &str = "Explorer keeps the thumbnails it has already made. Do you want to clear them so it makes new ones?";
pub const CLEAR_TEXT: &str = "Clear thumbnails";
pub const KEEP_TEXT: &str = "Not now";
pub const CLEARED: &str = "Thumbnails are cleared";
pub const CLEARED_TEXT: &str = "Explorer makes new ones when you open a folder.";
pub const CLEAR_FAILED: &str = "Thumbnails could not be cleared";

pub const FIRST_FRAMES: &str = "first-frames";
pub const TURN_ON_PNG: &str = "turn-on-png";
pub const CLASSIC: &str = "classic-menu";
pub const NEW_MENU: &str = "new-menu";
pub const START_MENU: &str = "start-menu";
pub const UPDATES: &str = "updates";
pub const APPLY: &str = "apply";
pub const CANCEL: &str = "cancel";
pub const UNINSTALL: &str = "uninstall";
pub const CHECK_UPDATES: &str = "check-updates";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tab {
    Models,
    Minecraft,
    Images,
    General,
}

pub const NEXT_TEXT: &str = "Next";
pub const TABS: [Tab; 4] = [Tab::Models, Tab::Images, Tab::Minecraft, Tab::General];

pub fn all_thumbnails_id(tab: Tab) -> String {
    format!("all-thumbnails-{tab:?}")
}

pub fn all_opening_id(tab: Tab) -> String {
    format!("all-opening-{tab:?}")
}

pub fn window_title(version: &str) -> String {
    format!("FocusViewer Setup {version}")
}

pub fn newer_text(installed: &str, version: &str) -> String {
    format!("Version {installed} is installed, and this is version {version}. If you continue, you will replace it with the older version.")
}

pub fn available_title(version: &str) -> String {
    format!("FocusViewer {version} is available")
}

pub fn available_text(current: &str, version: &str) -> String {
    format!("You have version {current}. Do you want to update to version {version}?")
}

pub fn up_to_date_text(current: &str) -> String {
    format!("Version {current} is the latest release.")
}

pub fn updated_text(version: &str) -> String {
    format!("Version {version} is installed. Open Settings again to see any new options.")
}

pub fn with_clear_question(text: &str) -> String {
    format!("{text}\n\n{CLEAR_QUESTION}")
}

pub fn thumbnails_id(extension: &str) -> String {
    format!("thumbnails-{extension}")
}

pub fn opening_id(extension: &str) -> String {
    format!("opening-{extension}")
}

pub struct Row {
    pub tab: Tab,
    pub extension: &'static str,
    pub description: &'static str,
    pub thumbnails: bool,
    pub opening: Option<bool>,
}

pub struct NewMenu {
    pub on: bool,
    pub needs_admin: bool,
}

pub struct Form {
    pub rows: Vec<Row>,
    pub first_frames: bool,
    pub classic_menu: bool,
    pub new_menu: Option<NewMenu>,
    pub start_menu: bool,
    pub updates: bool,
    pub installed: bool,
    pub update: bool,
    pub newer: Option<String>,
    pub icon: Option<u16>,
    pub version: &'static str,
}

pub trait Tasks: Send {
    fn latest(&mut self) -> std::result::Result<Option<Available>, String>;
    fn install(&mut self) -> std::result::Result<(), String>;
    fn put_off(&mut self, how: PutOff) -> std::result::Result<(), String>;
    fn clear_thumbnails(&mut self) -> std::result::Result<(), String>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    pub thumbnails: Vec<&'static str>,
    pub first_frames: bool,
    pub opening: Vec<&'static str>,
    pub classic_menu: bool,
    pub new_menu: bool,
    pub start_menu: bool,
    pub updates: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Apply(Picked),
    Uninstall,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Done {
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Applied {
    Finished(Done),
    Installed(Done),
    Saved { done: Done, needs_admin: bool },
}

pub type Outcome = std::result::Result<Applied, String>;

enum Work {
    Answer(Answer),
    Check,
    Install,
    PutOff(PutOff),
    ClearThumbnails,
}

struct Request {
    work: Work,
    queue: DispatcherQueue,
}

type Reply = Box<dyn FnOnce() -> Result<()> + Send>;

struct Column {
    opening: bool,
    header: CheckBox,
    boxes: Vec<(&'static str, CheckBox)>,
}

struct Ui {
    window: Window,
    root: Grid,
    selector: SelectorBar,
    pages: Grid,
    bodies: Vec<StackPanel>,
    footer: Border,
    scroll: ScrollViewer,
    columns: Vec<Column>,
    first_frames: CheckBox,
    turn_on_png: HyperlinkButton,
    classic: CheckBox,
    new_menu: Option<CheckBox>,
    start_menu: CheckBox,
    updates: CheckBox,
    apply: Button,
    apply_text: &'static str,
    cancel: Button,
    uninstall: Option<Button>,
    busy: ProgressRing,
    requests: mpsc::Sender<Request>,
    working: bool,
    area: RectInt32,
    icon: Option<u16>,
    version: &'static str,
    newer: Option<String>,
    saves: bool,
    offered: Option<String>,
}

thread_local! {
    static PENDING: RefCell<Option<(Form, mpsc::Sender<Request>)>> = const { RefCell::new(None) };
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    static APP: RefCell<Option<Application>> = const { RefCell::new(None) };
    static FAILURE: RefCell<Option<windows_core::Error>> = const { RefCell::new(None) };
    static RENDERING: RefCell<Option<windows_core::EventRevoker>> = const { RefCell::new(None) };
}

fn panic_text(panic: Box<dyn std::any::Any + Send>) -> String {
    match panic.downcast::<String>() {
        Ok(text) => *text,
        Err(panic) => panic.downcast::<&str>().map(|text| text.to_string()).unwrap_or_else(|_| "setup stopped unexpectedly".into()),
    }
}

fn guarded<T>(work: impl FnOnce() -> std::result::Result<T, String>) -> std::result::Result<T, String> {
    std::panic::catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|panic| Err(panic_text(panic)))
}

pub fn run<F>(form: Form, mut act: F, mut tasks: impl Tasks) -> Result<()>
where
    F: FnMut(Answer) -> Outcome + Send,
{
    crate::runtime::load()?;
    std::thread::scope(|scope| {
        let (requests, received) = mpsc::channel::<Request>();
        scope.spawn(move || {
            while let Ok(request) = received.recv() {
                let reply: Reply = match request.work {
                    Work::Answer(answer) => {
                        let applying = matches!(answer, Answer::Apply(_));
                        let outcome = guarded(|| act(answer));
                        Box::new(move || report(outcome, applying))
                    }
                    Work::Check => {
                        let found = guarded(|| tasks.latest());
                        Box::new(move || offer(found))
                    }
                    Work::Install => {
                        let installed = guarded(|| tasks.install());
                        Box::new(move || installed_update(installed))
                    }
                    Work::PutOff(how) => {
                        let saved = guarded(|| tasks.put_off(how));
                        Box::new(move || put_off_update(saved))
                    }
                    Work::ClearThumbnails => {
                        let cleared = guarded(|| tasks.clear_thumbnails());
                        Box::new(move || cleared_thumbnails(cleared))
                    }
                };
                let finished = Mutex::new(Some(reply));
                let _ = request.queue.TryEnqueue(&DispatcherQueueHandler::new(move || {
                    if let Some(reply) = finished.lock().unwrap().take() {
                        fail_on_error(reply());
                    }
                }));
            }
        });
        PENDING.set(Some((form, requests)));
        let started = Application::Start(&ApplicationInitializationCallback::new(|_| match crate::app::compose(|| fail_on_error(launch())) {
            Ok(app) => APP.set(Some(app)),
            Err(error) => FAILURE.set(Some(error)),
        }));
        UI.take();
        PENDING.take();
        APP.take();
        started?;
        FAILURE.take().map_or(Ok(()), Err)
    })
}

pub(crate) fn fail_on_error(result: Result<()>) {
    if let Err(error) = result {
        FAILURE.set(Some(error));
        if let Ok(app) = Application::Current() {
            let _ = app.Exit();
        }
    }
}

pub(crate) fn resource<T: Interface>(key: &str) -> Result<T> {
    let resources: IMap<IInspectable, IInspectable> = Application::Current()?.Resources()?.cast()?;
    resources.Lookup(&PropertyValue::CreateString(key)?)?.cast()
}

pub(crate) fn element(item: &impl Interface) -> Result<FrameworkElement> {
    item.cast()
}

pub(crate) fn add(panel: &impl Interface, child: &impl Interface) -> Result<()> {
    let children: IVector<UIElement> = panel.cast::<Panel>()?.Children()?.cast()?;
    children.Append(&child.cast::<UIElement>()?)
}

pub(crate) fn place(grid: &Grid, item: &impl Interface, row: i32, column: i32) -> Result<()> {
    let item = element(item)?;
    Grid::SetRow(&item, row)?;
    Grid::SetColumn(&item, column)?;
    add(grid, &item)
}

pub(crate) fn edges(left: f64, top: f64, right: f64, bottom: f64) -> Thickness {
    Thickness { left, top, right, bottom }
}

pub(crate) fn label(value: &str, style: Option<&str>) -> Result<TextBlock> {
    let block = TextBlock::new()?;
    block.SetText(value)?;
    let frame = element(&block)?;
    frame.SetVerticalAlignment(VerticalAlignment::Center)?;
    if let Some(style) = style {
        frame.SetStyle(&resource::<Style>(style)?)?;
    }
    Ok(block)
}

fn check_box(id: &str, content: Option<&TextBlock>, on: bool) -> Result<CheckBox> {
    let check = CheckBox::new()?;
    let frame = element(&check)?;
    frame.SetName(id)?;
    if let Some(content) = content {
        check.cast::<ContentControl>()?.SetContent(content)?;
    } else {
        frame.SetMinWidth(0.0)?;
    }
    check.cast::<ToggleButton>()?.SetIsChecked(Some(on))?;
    Ok(check)
}

pub(crate) fn button(id: &str, text: &str, key: Option<VirtualKey>) -> Result<Button> {
    let button = Button::new()?;
    let frame = element(&button)?;
    frame.SetName(id)?;
    frame.SetMinWidth(96.0)?;
    button.cast::<ContentControl>()?.SetContent(&PropertyValue::CreateString(text)?)?;
    if let Some(key) = key {
        let accelerator = KeyboardAccelerator::new()?;
        accelerator.SetKey(key)?;
        let accelerators: IVector<KeyboardAccelerator> = button.cast::<UIElement>()?.KeyboardAccelerators()?.cast()?;
        accelerators.Append(&accelerator)?;
        button.cast::<UIElement>()?.SetKeyboardAcceleratorPlacementMode(KeyboardAcceleratorPlacementMode::Hidden)?;
    }
    Ok(button)
}

pub(crate) fn columns(grid: &Grid, count: usize, star: Option<usize>) -> Result<()> {
    let definitions: IVector<ColumnDefinition> = grid.ColumnDefinitions()?.cast()?;
    for index in 0..count {
        let column = ColumnDefinition::new()?;
        let unit = if star == Some(index) { GridUnitType::Star } else { GridUnitType::Auto };
        column.SetWidth(GridLength { value: 1.0, grid_unit_type: unit })?;
        definitions.Append(&column)?;
    }
    Ok(())
}

pub(crate) fn rows(grid: &Grid, count: usize, star: Option<usize>) -> Result<()> {
    let definitions: IVector<RowDefinition> = grid.RowDefinitions()?.cast()?;
    for index in 0..count {
        let row = RowDefinition::new()?;
        let unit = if star == Some(index) { GridUnitType::Star } else { GridUnitType::Auto };
        row.SetHeight(GridLength { value: 1.0, grid_unit_type: unit })?;
        definitions.Append(&row)?;
    }
    Ok(())
}

const FIRST_HEADING: f64 = 7.0;

fn section(body: &StackPanel, title: &str) -> Result<()> {
    let heading = label(title, Some("BodyStrongTextBlockStyle"))?;
    let first = body.cast::<Panel>()?.Children()?.cast::<IVector<UIElement>>()?.Size()? == 0;
    element(&heading)?.SetMargin(edges(0.0, if first { FIRST_HEADING } else { 20.0 }, 0.0, 4.0))?;
    add(body, &heading)
}

fn note(body: &StackPanel, text: &str, above: f64) -> Result<()> {
    let note = label(text, Some("CaptionTextBlockStyle"))?;
    note.SetForeground(&resource::<Brush>("TextFillColorSecondaryBrush")?)?;
    element(&note)?.SetMargin(edges(0.0, above, 0.0, 0.0))?;
    add(body, &note)
}

fn clicked(control: &impl Interface, action: impl Fn() -> Result<()> + Send + Sync + 'static) -> Result<()> {
    control.cast::<ButtonBase>()?.Click(move |_, _| fail_on_error(action()))?.into_token();
    Ok(())
}

fn new_menu_text(needs_admin: bool) -> &'static str {
    if needs_admin { NEW_MENU_ADMIN_TEXT } else { NEW_MENU_TEXT }
}

fn heading(id: &str, text: &str) -> Result<CheckBox> {
    check_box(id, Some(&label(text, Some("BodyStrongTextBlockStyle"))?), false)
}

fn table(body: &StackPanel, form: &Form, tab: Tab) -> Result<Vec<Column>> {
    let listed: Vec<&Row> = form.rows.iter().filter(|row| row.tab == tab).collect();
    let mut columns = vec![Column { opening: false, header: heading(&all_thumbnails_id(tab), THUMBNAILS_HEADER)?, boxes: Vec::new() }];
    if listed.iter().any(|row| row.opening.is_some()) {
        columns.push(Column { opening: true, header: heading(&all_opening_id(tab), OPENING_HEADER)?, boxes: Vec::new() });
    }
    let width = columns.len() + 2;
    let grid = Grid::new()?;
    grid.SetColumnSpacing(24.0)?;
    self::columns(&grid, width, Some(1))?;
    rows(&grid, listed.len() + 2, None)?;
    place(&grid, &label("Extension", Some("BodyStrongTextBlockStyle"))?, 0, 0)?;
    place(&grid, &label("Description", Some("BodyStrongTextBlockStyle"))?, 0, 1)?;
    for (index, column) in columns.iter().enumerate() {
        place(&grid, &column.header, 0, index as i32 + 2)?;
    }
    let divider = Border::new()?;
    divider.SetBackground(&resource::<Brush>("DividerStrokeColorDefaultBrush")?)?;
    let frame = element(&divider)?;
    frame.SetHeight(1.0)?;
    frame.SetMargin(edges(0.0, 2.0, 0.0, 4.0))?;
    Grid::SetColumnSpan(&frame, width as i32)?;
    place(&grid, &divider, 1, 0)?;
    for (index, row) in listed.into_iter().enumerate() {
        let at = index as i32 + 2;
        place(&grid, &label(&format!(".{}", row.extension), None)?, at, 0)?;
        let description = label(row.description, None)?;
        description.SetForeground(&resource::<Brush>("TextFillColorSecondaryBrush")?)?;
        place(&grid, &description, at, 1)?;
        for (index, column) in columns.iter_mut().enumerate() {
            let (id, on, header) = if column.opening { (opening_id(row.extension), row.opening, OPENING_HEADER) } else { (thumbnails_id(row.extension), Some(row.thumbnails), THUMBNAILS_HEADER) };
            let Some(on) = on else { continue };
            let check = check_box(&id, None, on)?;
            AutomationProperties::SetName(&check.cast::<DependencyObject>()?, &format!("{header} for .{}", row.extension))?;
            place(&grid, &check, at, index as i32 + 2)?;
            column.boxes.push((row.extension, check));
        }
    }
    add(body, &grid)?;
    note(body, if tab == Tab::Images { IMAGES_NOTE } else { MODELS_NOTE }, 8.0)?;
    Ok(columns)
}

fn selector() -> Result<SelectorBar> {
    let bar = SelectorBar::new()?;
    element(&bar)?.SetMargin(edges(12.0, 4.0, 12.0, 0.0))?;
    let items: IVector<SelectorBarItem> = bar.Items()?.cast()?;
    for tab in TABS {
        let item = SelectorBarItem::new()?;
        item.SetText(&format!("{tab:?}"))?;
        items.Append(&item)?;
    }
    Ok(bar)
}

pub(crate) fn dress(window: &Window, title: &str, icon: Option<u16>) -> Result<AppWindow> {
    window.SetTitle(title)?;
    if let Some(icon) = icon {
        set_icon(window, icon)?;
    }
    let window: IWindow2 = window.cast()?;
    window.SetSystemBackdrop(&MicaBackdrop::new()?)?;
    let app_window = window.AppWindow()?;
    app_window.cast::<IAppWindow>()?.TitleBar()?.cast::<IAppWindowTitleBar3>()?.SetPreferredTheme(TitleBarTheme::UseDefaultAppMode)?;
    if let Ok(presenter) = app_window.Presenter()?.cast::<OverlappedPresenter>() {
        presenter.SetIsMaximizable(false)?;
        presenter.SetIsResizable(false)?;
    }
    Ok(app_window)
}

pub(crate) fn footer(bar: &Grid) -> Result<Border> {
    let footer = Border::new()?;
    footer.SetBackground(&resource::<Brush>("LayerFillColorDefaultBrush")?)?;
    footer.SetBorderBrush(&resource::<Brush>("CardStrokeColorDefaultBrush")?)?;
    footer.SetBorderThickness(edges(0.0, 1.0, 0.0, 0.0))?;
    footer.SetPadding(edges(24.0, 16.0, 24.0, 16.0))?;
    footer.SetChild(bar)?;
    Ok(footer)
}

fn launch() -> Result<()> {
    Application::Current()?.SetResources(&XamlControlsResources::new()?)?;
    let (form, requests) = PENDING.take().expect("the setup form is set before the app starts");
    let window = Window::new()?;
    let app_window = dress(&window, &window_title(form.version), form.icon)?;

    let selector = selector()?;
    let pages = Grid::new()?;
    let mut bodies = Vec::new();
    for _ in TABS {
        let body = StackPanel::new()?;
        body.SetPadding(edges(24.0, 12.0, 24.0, 24.0))?;
        add(&pages, &body)?;
        bodies.push(body);
    }
    let [models, images, minecraft, general] = &bodies[..] else { unreachable!("every tab has a page") };
    let mut columns = table(models, &form, Tab::Models)?;
    columns.extend(table(minecraft, &form, Tab::Minecraft)?);
    columns.extend(table(images, &form, Tab::Images)?);
    section(minecraft, "Animated textures")?;
    let first_frames = check_box(FIRST_FRAMES, Some(&label(FIRST_FRAMES_TEXT, None)?), form.first_frames)?;
    add(minecraft, &first_frames)?;
    note(minecraft, FIRST_FRAMES_NOTE, 0.0)?;
    let turn_on_png = HyperlinkButton::new()?;
    turn_on_png.cast::<ContentControl>()?.SetContent(&label(TURN_ON_PNG_TEXT, None)?)?;
    let link = element(&turn_on_png)?;
    link.SetName(TURN_ON_PNG)?;
    link.SetMargin(edges(-12.0, 4.0, 0.0, 0.0))?;
    add(minecraft, &turn_on_png)?;
    section(general, "Context menu")?;
    let classic = check_box(CLASSIC, Some(&label(CLASSIC_TEXT, None)?), form.classic_menu)?;
    add(general, &classic)?;
    let new_menu = match &form.new_menu {
        Some(offer) => {
            let check = check_box(NEW_MENU, Some(&label(new_menu_text(offer.needs_admin), None)?), offer.on)?;
            add(general, &check)?;
            Some(check)
        }
        None => None,
    };
    section(general, "Start menu")?;
    let start_menu = check_box(START_MENU, Some(&label(START_MENU_TEXT, None)?), form.start_menu)?;
    add(general, &start_menu)?;
    section(general, "Updates")?;
    let updates = check_box(UPDATES, Some(&label(UPDATES_TEXT, None)?), form.updates)?;
    add(general, &updates)?;
    let check_updates = if form.installed {
        let check = button(CHECK_UPDATES, CHECK_UPDATES_TEXT, None)?;
        element(&check)?.SetMargin(edges(0.0, 8.0, 0.0, 0.0))?;
        add(general, &check)?;
        Some(check)
    } else {
        None
    };

    let scroll = ScrollViewer::new()?;
    scroll.cast::<ContentControl>()?.SetContent(&pages)?;

    let bar = Grid::new()?;
    bar.SetColumnSpacing(8.0)?;
    self::columns(&bar, 5, Some(1))?;
    let uninstall = if form.installed {
        let uninstall = button(UNINSTALL, "Uninstall", None)?;
        place(&bar, &uninstall, 0, 0)?;
        Some(uninstall)
    } else {
        None
    };
    let busy = ProgressRing::new()?;
    let ring = element(&busy)?;
    ring.SetWidth(20.0)?;
    ring.SetHeight(20.0)?;
    busy.SetIsActive(false)?;
    place(&bar, &busy, 0, 2)?;
    let saves = form.installed && !form.update && form.newer.is_none();
    let apply_text = match (&form.newer, form.update, form.installed) {
        (Some(_), ..) => "Downgrade",
        (None, true, _) => "Update",
        (None, false, true) => "Save",
        (None, false, false) => "Install",
    };
    let apply = button(APPLY, NEXT_TEXT, Some(VirtualKey::Enter))?;
    element(&apply)?.SetStyle(&resource::<Style>("AccentButtonStyle")?)?;
    place(&bar, &apply, 0, 3)?;
    let cancel = button(CANCEL, "Cancel", Some(VirtualKey::Escape))?;
    place(&bar, &cancel, 0, 4)?;
    let footer = footer(&bar)?;

    let root = Grid::new()?;
    rows(&root, 3, Some(1))?;
    place(&root, &selector, 0, 0)?;
    place(&root, &scroll, 1, 0)?;
    place(&root, &footer, 2, 0)?;
    window.SetContent(&root)?;
    let area = DisplayArea::GetFromWindowId(app_window.Id()?, DisplayAreaFallback::Nearest)?.WorkArea()?;
    hide(&window, true)?;

    for (index, column) in columns.iter().enumerate() {
        for (_, check) in &column.boxes {
            clicked(check, refresh)?;
        }
        clicked(&column.header, move || toggle_column(index))?;
    }
    clicked(&turn_on_png, ask_for_png)?;
    selector.SelectionChanged(|_, _| fail_on_error(show_page()))?.into_token();
    apply.cast::<ButtonBase>()?.Click(|_, _| fail_on_error(advance()))?.into_token();
    cancel.cast::<ButtonBase>()?.Click(|_, _| fail_on_error(close()))?.into_token();
    if let Some(uninstall) = &uninstall {
        uninstall.cast::<ButtonBase>()?.Click(|_, _| fail_on_error(ask_to_uninstall()))?.into_token();
    }
    if let Some(check) = &check_updates {
        check.cast::<ButtonBase>()?.Click(|_, _| fail_on_error(begin(Work::Check)))?.into_token();
    }
    element(&root)?.Loaded(|_, _| fail_on_error(fit()))?.into_token();
    window.Closed(|_, closing| {
        if UI.with_borrow(|ui| ui.as_ref().is_some_and(|ui| ui.working))
            && let Ok(closing) = closing.ok()
        {
            let _ = closing.SetHandled(true);
        }
    })?
    .into_token();

    UI.set(Some(Ui { window: window.clone(), root, selector, pages, bodies, footer, scroll, columns, first_frames, turn_on_png, classic, new_menu, start_menu, updates, apply, apply_text, cancel, uninstall, busy, requests, working: false, area, icon: form.icon, version: form.version, saves, newer: form.newer, offered: None }));
    refresh()?;
    window.Activate()
}

fn with_ui<T>(work: impl FnOnce(&mut Ui) -> Result<T>) -> Result<T> {
    UI.with_borrow_mut(|ui| work(ui.as_mut().expect("the setup window is open")))
}

fn ticked(check: &CheckBox) -> Result<bool> {
    check.cast::<ToggleButton>()?.IsChecked()
}

fn refresh() -> Result<()> {
    with_ui(|ui| {
        for column in &ui.columns {
            let on = column.boxes.iter().map(|(_, check)| ticked(check)).collect::<Result<Vec<_>>>()?.into_iter().filter(|on| *on).count();
            let state = if on == column.boxes.len() { Some(true) } else if on == 0 { Some(false) } else { None };
            column.header.cast::<ToggleButton>()?.SetIsChecked(state)?;
        }
        let link = if ticked(png(ui))? { Visibility::Collapsed } else { Visibility::Visible };
        ui.turn_on_png.cast::<UIElement>()?.SetVisibility(link)
    })
}

fn png(ui: &Ui) -> &CheckBox {
    let mut boxes = ui.columns.iter().filter(|column| !column.opening).flat_map(|column| &column.boxes);
    &boxes.find(|(extension, _)| *extension == "png").expect("the form lists .png").1
}

fn open_tab(tab: Tab) -> Result<()> {
    let selector = with_ui(|ui| Ok(ui.selector.clone()))?;
    let items: IVector<SelectorBarItem> = selector.Items()?.cast()?;
    let at = TABS.iter().position(|other| *other == tab).expect("every tab is listed");
    selector.SetSelectedItem(&items.GetAt(at as u32)?)
}

fn selected(selector: &SelectorBar) -> Result<Option<usize>> {
    let items: IVector<SelectorBarItem> = selector.Items()?.cast()?;
    let mut at = 0;
    Ok(items.IndexOf(&selector.SelectedItem()?, &mut at)?.then_some(at as usize))
}

fn show_page() -> Result<()> {
    let (selector, bodies, apply, apply_text) = with_ui(|ui| Ok((ui.selector.clone(), ui.bodies.clone(), ui.apply.clone(), ui.apply_text)))?;
    let Some(at) = selected(&selector)? else { return Ok(()) };
    for (index, body) in bodies.iter().enumerate() {
        body.cast::<UIElement>()?.SetVisibility(if index == at { Visibility::Visible } else { Visibility::Collapsed })?;
    }
    let text = if at + 1 < TABS.len() { NEXT_TEXT } else { apply_text };
    apply.cast::<ContentControl>()?.SetContent(&PropertyValue::CreateString(text)?)
}

fn advance() -> Result<()> {
    let selector = with_ui(|ui| Ok(ui.selector.clone()))?;
    match selected(&selector)?.and_then(|at| TABS.get(at + 1)) {
        Some(next) => open_tab(*next),
        None => apply_choices(),
    }
}

fn ask_for_png() -> Result<()> {
    let check = with_ui(|ui| Ok(png(ui).clone()))?;
    check.cast::<ToggleButton>()?.SetIsChecked(Some(true))?;
    refresh()?;
    open_tab(Tab::Images)?;
    check.cast::<UIElement>()?.Focus(FocusState::Programmatic)?;
    Ok(())
}

fn toggle_column(index: usize) -> Result<()> {
    with_ui(|ui| {
        let column = &ui.columns[index];
        let all = column.boxes.iter().map(|(_, check)| ticked(check)).collect::<Result<Vec<_>>>()?.into_iter().all(|on| on);
        for (_, check) in &column.boxes {
            check.cast::<ToggleButton>()?.SetIsChecked(Some(!all))?;
        }
        Ok(())
    })?;
    refresh()
}

fn picked(ui: &Ui) -> Result<Picked> {
    let pick = |opening: bool| -> Result<Vec<&'static str>> {
        let mut chosen = Vec::new();
        for (extension, check) in ui.columns.iter().filter(|column| column.opening == opening).flat_map(|column| &column.boxes) {
            if ticked(check)? {
                chosen.push(*extension);
            }
        }
        Ok(chosen)
    };
    Ok(Picked {
        thumbnails: pick(false)?,
        first_frames: ticked(&ui.first_frames)?,
        opening: pick(true)?,
        classic_menu: ticked(&ui.classic)?,
        new_menu: ui.new_menu.as_ref().map(ticked).transpose()?.unwrap_or(false),
        start_menu: ticked(&ui.start_menu)?,
        updates: ticked(&ui.updates)?,
    })
}

fn set_working(ui: &mut Ui, working: bool) -> Result<()> {
    ui.working = working;
    ui.scroll.cast::<Control>()?.SetIsEnabled(!working)?;
    for button in [Some(&ui.apply), Some(&ui.cancel), ui.uninstall.as_ref()].into_iter().flatten() {
        button.cast::<Control>()?.SetIsEnabled(!working)?;
    }
    ui.busy.SetIsActive(working)
}

fn begin(work: Work) -> Result<()> {
    with_ui(|ui| {
        set_working(ui, true)?;
        let queue = DispatcherQueue::GetForCurrentThread()?;
        ui.requests.send(Request { work, queue }).expect("the setup worker is waiting");
        Ok(())
    })
}

fn apply_choices() -> Result<()> {
    let picked = with_ui(|ui| picked(ui))?;
    begin(Work::Answer(Answer::Apply(picked)))
}

fn offer(found: std::result::Result<Option<Available>, String>) -> Result<()> {
    let (window, icon, current) = with_ui(|ui| {
        set_working(ui, false)?;
        Ok((ui.window.clone(), ui.icon, ui.version))
    })?;
    match found {
        Ok(Some(available)) => {
            with_ui(|ui| {
                ui.offered = Some(available.version.clone());
                Ok(())
            })?;
            changes::offer(handle(&window)?, icon, current, available, decide)?;
        }
        Ok(None) => {
            dialog(UP_TO_DATE, &up_to_date_text(current), None, "OK")?.ShowAsync()?;
        }
        Err(error) => {
            dialog(CHECK_FAILED, &error, None, "OK")?.ShowAsync()?;
        }
    }
    Ok(())
}

fn decide(decision: Decision) -> Result<()> {
    begin(match decision {
        Decision::Update => Work::Install,
        Decision::PutOff(how) => Work::PutOff(how),
    })
}

fn put_off_update(saved: std::result::Result<(), String>) -> Result<()> {
    with_ui(|ui| set_working(ui, false))?;
    if let Err(error) = saved {
        dialog(PUT_OFF_FAILED, &error, None, "OK")?.ShowAsync()?;
    }
    Ok(())
}

fn installed_update(installed: std::result::Result<(), String>) -> Result<()> {
    match installed {
        Ok(()) => {
            let version = with_ui(|ui| Ok(ui.offered.take().expect("an update was offered before it was installed")))?;
            report(Ok(Applied::Installed(Done { title: UPDATED.into(), text: updated_text(&version) })), false)
        }
        Err(error) => {
            with_ui(|ui| set_working(ui, false))?;
            dialog(UPDATE_FAILED, &error, None, "OK")?.ShowAsync()?;
            Ok(())
        }
    }
}

fn cleared_thumbnails(cleared: std::result::Result<(), String>) -> Result<()> {
    let done = match cleared {
        Ok(()) => Done { title: CLEARED.into(), text: CLEARED_TEXT.into() },
        Err(text) => Done { title: CLEAR_FAILED.into(), text },
    };
    report(Ok(Applied::Finished(done)), false)
}

fn offer_to_clear(done: &Done) -> Result<()> {
    let question = dialog(&done.title, &with_clear_question(&done.text), Some(CLEAR_TEXT), KEEP_TEXT)?;
    question.SetDefaultButton(ContentDialogButton::Primary)?;
    question
        .Closed(|_, closed| {
            let accepted = closed.ok().is_ok_and(|closed| closed.Result().is_ok_and(|result| result == ContentDialogResult::Primary));
            fail_on_error(if accepted { begin(Work::ClearThumbnails) } else { close() });
        })?
        .into_token();
    question.ShowAsync()?;
    Ok(())
}

fn close() -> Result<()> {
    let window = with_ui(|ui| Ok(ui.window.clone()))?;
    window.Close()
}

fn dialog(title: &str, text: &str, primary: Option<&str>, close_text: &str) -> Result<ContentDialog> {
    let dialog = ContentDialog::new()?;
    let xaml_root = with_ui(|ui| element(&ui.root)?.cast::<UIElement>()?.XamlRoot())?;
    dialog.cast::<UIElement>()?.SetXamlRoot(&xaml_root)?;
    element(&dialog)?.SetStyle(&resource::<Style>("DefaultContentDialogStyle")?)?;
    dialog.SetTitle(&PropertyValue::CreateString(title)?)?;
    let block = label(text, None)?;
    block.SetTextWrapping(TextWrapping::Wrap)?;
    dialog.cast::<ContentControl>()?.SetContent(&block)?;
    if let Some(primary) = primary {
        dialog.SetPrimaryButtonText(primary)?;
    }
    dialog.SetCloseButtonText(close_text)?;
    dialog.SetDefaultButton(ContentDialogButton::Close)?;
    Ok(dialog)
}

fn ask_to_uninstall() -> Result<()> {
    let question = dialog(UNINSTALL_QUESTION, UNINSTALL_TEXT, Some("Uninstall"), "Cancel")?;
    question
        .Closed(|_, closed| {
            if closed.ok().is_ok_and(|closed| closed.Result().is_ok_and(|result| result == ContentDialogResult::Primary)) {
                fail_on_error(begin(Work::Answer(Answer::Uninstall)));
            }
        })?
        .into_token();
    question.ShowAsync()?;
    Ok(())
}

fn warn_of_downgrade() -> Result<()> {
    let (newer, version) = with_ui(|ui| Ok((ui.newer.clone(), ui.version)))?;
    let Some(newer) = newer else { return Ok(()) };
    let warning = dialog(NEWER_INSTALLED, &newer_text(&newer, version), Some("Continue"), "Cancel")?;
    warning
        .Closed(|_, closed| {
            if !closed.ok().is_ok_and(|closed| closed.Result().is_ok_and(|result| result == ContentDialogResult::Primary)) {
                fail_on_error(close());
            }
        })?
        .into_token();
    warning.ShowAsync()?;
    Ok(())
}

fn keep_open(ui: &Ui, needs_admin: bool) -> Result<()> {
    if let Some(check) = &ui.new_menu {
        check.cast::<ContentControl>()?.SetContent(&label(new_menu_text(needs_admin), None)?)?;
    }
    ui.cancel.cast::<ContentControl>()?.SetContent(&PropertyValue::CreateString("Close")?)
}

fn report(outcome: Outcome, applying: bool) -> Result<()> {
    let clears = matches!(outcome, Ok(Applied::Installed(_)));
    let (done, stays) = with_ui(|ui| {
        let (done, stays) = match outcome {
            Ok(Applied::Finished(done) | Applied::Installed(done)) => (done, false),
            Ok(Applied::Saved { done, needs_admin }) => {
                keep_open(ui, needs_admin)?;
                (done, true)
            }
            Err(text) => (Done { title: FAILED.into(), text }, applying && ui.saves),
        };
        if stays {
            set_working(ui, false)?;
        } else {
            ui.working = false;
            ui.busy.SetIsActive(false)?;
        }
        Ok((done, stays))
    })?;
    if clears {
        return offer_to_clear(&done);
    }
    let message = dialog(&done.title, &done.text, None, "OK")?;
    if !stays {
        message.Closed(|_, _| fail_on_error(close()))?.into_token();
    }
    message.ShowAsync()?;
    Ok(())
}

fn fit() -> Result<()> {
    let (window, root, selector, pages, footer) = with_ui(|ui| Ok((ui.window.clone(), ui.root.clone(), ui.selector.clone(), ui.pages.clone(), ui.footer.clone())))?;
    let scale = root.cast::<UIElement>()?.XamlRoot()?.RasterizationScale()?;
    let unlimited = Size { width: f32::INFINITY, height: f32::INFINITY };
    let mut wanted = Size { width: 0.0, height: 0.0 };
    for part in [selector.cast::<UIElement>()?, pages.cast::<UIElement>()?, footer.cast::<UIElement>()?] {
        part.Measure(unlimited)?;
        let size = part.DesiredSize()?;
        wanted.width = wanted.width.max(size.width);
        wanted.height += size.height;
    }
    open_tab(Tab::Models)?;
    let app_window = window.cast::<IWindow2>()?.AppWindow()?;
    let (area, apply) = with_ui(|ui| Ok((ui.area, ui.apply.clone())))?;
    let frame = resize(&app_window, wanted, scale, area)?;
    app_window.Move(PointInt32 { x: area.x + (area.width - frame.width) / 2, y: area.y + (area.height - frame.height) / 2 })?;
    reveal(&window, &apply, warn_of_downgrade)
}

pub(crate) fn resize(app_window: &AppWindow, wanted: Size, scale: f64, area: RectInt32) -> Result<SizeInt32> {
    let frame = app_window.Size()?;
    let resizable: IAppWindow2 = app_window.cast()?;
    let client = resizable.ClientSize()?;
    let (extra_width, extra_height) = (frame.width - client.width, frame.height - client.height);
    let width = ((wanted.width as f64 * scale).ceil() as i32).min(area.width - extra_width);
    let height = ((wanted.height as f64 * scale).ceil() as i32).min(area.height * 9 / 10 - extra_height);
    resizable.ResizeClient(SizeInt32 { width, height })?;
    app_window.Size()
}

pub(crate) fn reveal(window: &Window, focus: &Button, then: fn() -> Result<()>) -> Result<()> {
    let (window, focus) = (window.clone(), focus.clone());
    let frames = AtomicU32::new(0);
    let revoker = CompositionTarget::Rendering(move |_, _| {
        if frames.fetch_add(1, Ordering::Relaxed) == 1 {
            RENDERING.take();
            fail_on_error(hide(&window, false).and_then(|()| focus.cast::<UIElement>()?.Focus(FocusState::Programmatic)).and_then(|_| then()));
        }
    })?;
    RENDERING.set(Some(revoker));
    Ok(())
}

pub(crate) fn handle(window: &Window) -> Result<HWND> {
    let mut handle = HWND::default();
    unsafe { window.cast::<IWindowNative>()?.window_handle(&mut handle).ok()? };
    Ok(handle)
}

pub(crate) fn hide(window: &Window, hidden: bool) -> Result<()> {
    let handle = handle(window)?;
    let region = hidden.then(|| unsafe { CreateRectRgn(0, 0, 0, 0) });
    if unsafe { SetWindowRgn(handle, region, true) } == 0 {
        return Err(windows_core::Error::from_thread());
    }
    Ok(())
}

fn set_icon(window: &Window, id: u16) -> Result<()> {
    let handle = handle(window)?;
    unsafe {
        let module = GetModuleHandleW(None)?;
        let dpi = GetDpiForWindow(handle);
        for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let size = GetSystemMetricsForDpi(metric, dpi);
            let icon = LoadImageW(Some(module.into()), windows_core::PCWSTR(id as usize as *const u16), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)?;
            SendMessageW(handle, WM_SETICON, Some(WPARAM(kind as usize)), Some(LPARAM(icon.0 as isize)));
        }
    }
    Ok(())
}
