//! The interface's colours and measures, in one place.
//!
//! Every colour comes from the terminal's own background, text and green, so
//! the window belongs to whatever theme is on, light or dark, and there is one
//! accent. Under High Contrast they are the system's colours unchanged.

use crate::a11y::{ensure_contrast, ChromeColors};

pub(crate) type Rgb = (u8, u8, u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Skin {
    /// The window around the terminal: tab bar, side panel, margins.
    pub frame: Rgb,
    /// What the terminal is drawn on, and a field to type in.
    pub sheet: Rgb,
    /// Menus, cards and dialogs.
    pub card: Rgb,
    /// A button or a control on a card.
    pub raise: Rgb,
    /// Hairlines and the edges of cards.
    pub line: Rgb,
<<<<<<< HEAD
=======
    /// The edge of a field or a control, which has to be found on a card.
    pub edge: Rgb,
>>>>>>> next
    pub text: Rgb,
    /// Shortcuts, descriptions and whatever is not in use.
    pub dim: Rgb,
    pub accent: Rgb,
    pub on_accent: Rgb,
    /// The chosen row of a list, the tab on screen, what the pointer is on.
    pub sel: Rgb,
    pub sel_text: Rgb,
    /// What the pointer is on, outside a list.
    pub hover: Rgb,
    /// Something waits for the user.
    pub warn: Rgb,
    /// Closing, deleting, a failure.
    pub danger: Rgb,
}

/// `part` hundredths of the way from `a` to `b`.
fn mix(a: Rgb, b: Rgb, part: u16) -> Rgb {
    let one = |a: u8, b: u8| ((u16::from(a) * (100 - part) + u16::from(b) * part + 50) / 100) as u8;
    (one(a.0, b.0), one(a.1, b.1), one(a.2, b.2))
}

/// Ink that can be read on the accent.
fn ink_on(fill: Rgb) -> Rgb {
    if crate::theme::title_bar_dark_for(fill) {
        (0xff, 0xff, 0xff)
    } else {
        mix(fill, (0, 0, 0), 84)
    }
}

impl Skin {
    pub fn of(bg: Rgb, fg: Rgb, palette: &[Rgb; 16]) -> Self {
        let dark = crate::theme::title_bar_dark_for(bg);
        let (white, black) = ((0xff, 0xff, 0xff), (0, 0, 0));
        // a dark window gets lighter toward the user, a light one is white
        // paper on a grey desk
        let (frame, card) = if dark {
            (mix(bg, white, 4), mix(bg, white, 8))
        } else {
            (mix(bg, black, 6), mix(bg, white, 70))
        };
        let sel = mix(card, if dark { white } else { black }, 9);
        // the worst ground any of these is written on
        let readable = |c: Rgb, minimum: f32| {
            let c = ensure_contrast(c, sel, minimum);
            ensure_contrast(ensure_contrast(c, frame, minimum), card, minimum)
        };
        let text = readable(fg, 7.0);
        // calmer than the green programs write in: it fills whole buttons
        let accent = readable(mix(palette[2], card, if dark { 20 } else { 0 }), 4.5);
        Self {
            frame,
            sheet: bg,
            card,
            raise: mix(card, if dark { white } else { black }, 6),
            line: mix(card, if dark { white } else { black }, 11),
<<<<<<< HEAD
=======
            edge: mix(card, if dark { white } else { black }, 24),
>>>>>>> next
            text,
            dim: readable(mix(text, card, 36), 4.5),
            accent,
            on_accent: ensure_contrast(ink_on(accent), accent, 4.5),
            sel,
            sel_text: text,
            hover: mix(frame, sel, 45),
            warn: readable(palette[3], 4.5),
            danger: readable(palette[1], 4.5),
        }
    }

    /// The system's own colours, for High Contrast.
    pub fn system(c: &ChromeColors, bg: Rgb) -> Self {
        Self {
            frame: c.tab_bar,
            sheet: bg,
            card: c.card,
            raise: c.card,
            line: c.title_text,
<<<<<<< HEAD
=======
            edge: c.title_text,
>>>>>>> next
            text: c.card_text,
            dim: c.muted,
            accent: c.focus,
            on_accent: c.selection_text,
            sel: c.palette_sel,
            sel_text: c.palette_sel_text,
            hover: c.card,
            warn: ensure_contrast(c.accent, c.tab_bar, 4.6),
            danger: c.card_text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{contrast_ratio, Colors, DARK, LIGHT};

    /// Every theme in the gallery, and the two defaults.
    fn every_theme() -> Vec<Colors> {
        let mut out = vec![DARK, LIGHT];
        for t in crate::render::gallery() {
            out.push(Colors::from_parts(t.bg, t.fg, t.palette));
        }
        out
    }

    #[test]
    fn everything_written_can_be_read_in_every_theme() {
        for t in every_theme() {
            let s = Skin::of(t.bg, t.fg, &t.palette);
            for ground in [s.frame, s.card, s.sel] {
                for ink in [s.text, s.dim, s.accent, s.warn, s.danger] {
                    let ratio = contrast_ratio(ink, ground);
                    assert!(ratio >= 4.45, "{:?}: {ink:?} on {ground:?} {ratio}", t.bg);
                }
            }
            assert!(contrast_ratio(s.on_accent, s.accent) >= 4.45, "{:?}", t.bg);
        }
    }

    #[test]
    fn the_surfaces_can_be_told_apart_in_every_theme() {
        for t in every_theme() {
            let s = Skin::of(t.bg, t.fg, &t.palette);
            assert_ne!(s.frame, s.sheet, "{:?}", t.bg);
            assert_ne!(s.sel, s.card, "{:?}", t.bg);
            assert_ne!(s.line, s.card, "{:?}", t.bg);
        }
    }
}
