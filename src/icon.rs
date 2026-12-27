//! The app icon follows the interface language: ب where the language is
//! written in the Arabic script, B everywhere else. The window, the taskbar
//! button and the tray icon change with the language at once; the jump list
//! and Explorer's "Open Bayan here" follow at the next start.
//!
//! The exe file itself has one icon, ب, because a file cannot know who is
//! looking at it. A shortcut or a taskbar pin made from it shows that one.
//!
//! Frames are read from the same `.ico` files `build.rs` embeds, so there is
//! no second copy of the art to drift.

use crate::lang::Lang;

/// Which letter is drawn. The discriminant is the icon's index in the exe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Letter {
    Arabic = 0,
    Latin = 1,
}

impl Letter {
    /// From the script the language writes its own name in, so Persian and
    /// Urdu get ب and Hebrew, also right to left, does not.
    pub fn of(lang: Lang) -> Self {
        if lang.native_name().chars().any(crate::render::is_arabic) {
            Letter::Arabic
        } else {
            Letter::Latin
        }
    }

    /// The index `path,index` icon locations name it by.
    pub fn index(self) -> u8 {
        self as u8
    }

    fn ico(self) -> &'static [u8] {
        match self {
            Letter::Arabic => include_bytes!("../assets/bayan.ico"),
            Letter::Latin => include_bytes!("../assets/bayan-latin.ico"),
        }
    }

    /// The PNG frame to show at `px` pixels: the smallest that is at least
    /// that big, else the largest.
    fn png(self, px: u32) -> Option<&'static [u8]> {
        let ico = self.ico();
        let count = u16::from_le_bytes([*ico.get(4)?, *ico.get(5)?]) as usize;
        let (entries, _) = ico.get(6..)?.as_chunks::<16>();
        let frames = entries.iter().take(count).map(|entry| {
            // a stored width of 0 means 256
            let width = if entry[0] == 0 { 256 } else { entry[0] as u32 };
            let at = |i: usize| {
                u32::from_le_bytes([entry[i], entry[i + 1], entry[i + 2], entry[i + 3]]) as usize
            };
            (width, at(8), at(12))
        });
        let (_, len, start) = frames.min_by_key(|&(width, ..)| {
            if width >= px {
                (0, width)
            } else {
                (1, u32::MAX - width)
            }
        })?;
        ico.get(start..start.checked_add(len)?)
    }

    /// The frame for `px` as a winit icon.
    pub fn window_icon(self, px: u32) -> Option<winit::window::Icon> {
        let image = image::load_from_memory_with_format(self.png(px)?, image::ImageFormat::Png)
            .ok()?
            .into_rgba8();
        let (w, h) = image.dimensions();
        winit::window::Icon::from_rgba(image.into_raw(), w, h).ok()
    }

    /// The frame for `px` as an icon handle. The caller destroys it.
    #[cfg(windows)]
    pub fn hicon(self, px: u32) -> Option<windows_sys::Win32::UI::WindowsAndMessaging::HICON> {
        use windows_sys::Win32::UI::WindowsAndMessaging::CreateIconFromResourceEx;
        let png = self.png(px)?;
        // SAFETY: `png` is a whole icon image of the given length, only read
        // during the call. 0x00030000 is the one icon version Windows takes.
        let icon = unsafe {
            CreateIconFromResourceEx(
                png.as_ptr(),
                png.len() as u32,
                1,
                0x0003_0000,
                px as i32,
                px as i32,
                0,
            )
        };
        (!icon.is_null()).then_some(icon)
    }
}

/// Pixel sizes Windows wants: (title bar and tray, taskbar and Alt-Tab).
#[cfg(windows)]
pub fn sizes() -> (u32, u32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXICON, SM_CXSMICON};
    // SAFETY: takes an index and returns a number.
    let (small, big) = unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CXICON)) };
    (small.max(16) as u32, big.max(32) as u32)
}

#[cfg(not(windows))]
pub fn sizes() -> (u32, u32) {
    (16, 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_letter_follows_the_script_of_the_language() {
        for (id, letter) in [
            ("ar", Letter::Arabic),
            ("fa", Letter::Arabic),
            ("ur", Letter::Arabic),
            ("ug", Letter::Arabic),
            ("pa-Arab-PK", Letter::Arabic),
            ("en", Letter::Latin),
            ("ru", Letter::Latin),
            ("ja", Letter::Latin),
            ("he", Letter::Latin),
            ("pa-IN", Letter::Latin),
        ] {
            assert_eq!(Letter::of(Lang::from_tag(id).unwrap()), letter, "{id}");
        }
    }

    #[test]
    fn both_icons_have_a_frame_for_every_size_windows_asks_for() {
        for letter in [Letter::Arabic, Letter::Latin] {
            // small and large icons from 100% to 400% scaling, and beyond
            for (px, frame) in [
                (16, 16),
                (20, 24),
                (24, 24),
                (32, 32),
                (36, 48),
                (48, 48),
                (64, 64),
                (128, 128),
                (256, 256),
                (400, 256),
            ] {
                let png = letter.png(px).unwrap();
                let image = image::load_from_memory(png).unwrap();
                assert_eq!((image.width(), image.height()), (frame, frame));
                assert!(letter.window_icon(px).is_some());
            }
        }
        assert_ne!(Letter::Arabic.png(16), Letter::Latin.png(16));
    }

    #[cfg(windows)]
    #[test]
    fn windows_makes_an_icon_from_each_frame() {
        use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
        for letter in [Letter::Arabic, Letter::Latin] {
            for px in [16, 24, 32, 48, 256] {
                let icon = letter.hicon(px).expect("an icon handle");
                // SAFETY: made just above and used nowhere else.
                assert_ne!(unsafe { DestroyIcon(icon) }, 0);
            }
        }
    }
}
