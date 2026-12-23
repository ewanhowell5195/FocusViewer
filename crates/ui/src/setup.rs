use crate::bindings::*;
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
use windows_core::{HRESULT, HSTRING, IInspectable, IUnknown, Interface, Ref, Result, implement, interface};

#[interface("EECDBF0E-BAE9-4CB6-A68E-9598E1CB57BB")]
unsafe trait IWindowNative: IUnknown {
    fn window_handle(&self, handle: *mut HWND) -> HRESULT;
}

pub const TITLE: &str = "FocusViewer Setup";
pub const THUMBNAILS_HEADER: &str = "Thumbnails";
pub const OPENING_HEADER: &str = "Opening";
pub const FOOTNOTE: &str = "Thumbnails covers the preview pane too. Opening makes FocusViewer the app that opens the file.";
pub const CLASSIC_TEXT: &str = "Preview with FocusViewer in the classic menu";
pub const NEW_MENU_TEXT: &str = "Preview with FocusViewer in the Windows 11 menu";
pub const NEW_MENU_ADMIN_TEXT: &str = "Preview with FocusViewer in the Windows 11 menu (asks for admin approval)";
pub const UPDATES_TEXT: &str = "Check for new versions automatically";
pub const UNINSTALL_QUESTION: &str = "Uninstall FocusViewer?";
pub const UNINSTALL_TEXT: &str = "FocusViewer and its settings are removed, and whatever handled these files before is put back.";
pub const CHECK_UPDATES_TEXT: &str = "Check for updates";
pub const UP_TO_DATE: &str = "FocusViewer is up to date";
pub const CHECK_FAILED: &str = "Update check failed";
pub const UPDATE_FAILED: &str = "Update failed";
pub const UPDATED: &str = "FocusViewer is updated";

pub const ALL_THUMBNAILS: &str = "all-thumbnails";
pub const ALL_OPENING: &str = "all-opening";
pub const CLASSIC: &str = "classic-menu";
pub const NEW_MENU: &str = "new-menu";
pub const UPDATES: &str = "updates";
pub const APPLY: &str = "apply";
pub const CANCEL: &str = "cancel";
pub const UNINSTALL: &str = "uninstall";
pub const CHECK_UPDATES: &str = "check-updates";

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

pub fn thumbnails_id(extension: &str) -> String {
    format!("thumbnails-{extension}")
}

pub fn opening_id(extension: &str) -> String {
    format!("opening-{extension}")
}

pub struct Row {
    pub extension: &'static str,
    pub description: &'static str,
    pub thumbnails: bool,
    pub opening: bool,
}

pub struct NewMenu {
    pub on: bool,
    pub needs_admin: bool,
}

pub struct Form {
    pub rows: Vec<Row>,
    pub classic_menu: bool,
    pub new_menu: Option<NewMenu>,
    pub updates: bool,
    pub installed: bool,
    pub update: bool,
    pub icon: Option<u16>,
    pub version: &'static str,
}

