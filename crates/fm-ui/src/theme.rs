use gpui::{App, Global, Hsla, WindowAppearance, rgb, rgba};

/// The colors of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub background: Hsla,
    /// Behind the tabs and the buttons of the window.
    pub title: Hsla,
    /// Behind the address and the tab in use.
    pub bar: Hsla,
    pub field: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub error: Hsla,
    pub accent: Hsla,
    pub folder: Hsla,
    pub hovered: Hsla,
    /// Like `hovered`, for what lies on the color of a bar or a field.
    pub lit: Hsla,
    pub selected: Hsla,
    /// The selected row while the keyboard is elsewhere.
    pub selected_inactive: Hsla,
    pub text_selection: Hsla,
}

impl Global for Theme {}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}

impl Theme {
    /// Follows the setting of Windows.
    pub fn matching(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
        }
    }

    pub fn of(cx: &App) -> Self {
        cx.try_global().copied().unwrap_or_default()
    }

    fn light() -> Self {
        Self {
            background: rgb(0xffffff).into(),
            title: rgb(0xe8e8e8).into(),
            bar: rgb(0xf7f7f7).into(),
            field: rgb(0xffffff).into(),
            border: rgb(0xd1d1d1).into(),
            text: rgb(0x1b1b1b).into(),
            muted: rgb(0x5f5f5f).into(),
            error: rgb(0xb3261e).into(),
            accent: rgb(0x005fb8).into(),
            folder: rgb(0xa86a00).into(),
            hovered: rgb(0xf0f0f0).into(),
            lit: rgb(0xe5e5e5).into(),
            selected: rgb(0xcce4f7).into(),
            selected_inactive: rgb(0xe3e3e3).into(),
            text_selection: rgba(0x005fb84d).into(),
        }
    }

    fn dark() -> Self {
        Self {
            background: rgb(0x191919).into(),
            title: rgb(0x1c1c1c).into(),
            bar: rgb(0x2b2b2b).into(),
            field: rgb(0x383838).into(),
            border: rgb(0x474747).into(),
            text: rgb(0xffffff).into(),
            muted: rgb(0xb4b4b4).into(),
            error: rgb(0xff9a94).into(),
            accent: rgb(0x60cdff).into(),
            folder: rgb(0xffc83d).into(),
            hovered: rgb(0x2d2d2d).into(),
            lit: rgb(0x454545).into(),
            selected: rgb(0x0f4a70).into(),
            selected_inactive: rgb(0x3a3a3a).into(),
            text_selection: rgba(0x60cdff4d).into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Rgba;

    fn luminance(color: Hsla) -> f32 {
        let Rgba { r, g, b, .. } = color.into();
        let linear = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    /// In a menu this is all that tells which command Enter runs.
    #[test]
    fn what_is_lit_can_be_seen() {
        for theme in [Theme::light(), Theme::dark()] {
            for (lit, behind) in [
                (theme.lit, theme.bar),
                (theme.lit, theme.field),
                (theme.hovered, theme.background),
            ] {
                let (a, b) = (luminance(lit), luminance(behind));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(contrast >= 1.12, "{contrast}: {lit:?} on {behind:?}");
            }
        }
    }

    /// 4.5 to 1 is what WCAG AA asks for text of this size.
    #[test]
    fn text_is_readable_on_every_background() {
        for theme in [Theme::light(), Theme::dark()] {
            for text in [theme.text, theme.muted, theme.error] {
                for behind in [
                    theme.background,
                    theme.title,
                    theme.bar,
                    theme.field,
                    theme.hovered,
                    theme.lit,
                ] {
                    let (a, b) = (luminance(text), luminance(behind));
                    let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(contrast >= 4.5, "{contrast}: {text:?} on {behind:?}");
                }
            }
            for behind in [theme.selected, theme.selected_inactive] {
                let (a, b) = (luminance(theme.text), luminance(behind));
                assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5);
            }
        }
    }
}
