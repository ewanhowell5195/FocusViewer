use crate::install::Choices;
use crate::update::{self, Release};
use anyhow::Result;
use focusviewer::formats::FORMATS;
use ui::setup::{Answer, Done, Form, NewMenu, Picked, Row, Updates};

pub struct Offer {
    pub installed: bool,
    pub update: bool,
    pub new_menu: Option<bool>,
}

pub enum Outcome {
    Apply(Choices),
    Uninstall,
}

pub const SETUP: &str = "--setup";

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
        _ => return None,
    })
}

fn form(choices: &Choices, offer: &Offer) -> Form {
    Form {
        rows: FORMATS.iter().map(|format| Row { extension: format.extension, description: describe(format.extension).unwrap_or_default(), thumbnails: choices.thumbnails.contains(&format.extension), opening: choices.opening.contains(&format.extension) }).collect(),
        classic_menu: choices.classic_menu,
        new_menu: offer.new_menu.map(|needs_admin| NewMenu { on: choices.new_menu, needs_admin }),
        updates: choices.updates,
        installed: offer.installed,
        update: offer.update,
        icon: Some(1),
        version: env!("CARGO_PKG_VERSION"),
    }
}

fn outcome(answer: Answer) -> Outcome {
    match answer {
        Answer::Apply(Picked { thumbnails, opening, classic_menu, new_menu, updates }) => Outcome::Apply(Choices { thumbnails, opening, classic_menu, new_menu, updates }),
        Answer::Uninstall => Outcome::Uninstall,
    }
}

struct Updater(Option<Release>);

impl Updates for Updater {
    fn latest(&mut self) -> std::result::Result<Option<String>, String> {
        self.0 = update::latest().map_err(|error| format!("{error:#}"))?;
        Ok(self.0.as_ref().map(|release| release.version.clone()))
    }

    fn install(&mut self) -> std::result::Result<(), String> {
        let release = self.0.as_ref().expect("an update was found before it was installed");
        update::install(release).map_err(|error| format!("{error:#}"))
    }
}

pub fn ask(choices: &Choices, offer: &Offer, act: impl FnOnce(Outcome) -> Result<Done> + Send) -> Result<()> {
    ui::setup::run(form(choices, offer), |answer| act(outcome(answer)).map_err(|error| format!("{error:#}")), Updater(None))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Choices {
        Choices { thumbnails: vec!["glb", "obj", "stl", "jpm"], opening: vec!["gltf", "fbx"], classic_menu: false, new_menu: true, updates: true }
    }

    #[test]
    fn every_format_has_a_description() {
        for format in &FORMATS {
            assert!(describe(format.extension).is_some(), "{}", format.extension);
        }
    }

    #[test]
    fn the_form_shows_every_format_with_its_choices() {
        let form = form(&some(), &Offer { installed: true, update: false, new_menu: Some(true) });
        assert_eq!(form.rows.len(), FORMATS.len());
        for (row, format) in form.rows.iter().zip(&FORMATS) {
            assert_eq!(row.extension, format.extension);
            assert_eq!(row.description, describe(format.extension).unwrap());
            assert_eq!(row.thumbnails, some().thumbnails.contains(&format.extension), "{}", format.extension);
            assert_eq!(row.opening, some().opening.contains(&format.extension), "{}", format.extension);
        }
        assert!(!form.classic_menu);
        assert!(form.updates);
        assert!(form.installed && !form.update);
        assert!(form.new_menu.is_some_and(|menu| menu.on && menu.needs_admin));
    }

    #[test]
    fn the_windows_11_box_follows_the_offer() {
        assert!(form(&some(), &Offer { installed: false, update: false, new_menu: None }).new_menu.is_none());
        let plain = form(&Choices { new_menu: false, ..some() }, &Offer { installed: false, update: true, new_menu: Some(false) });
        assert!(plain.new_menu.is_some_and(|menu| !menu.on && !menu.needs_admin));
        assert!(plain.update);
    }

    #[test]
    fn picked_boxes_become_the_choices() {
        let picked = Picked { thumbnails: vec!["fbx"], opening: vec!["obj", "json"], classic_menu: true, new_menu: false, updates: false };
        let Outcome::Apply(choices) = outcome(Answer::Apply(picked)) else { panic!("expected Apply") };
        assert_eq!(choices, Choices { thumbnails: vec!["fbx"], opening: vec!["obj", "json"], classic_menu: true, new_menu: false, updates: false });
        assert!(matches!(outcome(Answer::Uninstall), Outcome::Uninstall));
    }
}
