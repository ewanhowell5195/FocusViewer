use crate::cache;
use crate::install::{Choices, Place};
use crate::update::{self, Release};
use anyhow::Result;
use focusviewer::formats::FORMATS;
use focusviewer::image::IMAGES;
use ui::changes::{Available, PutOff};
use ui::setup::{Answer, Applied, Form, NewMenu, Picked, Row, Tab, Tasks};

pub struct Offer {
    pub installed: bool,
    pub update: bool,
    pub newer: Option<String>,
    pub new_menu: Option<bool>,
}

pub enum Outcome {
    Apply(Choices),
    Uninstall,
}

pub const SETUP: &str = "--setup";
const MINECRAFT: [&str; 4] = ["bbmodel", "json", "jem", "jpm"];

fn describe(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "glb" => "glTF model, binary",
        "gltf" => "glTF model",
        "fbx" => "Autodesk FBX model",
        "obj" => "Wavefront OBJ model",
        "mtl" => "OBJ materials",
        "stl" => "STL model, usually for 3D printing",
        "ply" => "Stanford PLY model or point cloud",
        "dae" => "COLLADA model",
        "3mf" => "3D Manufacturing Format model",
        "3ds" => "3D Studio model",
        "off" => "Object File Format model",
        "usd" => "Pixar USD scene",
        "usda" => "Pixar USD scene, text",
        "usdc" => "Pixar USD scene, binary",
        "usdz" => "Pixar USD package, used for Apple AR",
        "vox" => "MagicaVoxel model",
        "bbmodel" => "Blockbench project",
        "json" => "Minecraft Java model, blockstate or item definition, or Bedrock geometry",
        "jem" => "OptiFine entity model",
        "jpm" => "OptiFine entity part",
        "png" => "PNG image",
        "gif" => "GIF image",
        "bmp" => "Bitmap image",
        "webp" => "WebP image",
        "tga" => "Targa image",
        _ => return None,
    })
}

fn form(choices: &Choices, offer: &Offer) -> Form {
    let row = |tab, extension, opening| Row { tab, extension, description: describe(extension).unwrap_or_default(), thumbnails: choices.thumbnails.contains(&extension), opening };
    let models = FORMATS.iter().map(|format| row(if MINECRAFT.contains(&format.extension) { Tab::Minecraft } else { Tab::Models }, format.extension, Some(choices.opening.contains(&format.extension))));
    Form {
        rows: models.chain(IMAGES.map(|extension| row(Tab::Images, extension, None))).collect(),
        first_frames: choices.first_frames,
        classic_menu: choices.classic_menu,
        new_menu: offer.new_menu.map(|needs_admin| NewMenu { on: choices.new_menu, needs_admin }),
        start_menu: choices.start_menu,
        updates: choices.updates,
        installed: offer.installed,
        update: offer.update,
        newer: offer.newer.clone(),
        icon: Some(1),
        version: env!("CARGO_PKG_VERSION"),
    }
}

fn outcome(answer: Answer) -> Outcome {
    match answer {
        Answer::Apply(Picked { thumbnails, first_frames, opening, classic_menu, new_menu, start_menu, updates }) => Outcome::Apply(Choices { thumbnails, first_frames, opening, classic_menu, new_menu, start_menu, updates }),
        Answer::Uninstall => Outcome::Uninstall,
    }
}

struct Worker(Option<Release>);

impl Tasks for Worker {
    fn latest(&mut self) -> std::result::Result<Option<Available>, String> {
        self.0 = update::latest().map_err(|error| format!("{error:#}"))?;
        Ok(self.0.as_ref().map(|release| release.available.clone()))
    }

    fn install(&mut self) -> std::result::Result<(), String> {
        let release = self.0.as_ref().expect("an update was found before it was installed");
        update::install(release).map_err(|error| format!("{error:#}"))
    }

    fn put_off(&mut self, how: PutOff) -> std::result::Result<(), String> {
        let release = self.0.as_ref().expect("an update was found before it was put off");
        Place::standard().and_then(|place| update::put_off(&place, &release.available.version, how)).map_err(|error| format!("{error:#}"))
    }

    fn clear_thumbnails(&mut self) -> std::result::Result<(), String> {
        cache::clear_thumbnails().map_err(|error| format!("{error:#}"))
    }
}

pub fn ask(choices: &Choices, offer: &Offer, mut act: impl FnMut(Outcome) -> Result<Applied> + Send) -> Result<()> {
    ui::setup::run(form(choices, offer), |answer| act(outcome(answer)).map_err(|error| format!("{error:#}")), Worker(None))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Choices {
        Choices { thumbnails: vec!["glb", "obj", "stl", "jpm", "png"], first_frames: true, opening: vec!["gltf", "fbx"], classic_menu: false, new_menu: true, start_menu: true, updates: true }
    }

    #[test]
    fn every_format_has_a_description() {
        for extension in FORMATS.iter().map(|format| format.extension).chain(IMAGES) {
            assert!(describe(extension).is_some(), "{extension}");
        }
    }

    #[test]
    fn the_form_shows_every_format_with_its_choices() {
        let form = form(&some(), &Offer { installed: true, update: false, newer: Some("99.0.0".into()), new_menu: Some(true) });
        let models = FORMATS.iter().map(|format| (format.extension, Some(some().opening.contains(&format.extension))));
        let expected: Vec<(&str, Option<bool>)> = models.chain(IMAGES.map(|extension| (extension, None))).collect();
        assert_eq!(form.rows.iter().map(|row| (row.extension, row.opening)).collect::<Vec<_>>(), expected);
        for row in &form.rows {
            assert_eq!(row.description, describe(row.extension).unwrap());
            let tab = if IMAGES.contains(&row.extension) { Tab::Images } else if ["bbmodel", "json", "jem", "jpm"].contains(&row.extension) { Tab::Minecraft } else { Tab::Models };
            assert_eq!(row.tab, tab, "{}", row.extension);
            assert_eq!(row.thumbnails, some().thumbnails.contains(&row.extension), "{}", row.extension);
        }
        assert!(form.first_frames && !form.classic_menu);
        assert!(form.start_menu && form.updates);
        assert!(form.installed && !form.update);
        assert_eq!(form.newer.as_deref(), Some("99.0.0"));
        assert!(form.new_menu.is_some_and(|menu| menu.on && menu.needs_admin));
    }

    #[test]
    fn the_windows_11_box_follows_the_offer() {
        assert!(form(&some(), &Offer { installed: false, update: false, newer: None, new_menu: None }).new_menu.is_none());
        let plain = form(&Choices { new_menu: false, ..some() }, &Offer { installed: false, update: true, newer: None, new_menu: Some(false) });
        assert!(plain.new_menu.is_some_and(|menu| !menu.on && !menu.needs_admin));
        assert!(plain.update);
    }

    #[test]
    fn picked_boxes_become_the_choices() {
        let picked = Picked { thumbnails: vec!["fbx"], first_frames: true, opening: vec!["obj", "json"], classic_menu: true, new_menu: false, start_menu: true, updates: false };
        let Outcome::Apply(choices) = outcome(Answer::Apply(picked)) else { panic!("expected Apply") };
        assert_eq!(choices, Choices { thumbnails: vec!["fbx"], first_frames: true, opening: vec!["obj", "json"], classic_menu: true, new_menu: false, start_menu: true, updates: false });
        assert!(matches!(outcome(Answer::Uninstall), Outcome::Uninstall));
    }
}
