use crate::handlers::{APP_THUMBNAIL, class_id};
use crate::install::*;
use anyhow::Result;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

const OLD_THUMBNAIL_SLOT: &str = "{BB2E617C-0920-11D1-9A0B-00C04FC2D6C1}";
const ATTEMPTS: usize = 3;
const ATTEMPTS_WITHIN: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub struct Attempts(HashMap<String, Vec<Instant>>);

impl Attempts {
    fn allow(&mut self, slot: &str, now: Instant) -> bool {
        let made = self.0.entry(slot.to_ascii_lowercase()).or_default();
        if made.len() < ATTEMPTS {
            made.retain(|at| now.duration_since(*at) < ATTEMPTS_WITHIN);
            made.push(now);
            return true;
        }
        false
    }
}

pub enum Drawer {
    Ours(u64),
    Theirs(String),
}

fn moved(place: &Place) -> String {
    format!("{}\\Moved", place.own())
}

fn cleared(place: &Place) -> String {
    format!("{}\\Cleared", place.own())
}

fn taken(place: &Place) -> String {
    format!("{}\\Taken", place.own())
}

fn slot_of(class: &str, slot: &str) -> String {
    format!("{class}\\ShellEx\\{slot}")
}

fn handler(place: &Place, slot: &str) -> Result<Option<String>> {
    Ok(place.class_text(slot)?.filter(|handler| !handler.is_empty()))
}

fn handler_before(place: &Place, slot: &str) -> Result<Option<String>> {
    match read_text(&place.own(), &place.classes(slot))? {
        Some(handler) => Ok(Some(handler)),
        None => place.shared_text(slot),
    }
}

pub fn drawer(place: &Place, extension: &str) -> Result<Option<Drawer>> {
    if let Some(handler) = place.ticked_handler(extension)? {
        return Ok(Some(Drawer::Ours(handler)));
    }
    let own = format!(".{extension}");
    let mut classes = vec![own.clone(), format!("SystemFileAssociations\\{own}")];
    classes.extend(place.class_value(&own, "PerceivedType")?.map(|kind| format!("SystemFileAssociations\\{kind}")));
    classes.splice(0..0, place.opening_app(extension)?);
    for slot in [THUMBNAIL_SLOT, OLD_THUMBNAIL_SLOT] {
        for class in &classes {
            let slot = slot_of(class, slot);
            let mut class = handler(place, &slot)?;
            if class.as_deref().is_some_and(is_ours) {
                class = handler_before(place, &slot)?;
            }
            if let Some(class) = class.filter(|class| !class.is_empty() && !is_ours(class)) {
                return Ok(Some(Drawer::Theirs(class)));
            }
        }
    }
    Ok(None)
}

fn give_previews_to_the_rest(place: &Place, ticked: &[&str], allow: &mut dyn FnMut(&str) -> bool) -> Result<usize> {
    let apps = texts(&cleared(place))?;
    if !apps.iter().any(|(slot, _)| slot.ends_with(PREVIEW_SLOT)) {
        return Ok(0);
    }
    let mut given = BTreeMap::new();
    for extension in place.known_extensions()?.into_iter().filter(|extension| !ticked.contains(&extension.as_str())) {
        let Some(app) = place.opening_app(&extension)? else { continue };
        let from = slot_of(&app, PREVIEW_SLOT);
        if apps.iter().any(|(cleared, _)| cleared.eq_ignore_ascii_case(&from))
            && let Some(handler) = handler_before(place, &from)?
        {
            given.insert(slot_of(&format!(".{extension}"), PREVIEW_SLOT), handler);
        }
    }
    let mut changed = 0;
    for (slot, before) in texts(&moved(place))? {
        if given.get(&slot) != Some(&before) {
            release(place, &place.classes(&slot), |class| class == before, true)?;
            remove_value(&moved(place), &slot)?;
            changed += 1;
        }
    }
    for (slot, wanted) in given {
        if handler(place, &slot)?.as_ref() != Some(&wanted) && allow(&slot) {
            write_text(&moved(place), &slot, &wanted)?;
            take(place, &place.classes(&slot), &wanted, |class| class == wanted)?;
            changed += 1;
        }
    }
    Ok(changed)
}

