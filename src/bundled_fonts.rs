//! The free programming fonts Bayan carries, so the font list is the same on
//! every PC and the default never depends on what is installed.
//!
//! They are bytes in the program file. A family joins the font database only
//! when it is the one in use ([`load`]): the others cost neither a parse at
//! startup nor memory, and cannot be picked as a fallback for a character
//! the chosen font lacks. Licences: `fonts/LICENSES-terminal-fonts.txt`.

use cosmic_text::fontdb::{Database, Source};

pub struct Family {
    pub name: &'static str,
    faces: &'static [&'static [u8]],
}

impl Family {
    pub fn regular(&self) -> &'static [u8] {
        self.faces[0]
    }
}

macro_rules! family {
    ($name:literal: $($file:literal),+) => {
        Family {
            name: $name,
            faces: &[$(include_bytes!(concat!("../fonts/terminal/", $file))),+],
        }
    };
}

/// The font of anyone who has not chosen one: the most installed free
/// programming font in both large counts found on 2026-12-30.
pub const DEFAULT: &str = "JetBrains Mono";

/// The Arabic of a terminal font that has none. Monospaced, and the Arabic
/// Bayan showed while Cascadia was the default.
pub const ARABIC: &str = "Cascadia Mono";

/// In the order the font list shows them.
pub static FAMILIES: &[Family] = &[
    family!("JetBrains Mono": "JetBrainsMono-Regular.ttf", "JetBrainsMono-Bold.ttf",
        "JetBrainsMono-Italic.ttf", "JetBrainsMono-BoldItalic.ttf"),
    family!("Fira Code": "FiraCode-Regular.ttf", "FiraCode-Bold.ttf"),
    family!("Cascadia Code": "CascadiaCode-Regular.ttf", "CascadiaCode-Bold.ttf",
        "CascadiaCode-Italic.ttf", "CascadiaCode-BoldItalic.ttf"),
    family!("Cascadia Mono": "CascadiaMono-Regular.ttf", "CascadiaMono-Bold.ttf",
        "CascadiaMono-Italic.ttf", "CascadiaMono-BoldItalic.ttf"),
    family!("Hack": "Hack-Regular.ttf", "Hack-Bold.ttf", "Hack-Italic.ttf",
        "Hack-BoldItalic.ttf"),
    family!("Source Code Pro": "SourceCodePro-Regular.ttf", "SourceCodePro-Bold.ttf",
        "SourceCodePro-Italic.ttf", "SourceCodePro-BoldItalic.ttf"),
    family!("Maple Mono": "MapleMono-Regular.ttf", "MapleMono-Bold.ttf",
        "MapleMono-Italic.ttf", "MapleMono-BoldItalic.ttf"),
    family!("Iosevka Term": "IosevkaTerm-Regular.ttf", "IosevkaTerm-Bold.ttf",
        "IosevkaTerm-Italic.ttf", "IosevkaTerm-BoldItalic.ttf"),
    family!("IBM Plex Mono": "IBMPlexMono-Regular.ttf", "IBMPlexMono-Bold.ttf",
        "IBMPlexMono-Italic.ttf", "IBMPlexMono-BoldItalic.ttf"),
    family!("0xProto": "0xProto-Regular.ttf", "0xProto-Bold.ttf", "0xProto-Italic.ttf"),
    family!("Geist Mono": "GeistMono-Regular.ttf", "GeistMono-Bold.ttf",
        "GeistMono-Italic.ttf", "GeistMono-BoldItalic.ttf"),
    family!("Roboto Mono": "RobotoMono-Regular.ttf", "RobotoMono-Bold.ttf",
        "RobotoMono-Italic.ttf", "RobotoMono-BoldItalic.ttf"),
    family!("Ubuntu Mono": "UbuntuMono-Regular.ttf", "UbuntuMono-Bold.ttf",
        "UbuntuMono-Italic.ttf", "UbuntuMono-BoldItalic.ttf"),
    family!("Inconsolata": "Inconsolata-Regular.ttf", "Inconsolata-Bold.ttf"),
    family!("Victor Mono": "VictorMono-Regular.ttf", "VictorMono-Bold.ttf",
        "VictorMono-Italic.ttf", "VictorMono-BoldItalic.ttf"),
    family!("Monaspace Neon": "MonaspaceNeon-Regular.otf", "MonaspaceNeon-Bold.otf",
        "MonaspaceNeon-Italic.otf", "MonaspaceNeon-BoldItalic.otf"),
    family!("DejaVu Sans Mono": "DejaVuSansMono-Regular.ttf", "DejaVuSansMono-Bold.ttf",
        "DejaVuSansMono-Italic.ttf", "DejaVuSansMono-BoldItalic.ttf"),
];

