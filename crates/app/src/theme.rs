use gpui_kit::WindowAppearance;
use x_idea_workspace::ThemePreference;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeKind {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug)]
pub struct WorkbenchTheme {
    pub background: u32,
    pub editor: u32,
    pub raised: u32,
    pub hover: u32,
    pub border: u32,
    pub border_strong: u32,
    pub text: u32,
    pub text_dim: u32,
    pub muted: u32,
    pub muted_2: u32,
    pub disabled: u32,
    pub selected: u32,
    pub selected_border: u32,
    pub accent: u32,
    pub accent_soft: u32,
    pub warning: u32,
    pub error: u32,
    pub diff_added_bg: u32,
    pub diff_removed_bg: u32,
    pub diff_added_text: u32,
    pub diff_removed_text: u32,
    pub git_untracked: u32,
    pub folder: u32,
    pub folder_open: u32,
    pub java: u32,
    pub rust: u32,
    pub maven: u32,
    pub xml: u32,
    pub json: u32,
    pub markdown: u32,
    pub yaml: u32,
    pub html: u32,
    pub css: u32,
    pub plain: u32,
}

impl WorkbenchTheme {
    pub const fn for_kind(kind: ThemeKind) -> Self {
        match kind {
            ThemeKind::Light => Self::light(),
            ThemeKind::Dark => Self::dark(),
        }
    }

    pub const fn light() -> Self {
        Self {
            background: 0xf7f8fa,
            editor: 0xffffff,
            raised: 0xebecf0,
            hover: 0xe9ebf0,
            border: 0xe2e5ea,
            border_strong: 0xd3d6dc,
            text: 0x1e1f22,
            text_dim: 0x3c3f45,
            muted: 0x6c707e,
            muted_2: 0x9aa0ad,
            disabled: 0xa8adbd,
            selected: 0xdbe5f7,
            selected_border: 0xa8c3f0,
            accent: 0x3574f0,
            accent_soft: 0xe8f0fe,
            warning: 0xc9893b,
            error: 0xd1453b,
            diff_added_bg: 0xe4f5e9,
            diff_removed_bg: 0xfde8ea,
            diff_added_text: 0x237244,
            diff_removed_text: 0x9b3440,
            git_untracked: 0xb5472a,
            folder: 0x8fa4b8,
            folder_open: 0x6f879e,
            java: 0xe76f00,
            rust: 0xb75c2a,
            maven: 0xa353c8,
            xml: 0x4f9e4a,
            json: 0xb08a1f,
            markdown: 0x4e7fbf,
            yaml: 0x8a5fc0,
            html: 0xdd5c66,
            css: 0x3b82c4,
            plain: 0x8b909c,
        }
    }

    pub const fn dark() -> Self {
        Self {
            background: 0x2b2d30,
            editor: 0x1e1f22,
            raised: 0x313338,
            hover: 0x393b40,
            border: 0x393b40,
            border_strong: 0x43454a,
            text: 0xdfe1e5,
            text_dim: 0xbcbec4,
            muted: 0x8c8f96,
            muted_2: 0x6f727a,
            disabled: 0x5c5f66,
            selected: 0x2e436e,
            selected_border: 0x4a6fa5,
            accent: 0x3574f0,
            accent_soft: 0x25324a,
            warning: 0xd6a53b,
            error: 0xc75450,
            diff_added_bg: 0x244735,
            diff_removed_bg: 0x4e3035,
            diff_added_text: 0x84cf9d,
            diff_removed_text: 0xe29ba3,
            git_untracked: 0xd1675a,
            folder: 0x6f7681,
            folder_open: 0x8b96a4,
            java: 0xe8a33d,
            rust: 0xd97f4b,
            maven: 0xc07fd8,
            xml: 0x6ea74f,
            json: 0xc0b561,
            markdown: 0x6b9bd1,
            yaml: 0xa97fd1,
            html: 0xe06c75,
            css: 0x56a8f5,
            plain: 0x8c8f96,
        }
    }
}

pub fn resolve_theme(preference: ThemePreference, appearance: WindowAppearance) -> ThemeKind {
    match preference {
        ThemePreference::Light => ThemeKind::Light,
        ThemePreference::Dark => ThemeKind::Dark,
        ThemePreference::System => match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeKind::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeKind::Light,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_theme_ignores_system_appearance() {
        assert_eq!(
            resolve_theme(ThemePreference::Light, WindowAppearance::Dark),
            ThemeKind::Light
        );
        assert_eq!(
            resolve_theme(ThemePreference::Dark, WindowAppearance::Light),
            ThemeKind::Dark
        );
    }

    #[test]
    fn system_theme_maps_vibrant_appearances() {
        assert_eq!(
            resolve_theme(ThemePreference::System, WindowAppearance::VibrantLight),
            ThemeKind::Light
        );
        assert_eq!(
            resolve_theme(ThemePreference::System, WindowAppearance::VibrantDark),
            ThemeKind::Dark
        );
    }
}
