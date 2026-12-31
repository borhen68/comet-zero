//! Colours and measurements. Everything else asks here.

use egui::Color32;

/// How long things take to move or fade, in seconds.
pub const MOTION: f32 = 0.16;

pub const SIDEBAR_WIDTH: f32 = 248.0;
/// The row of tabs along the top.
pub const STRIP_HEIGHT: f32 = 40.0;
pub const TOOLBAR_HEIGHT: f32 = 42.0;
pub const BOOKMARKS_HEIGHT: f32 = 32.0;
/// What the close, minimise and zoom buttons take up at the left of the top
/// row, where the system draws them inside the window.
pub const WINDOW_BUTTONS: f32 = if cfg!(target_os = "macos") { 80.0 } else { 0.0 };
pub const DRAWER_WIDTH: f32 = 384.0;
/// The gap between pages in split view, which is also what people drag.
pub const GUTTER: f32 = 8.0;
pub const ROW: f32 = 32.0;

pub struct Accent {
    pub name: &'static str,
    /// On light surfaces.
    light: Color32,
    /// On dark surfaces.
    dark: Color32,
}

const fn accent(name: &'static str, light: [u8; 3], dark: [u8; 3]) -> Accent {
    Accent {
        name,
        light: Color32::from_rgb(light[0], light[1], light[2]),
        dark: Color32::from_rgb(dark[0], dark[1], dark[2]),
    }
}

/// Colours seen in comets and the sky around them.
pub const ACCENTS: [Accent; 8] = [
    accent("Ion", [11, 122, 117], [87, 208, 196]),
    accent("Dust", [166, 92, 0], [242, 178, 84]),
    accent("Dusk", [109, 78, 184], [178, 158, 246]),
    accent("Mars", [184, 62, 40], [245, 138, 113]),
    accent("Neptune", [36, 94, 190], [124, 172, 250]),
    accent("Aurora", [46, 122, 52], [134, 210, 124]),
    accent("Nebula", [176, 48, 116], [244, 138, 190]),
    accent("Moon", [88, 96, 108], [190, 198, 208]),
];

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub accent: Color32,
    /// Behind the row of tabs.
    pub frame: Color32,
    /// Behind the tab tree.
    pub surface: Color32,
    /// The toolbar, the tab in front, and panels that float above everything.
    pub raised: Color32,
    /// The address field.
    pub field: Color32,
    /// Wells that text is typed into.
    pub sunken: Color32,
    pub hover: Color32,
    /// The chosen row.
    pub selected: Color32,
    pub line: Color32,
    pub text: Color32,
    pub quiet: Color32,
    pub warning: Color32,
    pub shadow: Color32,
}

impl Palette {
    pub fn new(dark: bool, accent: u8, private: bool) -> Self {
        let chosen = &ACCENTS[usize::from(accent) % ACCENTS.len()];
        if private {
            // Private windows look the same in both themes, and like no other window.
            let accent = Color32::from_rgb(190, 170, 250);
            return Self::from_base(true, accent, Color32::from_rgb(24, 18, 40), 0.03);
        }
        if dark {
            Self::from_base(true, chosen.dark, Color32::from_rgb(20, 25, 28), 0.05)
        } else {
            Self::from_base(false, chosen.light, Color32::from_rgb(236, 240, 241), 0.06)
        }
    }

    fn from_base(dark: bool, accent: Color32, base: Color32, tint: f32) -> Self {
        let surface = mix(base, accent, tint);
        let ink = if dark {
            Color32::from_rgb(232, 238, 240)
        } else {
            Color32::from_rgb(20, 30, 34)
        };
        let paper = if dark {
            mix(surface, Color32::WHITE, 0.045)
        } else {
            mix(surface, Color32::WHITE, 0.75)
        };
        Self {
            dark,
            accent,
            frame: if dark {
                mix(surface, Color32::BLACK, 0.34)
            } else {
                mix(surface, ink, 0.07)
            },
            surface,
            raised: paper,
            field: if dark {
                mix(paper, Color32::BLACK, 0.3)
            } else {
                mix(paper, ink, 0.055)
            },
            sunken: mix(surface, ink, if dark { 0.07 } else { 0.05 }),
            hover: mix(surface, ink, 0.07),
            selected: mix(surface, accent, if dark { 0.2 } else { 0.14 }),
            line: mix(surface, ink, if dark { 0.14 } else { 0.13 }),
            text: ink,
            quiet: mix(surface, ink, 0.76),
            warning: if dark {
                Color32::from_rgb(250, 140, 120)
            } else {
                Color32::from_rgb(176, 40, 24)
            },
            shadow: Color32::from_black_alpha(if dark { 110 } else { 46 }),
        }
    }

    /// Text on top of a surface filled with the accent.
    pub fn on_accent(&self) -> Color32 {
        if self.dark {
            Color32::from_rgb(16, 20, 22)
        } else {
            Color32::WHITE
        }
    }
}

pub fn mix(from: Color32, to: Color32, amount: f32) -> Color32 {
    let blend =
        |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
    Color32::from_rgb(
        blend(from.r(), to.r()),
        blend(from.g(), to.g()),
        blend(from.b(), to.b()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color32) -> f32 {
        let channel = |value: u8| {
            let value = f32::from(value) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// WCAG AA asks for 4.5 to 1.
    #[test]
    fn text_is_readable_in_every_theme() {
        for dark in [false, true] {
            for private in [false, true] {
                for accent in 0..ACCENTS.len() as u8 {
                    let p = Palette::new(dark, accent, private);
                    for (what, ink, paper) in [
                        ("text", p.text, p.surface),
                        ("selected text", p.text, p.selected),
                        ("quiet text", p.quiet, p.surface),
                        ("a tab behind", p.quiet, p.frame),
                        ("the address", p.text, p.field),
                        ("quiet address", p.quiet, p.field),
                        ("address warning", p.warning, p.field),
                        ("quiet raised", p.quiet, p.raised),
                        ("quiet selected", p.quiet, p.selected),
                        ("accent", p.accent, p.raised),
                        ("on accent", p.on_accent(), p.accent),
                        ("warning", p.warning, p.raised),
                    ] {
                        let ratio = contrast(ink, paper);
                        let name = ACCENTS[usize::from(accent)].name;
                        assert!(ratio >= 4.5, "{what} on {name} (dark: {dark}) has {ratio}");
                    }
                }
            }
        }
    }
}
