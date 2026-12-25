use crate::bindings::*;
use crate::message::{Message, Popup, show};
use crate::setup::{add, available_text, available_title, columns, edges, element, fail_on_error, label, place, resource, rows};
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Arc;
use windows::Win32::Foundation::HWND;
use windows_collections::IVector;
use windows_core::{Interface, Result};

pub const UPDATE_TEXT: &str = "Update";
pub const CANCEL_TEXT: &str = "Cancel";

#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub version: String,
    pub date: String,
    pub intro: Option<String>,
    pub sections: Vec<(String, Vec<String>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Available {
    pub version: String,
    pub changes: std::result::Result<Vec<Version>, String>,
}

pub fn version_title(version: &str) -> String {
    format!("Version {version}")
}

pub fn unknown_changes_text(error: &str) -> String {
    format!("The list of changes could not be loaded: {error}")
}

fn prose(text: &str) -> Result<TextBlock> {
    let block = label("", None)?;
    block.SetTextWrapping(TextWrapping::Wrap)?;
    element(&block)?.SetVerticalAlignment(VerticalAlignment::Top)?;
    let inlines: IVector<Inline> = block.Inlines()?.cast()?;
    for (index, piece) in text.split('`').enumerate().filter(|(_, piece)| !piece.is_empty()) {
        let run = Run::new()?;
        run.SetText(piece)?;
        if index % 2 == 1 {
            run.cast::<TextElement>()?.SetFontFamily(&FontFamily::CreateInstanceWithName("Consolas")?)?;
        }
        inlines.Append(&run.cast::<Inline>()?)?;
    }
    Ok(block)
}

fn bullets(items: &[String]) -> Result<Grid> {
    let grid = Grid::new()?;
    grid.SetColumnSpacing(8.0)?;
    grid.SetRowSpacing(4.0)?;
    columns(&grid, 2, Some(1))?;
    rows(&grid, items.len(), None)?;
    for (row, item) in items.iter().enumerate() {
        let dot = label("\u{2022}", None)?;
        element(&dot)?.SetVerticalAlignment(VerticalAlignment::Top)?;
        place(&grid, &dot, row as i32, 0)?;
        place(&grid, &prose(item)?, row as i32, 1)?;
    }
    Ok(grid)
}

fn card(version: &Version) -> Result<Border> {
    let header = Grid::new()?;
    columns(&header, 2, Some(0))?;
    place(&header, &label(&version_title(&version.version), Some("BodyLargeStrongTextBlockStyle"))?, 0, 0)?;
    let date = label(&version.date, Some("CaptionTextBlockStyle"))?;
    date.SetForeground(&resource::<Brush>("TextFillColorSecondaryBrush")?)?;
    place(&header, &date, 0, 1)?;

    let body = StackPanel::new()?;
    body.SetSpacing(8.0)?;
    add(&body, &header)?;
    if let Some(intro) = &version.intro {
        add(&body, &prose(intro)?)?;
    }
    for (heading, items) in &version.sections {
        add(&body, &label(heading, Some("BodyStrongTextBlockStyle"))?)?;
        add(&body, &bullets(items)?)?;
    }

    let card = Border::new()?;
    card.SetBackground(&resource::<Brush>("CardBackgroundFillColorDefaultBrush")?)?;
    card.SetBorderBrush(&resource::<Brush>("CardStrokeColorDefaultBrush")?)?;
    card.SetBorderThickness(edges(1.0, 1.0, 1.0, 1.0))?;
    card.SetCornerRadius(CornerRadius { top_left: 4.0, top_right: 4.0, bottom_right: 4.0, bottom_left: 4.0 })?;
    card.SetPadding(edges(16.0, 12.0, 16.0, 16.0))?;
    card.SetChild(&body)?;
    Ok(card)
}

fn list(changes: &std::result::Result<Vec<Version>, String>) -> Result<StackPanel> {
    let list = StackPanel::new()?;
    list.SetSpacing(8.0)?;
    list.SetPadding(edges(24.0, 0.0, 24.0, 24.0))?;
    match changes {
        Ok(versions) => versions.iter().try_for_each(|version| add(&list, &card(version)?))?,
        Err(error) => add(&list, &prose(&unknown_changes_text(error))?)?,
    }
    Ok(list)
}

fn message(current: &str, available: &Available) -> Message {
    Message { heading: available_title(&available.version), text: available_text(current, &available.version), primary: Some(UPDATE_TEXT.into()), close: CANCEL_TEXT.into() }
}

pub fn ask(owner: Option<*mut c_void>, icon: Option<u16>, current: &str, available: &Available) -> Result<bool> {
    show(owner, icon, || Ok((message(current, available), Some(list(&available.changes)?))))
}

struct Offer {
    popup: Popup,
    accepted: fn() -> Result<()>,
}

thread_local! {
    static OFFER: RefCell<Option<Offer>> = const { RefCell::new(None) };
}

fn later(work: impl Fn() -> Result<()> + Send + Sync + 'static) {
    fail_on_error(DispatcherQueue::GetForCurrentThread().and_then(|queue| queue.TryEnqueue(&DispatcherQueueHandler::new(move || fail_on_error(work())))).map(drop));
}

fn answer(yes: bool) -> Result<()> {
    let Some(offer) = OFFER.take() else { return Ok(()) };
    let accepted = offer.accepted;
    drop(offer);
    if yes { accepted() } else { Ok(()) }
}

// WinUI draws nothing while a message loop runs inside one of its own handlers, so setup cannot wait on ask.
pub(crate) fn offer(owner: HWND, icon: Option<u16>, current: &'static str, available: Available, accepted: fn() -> Result<()>) -> Result<()> {
    let fill = Arc::new(move || {
        OFFER.with_borrow(|offer| match offer {
            Some(offer) => offer.popup.fill(&message(current, &available), Some(&list(&available.changes)?)),
            None => Ok(()),
        })
    });
    let loaded = move || {
        let fill = fill.clone();
        later(move || fill());
    };
    let popup = Popup::open(Some(owner), icon, loaded, |yes| later(move || answer(yes)))?;
    OFFER.set(Some(Offer { popup, accepted }));
    Ok(())
}