pub trait Updates: Send {
    fn latest(&mut self) -> std::result::Result<Option<String>, String>;
    fn install(&mut self) -> std::result::Result<(), String>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    pub thumbnails: Vec<&'static str>,
    pub opening: Vec<&'static str>,
    pub classic_menu: bool,
    pub new_menu: bool,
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

pub type Outcome = std::result::Result<Done, String>;

enum Work {
    Answer(Answer),
    Check,
    Install,
}

struct Request {
    work: Work,
    queue: DispatcherQueue,
}

type Reply = Box<dyn FnOnce() -> Result<()> + Send>;

struct Column {
    header: CheckBox,
    boxes: Vec<CheckBox>,
}

struct Ui {
    window: Window,
    root: Grid,
    body: StackPanel,
    footer: Border,
    scroll: ScrollViewer,
    extensions: Vec<&'static str>,
    thumbnails: Column,
    opening: Column,
    classic: CheckBox,
    new_menu: Option<CheckBox>,
    updates: CheckBox,
    apply: Button,
    cancel: Button,
    uninstall: Option<Button>,
    busy: ProgressRing,
    requests: mpsc::Sender<Request>,
    working: bool,
    area: RectInt32,
    version: &'static str,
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

pub fn run<F>(form: Form, act: F, mut updates: impl Updates) -> Result<()>
where
    F: FnOnce(Answer) -> Outcome + Send,
{
    crate::runtime::load()?;
    std::thread::scope(|scope| {
        let (requests, received) = mpsc::channel::<Request>();
        scope.spawn(move || {
            let mut act = Some(act);
            while let Ok(request) = received.recv() {
                let reply: Reply = match request.work {
                    Work::Answer(answer) => {
                        let act = act.take().expect("setup is answered once");
                        let outcome = guarded(|| act(answer));
                        Box::new(move || report(outcome))
                    }
                    Work::Check => {
                        let found = guarded(|| updates.latest());
                        Box::new(move || offer(found))
                    }
                    Work::Install => {
                        let installed = guarded(|| updates.install());
                        Box::new(move || installed_update(installed))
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
        let started = Application::Start(&ApplicationInitializationCallback::new(|_| match XamlControlsXamlMetaDataProvider::new().and_then(|provider| Application::compose(App { provider })) {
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

#[implement(IApplicationOverrides, IXamlMetadataProvider, Compose = true)]
struct App {
    provider: XamlControlsXamlMetaDataProvider,
}

impl IApplicationOverrides_Impl for App_Impl {
    fn OnLaunched(&self, _: Ref<LaunchActivatedEventArgs>) -> Result<()> {
        fail_on_error(launch());
        Ok(())
    }
}

impl IXamlMetadataProvider_Impl for App_Impl {
    fn GetXamlType(&self, r#type: &TypeName) -> Result<IXamlType> {
        self.provider.GetXamlType(r#type)
    }

    fn GetXamlTypeByFullName(&self, name: &HSTRING) -> Result<IXamlType> {
        self.provider.GetXamlTypeByFullName(&name.to_string_lossy())
    }

    fn GetXmlnsDefinitions(&self) -> Result<windows_core::Array<XmlnsDefinition>> {
        self.provider.GetXmlnsDefinitions()
    }
}

fn fail_on_error(result: Result<()>) {
    if let Err(error) = result {
        FAILURE.set(Some(error));
        if let Ok(app) = Application::Current() {
            let _ = app.Exit();
        }
    }
}

fn resource<T: Interface>(key: &str) -> Result<T> {
    let resources: IMap<IInspectable, IInspectable> = Application::Current()?.Resources()?.cast()?;
    resources.Lookup(&PropertyValue::CreateString(key)?)?.cast()
}

fn element(item: &impl Interface) -> Result<FrameworkElement> {
    item.cast()
}

fn add(panel: &impl Interface, child: &impl Interface) -> Result<()> {
    let children: IVector<UIElement> = panel.cast::<Panel>()?.Children()?.cast()?;
    children.Append(&child.cast::<UIElement>()?)
}

fn place(grid: &Grid, item: &impl Interface, row: i32, column: i32) -> Result<()> {
    let item = element(item)?;
    Grid::SetRow(&item, row)?;
    Grid::SetColumn(&item, column)?;
    add(grid, &item)
}

fn edges(left: f64, top: f64, right: f64, bottom: f64) -> Thickness {
    Thickness { left, top, right, bottom }
}

fn label(value: &str, style: Option<&str>) -> Result<TextBlock> {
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

fn button(id: &str, text: &str, key: Option<VirtualKey>) -> Result<Button> {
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

fn columns(grid: &Grid, count: usize, star: Option<usize>) -> Result<()> {
    let definitions: IVector<ColumnDefinition> = grid.ColumnDefinitions()?.cast()?;
    for index in 0..count {
        let column = ColumnDefinition::new()?;
        let unit = if star == Some(index) { GridUnitType::Star } else { GridUnitType::Auto };
        column.SetWidth(GridLength { value: 1.0, grid_unit_type: unit })?;
        definitions.Append(&column)?;
    }
    Ok(())
}

fn rows(grid: &Grid, count: usize, star: Option<usize>) -> Result<()> {
    let definitions: IVector<RowDefinition> = grid.RowDefinitions()?.cast()?;
    for index in 0..count {
        let row = RowDefinition::new()?;
        let unit = if star == Some(index) { GridUnitType::Star } else { GridUnitType::Auto };
        row.SetHeight(GridLength { value: 1.0, grid_unit_type: unit })?;
        definitions.Append(&row)?;
    }
    Ok(())
}

fn section(body: &StackPanel, title: &str) -> Result<()> {
    let heading = label(title, Some("BodyStrongTextBlockStyle"))?;
    element(&heading)?.SetMargin(edges(0.0, 20.0, 0.0, 4.0))?;
    add(body, &heading)
}

fn clicked(check: &CheckBox, action: fn() -> Result<()>) -> Result<()> {
    check.cast::<ButtonBase>()?.Click(move |_, _| fail_on_error(action()))?.into_token();
    Ok(())
}

fn table(form: &Form) -> Result<(Grid, Column, Column)> {
    let grid = Grid::new()?;
    grid.SetColumnSpacing(24.0)?;
    columns(&grid, 4, None)?;
    rows(&grid, form.rows.len() + 2, None)?;
    place(&grid, &label("Extension", Some("BodyStrongTextBlockStyle"))?, 0, 0)?;
    place(&grid, &label("Description", Some("BodyStrongTextBlockStyle"))?, 0, 1)?;
    let thumbnails_header = check_box(ALL_THUMBNAILS, Some(&label(THUMBNAILS_HEADER, Some("BodyStrongTextBlockStyle"))?), false)?;
    let opening_header = check_box(ALL_OPENING, Some(&label(OPENING_HEADER, Some("BodyStrongTextBlockStyle"))?), false)?;
    place(&grid, &thumbnails_header, 0, 2)?;
    place(&grid, &opening_header, 0, 3)?;
    let divider = Border::new()?;
    divider.SetBackground(&resource::<Brush>("DividerStrokeColorDefaultBrush")?)?;
    let frame = element(&divider)?;
    frame.SetHeight(1.0)?;
    frame.SetMargin(edges(0.0, 2.0, 0.0, 4.0))?;
    Grid::SetColumnSpan(&frame, 4)?;
    place(&grid, &divider, 1, 0)?;
    let (mut thumbnails, mut opening) = (Vec::new(), Vec::new());
    for (index, row) in form.rows.iter().enumerate() {
        let at = index as i32 + 2;
        place(&grid, &label(&format!(".{}", row.extension), None)?, at, 0)?;
        let description = label(row.description, None)?;
        description.SetForeground(&resource::<Brush>("TextFillColorSecondaryBrush")?)?;
        place(&grid, &description, at, 1)?;
        for (boxes, id, on, column, header) in [(&mut thumbnails, thumbnails_id(row.extension), row.thumbnails, 2, THUMBNAILS_HEADER), (&mut opening, opening_id(row.extension), row.opening, 3, OPENING_HEADER)] {
            let check = check_box(&id, None, on)?;
            AutomationProperties::SetName(&check.cast::<DependencyObject>()?, &format!("{header} for .{}", row.extension))?;
            place(&grid, &check, at, column)?;
            boxes.push(check);
        }
    }
    Ok((grid, Column { header: thumbnails_header, boxes: thumbnails }, Column { header: opening_header, boxes: opening }))
}

fn launch() -> Result<()> {
    Application::Current()?.SetResources(&XamlControlsResources::new()?)?;
    let (form, requests) = PENDING.take().expect("the setup form is set before the app starts");
    let window = Window::new()?;
    window.SetTitle(TITLE)?;
    if let Some(icon) = form.icon {
        set_icon(&window, icon)?;
    }

    let body = StackPanel::new()?;
    body.SetPadding(edges(24.0, 16.0, 24.0, 24.0))?;
    let (grid, thumbnails, opening) = table(&form)?;
    add(&body, &grid)?;
    let footnote = label(FOOTNOTE, Some("CaptionTextBlockStyle"))?;
    footnote.SetForeground(&resource::<Brush>("TextFillColorSecondaryBrush")?)?;
    element(&footnote)?.SetMargin(edges(0.0, 8.0, 0.0, 0.0))?;
    add(&body, &footnote)?;
    section(&body, "Context menu")?;
    let classic = check_box(CLASSIC, Some(&label(CLASSIC_TEXT, None)?), form.classic_menu)?;
    add(&body, &classic)?;
    let new_menu = match &form.new_menu {
        Some(offer) => {
            let check = check_box(NEW_MENU, Some(&label(if offer.needs_admin { NEW_MENU_ADMIN_TEXT } else { NEW_MENU_TEXT }, None)?), offer.on)?;
            add(&body, &check)?;
            Some(check)
        }
        None => None,
    };
    section(&body, "Updates")?;
    let updates = check_box(UPDATES, Some(&label(UPDATES_TEXT, None)?), form.updates)?;
    add(&body, &updates)?;
    let check_updates = if form.installed {
        let check = button(CHECK_UPDATES, CHECK_UPDATES_TEXT, None)?;
        element(&check)?.SetMargin(edges(0.0, 8.0, 0.0, 0.0))?;
        add(&body, &check)?;
        Some(check)
    } else {
        None
    };

    let scroll = ScrollViewer::new()?;
    scroll.cast::<ContentControl>()?.SetContent(&body)?;

    let footer = Border::new()?;
    footer.SetBackground(&resource::<Brush>("LayerFillColorDefaultBrush")?)?;
    footer.SetBorderBrush(&resource::<Brush>("CardStrokeColorDefaultBrush")?)?;
    footer.SetBorderThickness(edges(0.0, 1.0, 0.0, 0.0))?;
    footer.SetPadding(edges(24.0, 16.0, 24.0, 16.0))?;
    let bar = Grid::new()?;
    bar.SetColumnSpacing(8.0)?;
    columns(&bar, 5, Some(1))?;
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
    let apply_text = match (form.update, form.installed) {
        (true, _) => "Update",
        (false, true) => "Save",
        (false, false) => "Install",
    };
    let apply = button(APPLY, apply_text, Some(VirtualKey::Enter))?;
    element(&apply)?.SetStyle(&resource::<Style>("AccentButtonStyle")?)?;
    place(&bar, &apply, 0, 3)?;
    let cancel = button(CANCEL, "Cancel", Some(VirtualKey::Escape))?;
    place(&bar, &cancel, 0, 4)?;
    footer.SetChild(&bar)?;

    let root = Grid::new()?;
    rows(&root, 2, Some(0))?;
    place(&root, &scroll, 0, 0)?;
    place(&root, &footer, 1, 0)?;
    window.SetContent(&root)?;
    window.cast::<IWindow2>()?.SetSystemBackdrop(&MicaBackdrop::new()?)?;
    let app_window = window.cast::<IWindow2>()?.AppWindow()?;
    app_window.cast::<IAppWindow>()?.TitleBar()?.cast::<IAppWindowTitleBar3>()?.SetPreferredTheme(TitleBarTheme::UseDefaultAppMode)?;
    if let Ok(presenter) = app_window.Presenter()?.cast::<OverlappedPresenter>() {
        presenter.SetIsMaximizable(false)?;
        presenter.SetIsResizable(false)?;
    }
    let area = DisplayArea::GetFromWindowId(app_window.Id()?, DisplayAreaFallback::Nearest)?.WorkArea()?;
    hide(&window, true)?;

    for check in thumbnails.boxes.iter().chain(&opening.boxes) {
        clicked(check, refresh_headers)?;
    }
    clicked(&thumbnails.header, || toggle_column(|ui| &ui.thumbnails))?;
    clicked(&opening.header, || toggle_column(|ui| &ui.opening))?;
    apply.cast::<ButtonBase>()?.Click(|_, _| fail_on_error(apply_choices()))?.into_token();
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

    let extensions = form.rows.iter().map(|row| row.extension).collect();
    UI.set(Some(Ui { window: window.clone(), root, body, footer, scroll, extensions, thumbnails, opening, classic, new_menu, updates, apply, cancel, uninstall, busy, requests, working: false, area, version: form.version, offered: None }));
    refresh_headers()?;
    window.Activate()
}

fn with_ui<T>(work: impl FnOnce(&mut Ui) -> Result<T>) -> Result<T> {
    UI.with_borrow_mut(|ui| work(ui.as_mut().expect("the setup window is open")))
}

fn ticked(check: &CheckBox) -> Result<bool> {
    check.cast::<ToggleButton>()?.IsChecked()
}

fn refresh_headers() -> Result<()> {
    with_ui(|ui| {
        for column in [&ui.thumbnails, &ui.opening] {
            let on = column.boxes.iter().map(ticked).collect::<Result<Vec<_>>>()?.into_iter().filter(|on| *on).count();
            let state = if on == column.boxes.len() { Some(true) } else if on == 0 { Some(false) } else { None };
            column.header.cast::<ToggleButton>()?.SetIsChecked(state)?;
        }
        Ok(())
    })
}

fn toggle_column(pick: fn(&Ui) -> &Column) -> Result<()> {
    with_ui(|ui| {
        let column = pick(ui);
        let all = column.boxes.iter().map(ticked).collect::<Result<Vec<_>>>()?.into_iter().all(|on| on);
        for check in &column.boxes {
            check.cast::<ToggleButton>()?.SetIsChecked(Some(!all))?;
        }
        Ok(())
    })?;
    refresh_headers()
}

fn picked(ui: &Ui) -> Result<Picked> {
    let pick = |column: &Column| -> Result<Vec<&'static str>> {
        let mut chosen = Vec::new();
        for (check, extension) in column.boxes.iter().zip(&ui.extensions) {
            if ticked(check)? {
                chosen.push(*extension);
            }
        }
        Ok(chosen)
    };
    Ok(Picked {
        thumbnails: pick(&ui.thumbnails)?,
        opening: pick(&ui.opening)?,
        classic_menu: ticked(&ui.classic)?,
        new_menu: ui.new_menu.as_ref().map(ticked).transpose()?.unwrap_or(false),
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

fn offer(found: std::result::Result<Option<String>, String>) -> Result<()> {
    let current = with_ui(|ui| {
        set_working(ui, false)?;
        ui.offered = found.clone().ok().flatten();
        Ok(ui.version)
    })?;
    match found {
        Ok(Some(version)) => {
            let question = dialog(&available_title(&version), &available_text(current, &version), Some("Update"), "Cancel")?;
            question
                .Closed(|_, closed| {
                    if closed.ok().is_ok_and(|closed| closed.Result().is_ok_and(|result| result == ContentDialogResult::Primary)) {
                        fail_on_error(begin(Work::Install));
                    }
                })?
                .into_token();
            question.ShowAsync()?;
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

fn installed_update(installed: std::result::Result<(), String>) -> Result<()> {
    match installed {
        Ok(()) => {
            let version = with_ui(|ui| Ok(ui.offered.take().expect("an update was offered before it was installed")))?;
            report(Ok(Done { title: UPDATED.into(), text: updated_text(&version) }))
        }
        Err(error) => {
            with_ui(|ui| set_working(ui, false))?;
            dialog(UPDATE_FAILED, &error, None, "OK")?.ShowAsync()?;
            Ok(())
        }
    }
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

fn report(outcome: Outcome) -> Result<()> {
    with_ui(|ui| {
        ui.working = false;
        ui.busy.SetIsActive(false)?;
        Ok(())
    })?;
    let (title, text) = match &outcome {
        Ok(done) => (done.title.as_str(), done.text.as_str()),
        Err(text) => ("Setup failed", text.as_str()),
    };
    let message = dialog(title, text, None, "OK")?;
    message.Closed(|_, _| fail_on_error(close()))?.into_token();
    message.ShowAsync()?;
    Ok(())
}

fn fit() -> Result<()> {
    let (window, root, body, footer) = with_ui(|ui| Ok((ui.window.clone(), ui.root.clone(), ui.body.clone(), ui.footer.clone())))?;
    let scale = root.cast::<UIElement>()?.XamlRoot()?.RasterizationScale()?;
    let unlimited = Size { width: f32::INFINITY, height: f32::INFINITY };
    let mut wanted = Size { width: 0.0, height: 0.0 };
    for part in [body.cast::<UIElement>()?, footer.cast::<UIElement>()?] {
        part.Measure(unlimited)?;
        let size = part.DesiredSize()?;
        wanted.width = wanted.width.max(size.width);
        wanted.height += size.height;
    }
    let app_window = window.cast::<IWindow2>()?.AppWindow()?;
    let area = with_ui(|ui| Ok(ui.area))?;
    let frame = app_window.Size()?;
    let resizable: IAppWindow2 = app_window.cast()?;
    let client = resizable.ClientSize()?;
    let (extra_width, extra_height) = (frame.width - client.width, frame.height - client.height);
    let width = ((wanted.width as f64 * scale).ceil() as i32).min(area.width - extra_width);
    let height = ((wanted.height as f64 * scale).ceil() as i32).min(area.height * 9 / 10 - extra_height);
    resizable.ResizeClient(SizeInt32 { width, height })?;
    let frame = app_window.Size()?;
    app_window.Move(PointInt32 { x: area.x + (area.width - frame.width) / 2, y: area.y + (area.height - frame.height) / 2 })?;
    let frames = AtomicU32::new(0);
    let revoker = CompositionTarget::Rendering(move |_, _| {
        if frames.fetch_add(1, Ordering::Relaxed) == 1 {
            RENDERING.take();
            fail_on_error(show(&window));
        }
    })?;
    RENDERING.set(Some(revoker));
    Ok(())
}

fn show(window: &Window) -> Result<()> {
    hide(window, false)?;
    with_ui(|ui| ui.apply.cast::<UIElement>()?.Focus(FocusState::Programmatic).map(|_| ()))
}

fn handle(window: &Window) -> Result<HWND> {
    let mut handle = HWND::default();
    unsafe { window.cast::<IWindowNative>()?.window_handle(&mut handle).ok()? };
    Ok(handle)
}

fn hide(window: &Window, hidden: bool) -> Result<()> {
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