pub fn restore_apps(place: &Place) -> Result<()> {
    for (slot, _) in texts(&cleared(place))? {
        release(place, &place.classes(&slot), |class| class.is_empty() || is_ours(class), true)?;
    }
    for (slot, given) in texts(&moved(place))? {
        release(place, &place.classes(&slot), |class| class == given, true)?;
    }
    remove_tree(&cleared(place))?;
    remove_tree(&moved(place))
}

pub fn forget(place: &Place, extension: &str) -> Result<()> {
    remove_value(&taken(place), extension)
}

pub fn hold(place: &Place, choices: &Choices, build: u64, mut watching: Option<&mut Attempts>) -> Result<usize> {
    let watched = watching.is_some();
    let mut allow = |slot: &str| watching.as_mut().is_none_or(|attempts| attempts.allow(slot, Instant::now()));
    let mut changed = 0;
    for (extension, slot, class) in place.wanted(choices, build) {
        let key = place.slot(extension, slot);
        let app = place.opening_app(extension)?.map(|app| slot_of(&app, slot));
        let draws = slot == THUMBNAIL_SLOT;
        let mut lost = draws && read_text(&taken(place), extension)?.is_some();
        let now = read_text(&key, "")?.filter(|now| !now.is_empty());
        if now.as_ref() != Some(&class) {
            if draws && app.is_some() && (watched || lost) && now.is_some_and(|now| !is_ours(&now)) {
                if !lost {
                    write_text(&taken(place), extension, "")?;
                    lost = true;
                    changed += 1;
                }
            } else if allow(&key) {
                take(place, &key, &class, is_ours)?;
                changed += 1;
            }
        }
        let Some(app) = app else { continue };
        let ours = if draws { braced(&class_id(APP_THUMBNAIL, build)) } else { String::new() };
        let now = handler(place, &app)?;
        if (now.is_some() || lost) && now.as_ref() != Some(&ours) && allow(&app) {
            write_text(&cleared(place), &app, "")?;
            take(place, &place.classes(&app), &ours, |class| class.is_empty() || is_ours(class))?;
            changed += 1;
        }
    }
    Ok(changed + give_previews_to_the_rest(place, &choices.thumbnails, &mut allow)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::{Sandbox, everything, with_values};

    const APP: &str = "Other.App";
    const APPS_OWN: &str = "{F0000000-0000-0000-0000-000000000001}";
    const OTHER: &str = "{F0000000-0000-0000-0000-000000000002}";

    fn an_app_with_handlers(sandbox: &Sandbox) {
        let place = &sandbox.place;
        for slot in [THUMBNAIL_SLOT, PREVIEW_SLOT] {
            sandbox.write_shared(&slot_of(APP, slot), APPS_OWN);
        }
        for extension in [".project", ".both", ".mine"] {
            sandbox.write_shared(extension, APP);
        }
        sandbox.write_shared(&slot_of(".both", THUMBNAIL_SLOT), OTHER);
        write_text(&place.classes(&slot_of(".mine", THUMBNAIL_SLOT)), "", OTHER).unwrap();
        sandbox.write_shared(".else", "Something.Else");
        for extension in ["png", "dds"] {
            write_text(&place.user_choice(extension), "ProgId", APP).unwrap();
        }
    }

    fn drawn_by(place: &Place, extension: &str, slot: &str) -> Option<String> {
        let app = place.opening_app(extension).unwrap();
        let from_app = app.and_then(|app| handler(place, &slot_of(&app, slot)).unwrap());
        if slot == THUMBNAIL_SLOT && from_app.as_deref().is_some_and(is_ours) {
            return drawer(place, extension).unwrap().map(|drawer| match drawer {
                Drawer::Ours(handler) => braced(&class_id(handler, 0)),
                Drawer::Theirs(class) => class,
            });
        }
        from_app.or_else(|| handler(place, &slot_of(&format!(".{extension}"), slot)).unwrap())
    }

    fn thumbnail_by(place: &Place, extension: &str) -> Option<String> {
        drawn_by(place, extension, THUMBNAIL_SLOT)
    }

    #[test]
    fn an_app_keeps_drawing_every_type_that_is_not_ticked() {
        let sandbox = Sandbox::new("claimapp");
        let (from, place) = (&sandbox.from, &sandbox.place);
        an_app_with_handlers(&sandbox);
        let others = ["project", "both", "mine", "dds", "else"];
        let drawn = |slot: &str| others.map(|extension| drawn_by(place, extension, slot));
        let originally = [drawn(THUMBNAIL_SLOT), drawn(PREVIEW_SLOT)];
        assert_eq!(originally[0][..4], [const { Some(APPS_OWN) }; 4].map(|handler| handler.map(String::from)));
        assert_eq!(thumbnail_by(place, "png").as_deref(), Some(APPS_OWN));
        let before = sandbox.snapshot();

        for _ in 0..2 {
            install(from, place, &everything()).unwrap();
            for slot in [THUMBNAIL_SLOT, PREVIEW_SLOT] {
                assert!(is_ours(&drawn_by(place, "png", slot).unwrap()));
            }
            assert_eq!([drawn(THUMBNAIL_SLOT), drawn(PREVIEW_SLOT)], originally);
            assert_eq!(place.opening_app("png").unwrap().as_deref(), Some(APP), "the app stopped opening the file");
            assert_eq!(hold_current(place, &mut Attempts::default()).unwrap(), Some(0));
        }

        let mut without = everything();
        without.thumbnails.retain(|extension| *extension != "png");
        install(from, place, &without).unwrap();
        assert_eq!(thumbnail_by(place, "png").as_deref(), Some(APPS_OWN));
        install(from, place, &everything()).unwrap();
        uninstall(place).unwrap();
        assert_eq!(with_values(&sandbox.snapshot()), with_values(&before));
    }

    #[test]
    fn an_entry_is_left_alone_after_three_attempts_in_five_minutes() {
        let start = Instant::now();
        let minutes = |minutes: u64| start + Duration::from_secs(minutes * 60);
        let mut attempts = Attempts::default();
        assert_eq!([0, 1, 2, 3, 90].map(|at| attempts.allow("png", minutes(at))), [true, true, true, false, false]);
        assert!(attempts.allow("bmp", minutes(3)), "giving up on one entry gave up on another");
        assert!((0..10).all(|time| attempts.allow("gif", minutes(time * 4))), "changes that are far apart are not a fight");
    }

    #[test]
    fn a_type_follows_the_app_that_opens_it() {
        let sandbox = Sandbox::new("claimfollow");
        let (from, place) = (&sandbox.from, &sandbox.place);
        an_app_with_handlers(&sandbox);
        install(from, place, &everything()).unwrap();
        assert_eq!(thumbnail_by(place, "else"), None);
        write_text(&place.user_choice("else"), "ProgId", APP).unwrap();
        write_text(&place.user_choice("dds"), "ProgId", "Something.Else").unwrap();
        hold_current(place, &mut Attempts::default()).unwrap();
        assert_eq!(thumbnail_by(place, "else").as_deref(), Some(APPS_OWN));
        assert_eq!(thumbnail_by(place, "dds"), None);
        assert_eq!(thumbnail_by(place, "project").as_deref(), Some(APPS_OWN));
        uninstall(place).unwrap();
    }

    #[test]
    fn an_app_registered_for_the_user_gets_its_own_entry_back() {
        let sandbox = Sandbox::new("claimuser");
        let (from, place) = (&sandbox.from, &sandbox.place);
        an_app_with_handlers(&sandbox);
        let key = place.classes(&slot_of(APP, THUMBNAIL_SLOT));
        write_text(&key, "", OTHER).unwrap();
        install(from, place, &everything()).unwrap();
        assert!(is_ours(&thumbnail_by(place, "png").unwrap()));
        assert_eq!(thumbnail_by(place, "project").as_deref(), Some(OTHER));
        uninstall(place).unwrap();
        assert_eq!(read_text(&key, "").unwrap().as_deref(), Some(OTHER));
    }

    #[test]
    fn a_taken_type_is_drawn_through_the_app_that_opens_it() {
        let sandbox = Sandbox::new("claimfirst");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let mut choices = everything();
        choices.thumbnails.retain(|extension| *extension != "gif");
        sandbox.write_shared("Plain.App\\shell\\open\\command", "plain.exe");
        for extension in ["png", "bmp", "photo"] {
            write_text(&place.user_choice(extension), "ProgId", "Plain.App").unwrap();
        }
        sandbox.write_shared(&slot_of("SystemFileAssociations\\Image", THUMBNAIL_SLOT), APPS_OWN);
        write_text(&place.classes(".photo"), "PerceivedType", "Image").unwrap();
        let before = sandbox.snapshot();
        let app = slot_of("Plain.App", THUMBNAIL_SLOT);
        install(from, place, &choices).unwrap();
        assert_eq!(handler(place, &app).unwrap(), None, "an app was changed before any type was taken");

        let mut attempts = Attempts::default();
        for extension in ["png", "gif"] {
            write_text(&place.slot(extension, THUMBNAIL_SLOT), "", OTHER).unwrap();
        }
        assert!(hold_current(place, &mut attempts).unwrap() > Some(0));
        for _ in 0..10 {
            assert_eq!(hold_current(place, &mut attempts).unwrap(), Some(0), "it is fighting over the type");
        }
        let check = || {
            assert_eq!(read_text(&place.slot("png", THUMBNAIL_SLOT), "").unwrap().as_deref(), Some(OTHER));
            assert!(is_ours(&thumbnail_by(place, "png").unwrap()) && is_ours(&thumbnail_by(place, "bmp").unwrap()));
            assert_eq!(thumbnail_by(place, "photo").as_deref(), Some(APPS_OWN), "a type that is not ticked lost its thumbnails");
            assert_eq!(thumbnail_by(place, "gif").as_deref(), Some(OTHER), "a type that is not ticked was taken");
        };
        check();
        assert_eq!(current(place).unwrap(), Some(choices.clone()));
        install(from, place, &choices).unwrap();
        check();

        choices.thumbnails.retain(|extension| *extension != "png");
        install(from, place, &choices).unwrap();
        assert_eq!(handler(place, &app).unwrap(), None);
        assert_eq!(thumbnail_by(place, "png").as_deref(), Some(OTHER));
        for extension in ["png", "gif"] {
            remove_tree(&place.slot(extension, THUMBNAIL_SLOT)).unwrap();
        }
        uninstall(place).unwrap();
        assert_eq!(with_values(&sandbox.snapshot()), with_values(&before));
    }

    #[test]
    fn a_taken_type_that_no_app_opens_is_taken_back() {
        let sandbox = Sandbox::new("claimback");
        let (from, place) = (&sandbox.from, &sandbox.place);
        install(from, place, &everything()).unwrap();
        write_text(&place.slot("png", THUMBNAIL_SLOT), "", OTHER).unwrap();
        assert_eq!(hold_current(place, &mut Attempts::default()).unwrap(), Some(1));
        assert!(is_ours(&thumbnail_by(place, "png").unwrap()));
        uninstall(place).unwrap();
        assert_eq!(thumbnail_by(place, "png").as_deref(), Some(OTHER));
    }

    #[test]
    fn a_type_goes_to_the_handler_windows_would_pick() {
        let sandbox = Sandbox::new("claimorder");
        let place = &sandbox.place;
        write_text(&place.user_choice("doc"), "ProgId", "Doc.App").unwrap();
        write_text(&place.classes(".doc"), "PerceivedType", "document").unwrap();
        let class = |number: usize| format!("{{F0000000-0000-0000-0000-0000000001{number:02}}}");
        let places = [("SystemFileAssociations\\document", OLD_THUMBNAIL_SLOT), ("Doc.App", OLD_THUMBNAIL_SLOT), ("SystemFileAssociations\\document", THUMBNAIL_SLOT), ("SystemFileAssociations\\.doc", THUMBNAIL_SLOT), (".doc", THUMBNAIL_SLOT), ("Doc.App", THUMBNAIL_SLOT)];
        assert!(drawer(place, "doc").unwrap().is_none());
        for (number, (key, slot)) in places.into_iter().enumerate() {
            sandbox.write_shared(&slot_of(key, slot), &class(number));
            let Some(Drawer::Theirs(found)) = drawer(place, "doc").unwrap() else { panic!("{key} was not found") };
            assert_eq!(found, class(number), "{key}");
        }
    }
}