pub fn installed(db: &Database, name: &str) -> bool {
    db.faces()
        .any(|f| f.families.iter().any(|(n, _)| n == name))
}

/// Make `name` usable: true when it is in the database already (the user's
/// own copy wins, it may have more weights) or was added from the program.
pub fn load(db: &mut Database, name: &str) -> bool {
    if installed(db, name) {
        return true;
    }
    let Some(family) = FAMILIES.iter().find(|f| f.name == name) else {
        return false;
    };
    for &face in family.faces {
        db.load_font_source(Source::Binary(std::sync::Arc::new(face)));
    }
    installed(db, name)
}

/// Drop the installed copy of `name` for this run and use the bundled one.
/// For an installed copy too old to do the job: Cascadia Mono had no Arabic
/// in its first years, and the hosted Windows runner acts as if it has one.
pub fn replace(db: &mut Database, name: &str) {
    let old: Vec<_> = db
        .faces()
        .filter(|f| f.families.iter().any(|(n, _)| n == name))
        .map(|f| f.id)
        .collect();
    for id in old {
        db.remove_face(id);
    }
    load(db, name);
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic_text::fontdb::{Style, Weight};
    use cosmic_text::skrifa::{instance::Size, FontRef, MetadataProvider};

    #[test]
    fn every_family_loads_under_the_name_the_list_shows() {
        for family in FAMILIES {
            let mut db = Database::new();
            assert!(load(&mut db, family.name), "{}", family.name);
            assert_eq!(db.faces().count(), family.faces.len());
            for face in db.faces() {
                assert!(
                    face.families.iter().any(|(n, _)| n == family.name),
                    "{} holds a face of {:?}",
                    family.name,
                    face.families
                );
            }
            let has = |weight, style| db.faces().any(|f| f.weight == weight && f.style == style);
            assert!(has(Weight::NORMAL, Style::Normal), "{}", family.name);
            assert!(has(Weight::BOLD, Style::Normal), "{}", family.name);
            assert!(load(&mut db, family.name));
            assert_eq!(db.faces().count(), family.faces.len(), "loaded twice");
        }
    }

    /// The grid needs one advance for every letter, in bold and italic too.
    #[test]
    fn every_face_is_monospaced_and_draws_ascii() {
        for family in FAMILIES {
            let mut width = None;
            for face in family.faces {
                let font = FontRef::new(face).unwrap();
                let metrics = font.glyph_metrics(
                    Size::new(1000.0),
                    cosmic_text::skrifa::instance::LocationRef::default(),
                );
                for c in ' '..='~' {
                    let glyph = font.charmap().map(c);
                    let glyph = glyph.unwrap_or_else(|| panic!("{} lacks {c:?}", family.name));
                    let advance = metrics.advance_width(glyph).unwrap().round();
                    assert_eq!(
                        *width.get_or_insert(advance),
                        advance,
                        "{} {c:?}",
                        family.name
                    );
                }
            }
        }
    }

    #[test]
    fn an_unknown_name_adds_nothing() {
        let mut db = Database::new();
        assert!(!load(&mut db, "Consolas"));
        assert_eq!(db.faces().count(), 0);
    }

    #[test]
    fn the_default_and_the_arabic_are_carried() {
        for name in [DEFAULT, ARABIC] {
            assert!(FAMILIES.iter().any(|f| f.name == name));
        }
    }
}
