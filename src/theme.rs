use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path, sync::OnceLock};

use anyhow::{Context, Result, ensure};
use ratatui::style::{Color, Modifier, Style};
use serde::Deserialize;
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

const DARK_SYNTAX: &str = "base16-ocean.dark";
const LIGHT_SYNTAX: &str = "InspiredGitHub";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Base {
    Dark,
    Light,
}

impl Base {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub header: Color,
    pub background: Color,
    pub text: Color,
}

impl Palette {
    const fn new(header: u32, background: u32, text: u32) -> Self {
        Self {
            header: rgb(header),
            background: rgb(background),
            text: rgb(text),
        }
    }
}

const fn rgb(value: u32) -> Color {
    Color::Rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectedTerminal {
    pub base: Base,
    pub background: Option<(u8, u8, u8)>,
}

impl DetectedTerminal {
    pub const fn from_base(base: Base) -> Self {
        Self {
            base,
            background: None,
        }
    }
}

/// Shift only the brightness of a detected terminal background RGB color:
/// slightly brighter on dark terminals, slightly darker on light terminals.
pub fn surface_from_background((r, g, b): (u8, u8, u8), base: Base) -> Color {
    let shift = |channel: u8| match base {
        Base::Dark => (f64::from(channel) + (255.0 - f64::from(channel)) * 0.08).round() as u8,
        Base::Light => (f64::from(channel) * 0.96).round() as u8,
    };
    Color::Rgb(shift(r), shift(g), shift(b))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub user: Palette,
    pub user_surface: Color,
    custom_user_surface: bool,
    pub ai: [Palette; 3],
    pub code_background: Color,
    pub syntax: String,
    pub inline_code: Color,
    pub border: Color,
    pub warning: Color,
    pub info: Color,
    pub success: Color,
    pub status: Option<Color>,
    pub trace: Option<Color>,
    pub selection: Color,
}

impl Theme {
    pub fn builtin(base: Base) -> Self {
        match base {
            Base::Dark => Self {
                user: Palette::new(0xe6c800, 0xfee500, 0x141414),
                user_surface: rgb(0x2c2e33),
                custom_user_surface: false,
                ai: [
                    Palette::new(0xe68c5a, 0x3e281e, 0xebebeb),
                    Palette::new(0x5ac88c, 0x1c3a2c, 0xebebeb),
                    Palette::new(0x6e96f0, 0x1c2642, 0xebebeb),
                ],
                code_background: rgb(0x1e1e1e),
                syntax: DARK_SYNTAX.into(),
                inline_code: rgb(0xe5c07b),
                border: Color::DarkGray,
                warning: Color::Indexed(214),
                info: Color::Indexed(81),
                success: Color::Indexed(78),
                status: None,
                trace: None,
                selection: rgb(0x3a4a6a),
            },
            Base::Light => Self {
                user: Palette::new(0xb48c00, 0xffec8c, 0x141414),
                user_surface: rgb(0xe8eaee),
                custom_user_surface: false,
                ai: [
                    Palette::new(0xbe5a28, 0xfae8dc, 0x1e1e1e),
                    Palette::new(0x1e8250, 0xdcf2e6, 0x1e1e1e),
                    Palette::new(0x325ac8, 0xe0e8fa, 0x1e1e1e),
                ],
                code_background: rgb(0xf6f6f6),
                syntax: LIGHT_SYNTAX.into(),
                inline_code: rgb(0xaa5a00),
                border: rgb(0x8a8a8a),
                warning: rgb(0xb35c00),
                info: rgb(0x006fb3),
                success: rgb(0x1a7f37),
                status: Some(rgb(0x6e6e6e)),
                trace: Some(rgb(0x6e6e6e)),
                selection: rgb(0xc8d8f0),
            },
        }
    }

    pub fn with_terminal_background(mut self, detected: DetectedTerminal) -> Self {
        if !self.custom_user_surface
            && let Some(bg) = detected.background
        {
            self.user_surface = surface_from_background(bg, detected.base);
        }
        self
    }

    pub fn syntax_theme(&self) -> &'static syntect::highlighting::Theme {
        static THEMES: OnceLock<EmbeddedLazyThemeSet> = OnceLock::new();
        THEMES
            .get_or_init(two_face::theme::extra)
            .get(syntax_name(&self.syntax).unwrap_or(EmbeddedThemeName::Base16OceanDark))
    }

    pub fn dim(color: Option<Color>) -> Style {
        Style {
            fg: color,
            ..Style::new().add_modifier(Modifier::DIM)
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::builtin(Base::Dark)
    }
}

fn syntax_name(name: &str) -> Option<EmbeddedThemeName> {
    EmbeddedLazyThemeSet::theme_names()
        .iter()
        .copied()
        .find(|entry| entry.as_name() == name)
}

#[derive(Deserialize)]
struct HexColor(String);

impl HexColor {
    fn parse(self) -> Result<Color> {
        let value = self
            .0
            .strip_prefix('#')
            .filter(|value| value.len() == 6 && value.bytes().all(|ch| ch.is_ascii_hexdigit()))
            .with_context(|| format!("잘못된 색: {}", self.0))?;
        Ok(rgb(u32::from_str_radix(value, 16)?))
    }
}

#[derive(Deserialize)]
struct PaletteFile {
    header: Option<HexColor>,
    background: Option<HexColor>,
    text: Option<HexColor>,
}

impl PaletteFile {
    fn apply(self, palette: &mut Palette) -> Result<()> {
        for (target, color) in [
            (&mut palette.header, self.header),
            (&mut palette.background, self.background),
            (&mut palette.text, self.text),
        ] {
            if let Some(color) = color {
                *target = color.parse()?;
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct ThemeFile {
    base: Base,
    user: Option<PaletteFile>,
    user_surface: Option<HexColor>,
    ai: Option<Vec<Option<PaletteFile>>>,
    code_background: Option<HexColor>,
    syntax: Option<String>,
    inline_code: Option<HexColor>,
    border: Option<HexColor>,
    warning: Option<HexColor>,
    info: Option<HexColor>,
    success: Option<HexColor>,
    status: Option<HexColor>,
    trace: Option<HexColor>,
    selection: Option<HexColor>,
}

fn load_file(path: &Path) -> Result<Theme> {
    let file: ThemeFile = serde_json::from_str(&fs::read_to_string(path)?)?;
    let mut theme = Theme::builtin(file.base);
    if let Some(user) = file.user {
        user.apply(&mut theme.user)?;
    }
    if let Some(ai) = file.ai {
        ensure!(ai.len() <= theme.ai.len(), "AI 팔레트는 최대 3개입니다");
        for (patch, palette) in ai.into_iter().zip(&mut theme.ai) {
            if let Some(patch) = patch {
                patch.apply(palette)?;
            }
        }
    }
    if let Some(color) = file.user_surface {
        theme.user_surface = color.parse()?;
        theme.custom_user_surface = true;
    }
    for (target, color) in [
        (&mut theme.code_background, file.code_background),
        (&mut theme.inline_code, file.inline_code),
        (&mut theme.border, file.border),
        (&mut theme.warning, file.warning),
        (&mut theme.info, file.info),
        (&mut theme.success, file.success),
        (&mut theme.selection, file.selection),
    ] {
        if let Some(color) = color {
            *target = color.parse()?;
        }
    }
    if let Some(color) = file.status {
        theme.status = Some(color.parse()?);
    }
    if let Some(color) = file.trace {
        theme.trace = Some(color.parse()?);
    }
    if let Some(syntax) = file.syntax {
        ensure!(syntax_name(&syntax).is_some(), "없는 구문 테마: {syntax}");
        theme.syntax = syntax;
    }
    Ok(theme)
}

pub fn selected_name(name: &str, detected: Base) -> &str {
    if name == "auto" {
        detected.name()
    } else {
        name
    }
}

pub fn load(directory: &Path, name: &str) -> Result<Option<Theme>> {
    let builtin = match name {
        "dark" => Some(Base::Dark),
        "light" => Some(Base::Light),
        _ => None,
    };
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', '\0']) {
        return Ok(None);
    }
    match load_file(&directory.join(format!("{name}.json"))) {
        Ok(theme) => Ok(Some(theme)),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == ErrorKind::NotFound) =>
        {
            Ok(builtin.map(Theme::builtin))
        }
        Err(error) => Err(error),
    }
}

pub fn list(directory: &Path) -> BTreeMap<String, Result<()>> {
    let mut themes = BTreeMap::from([("dark".into(), Ok(())), ("light".into(), Ok(()))]);
    if let Ok(files) = fs::read_dir(directory) {
        for file in files.flatten() {
            let path = file.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
                && let Some(name) = path.file_stem().and_then(|name| name.to_str())
            {
                themes.insert(name.to_owned(), load_file(&path).map(|_| ()));
            }
        }
    }
    themes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_themes_have_card_colors() {
        let dark = Theme::builtin(Base::Dark);
        let light = Theme::builtin(Base::Light);
        assert_eq!(
            [dark.warning, dark.info, dark.success],
            [Color::Indexed(214), Color::Indexed(81), Color::Indexed(78)]
        );
        assert_eq!(
            [light.warning, light.info, light.success],
            [rgb(0xb35c00), rgb(0x006fb3), rgb(0x1a7f37)]
        );
    }

    #[test]
    fn custom_theme_fills_card_colors_from_base() {
        let dir = crate::store::tests::TestStore::new();
        let path = dir.0.themes_dir();
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("custom.json"),
            r##"{"base":"light","info":"#123456"}"##,
        )
        .unwrap();
        let theme = load(&path, "custom").unwrap().unwrap();
        let light = Theme::builtin(Base::Light);
        assert_eq!(
            [theme.warning, theme.info, theme.success],
            [light.warning, rgb(0x123456), light.success]
        );
    }

    #[test]
    fn dark_theme_matches_current_colors() {
        let theme = Theme::default();
        assert_eq!(theme.user, Palette::new(0xe6c800, 0xfee500, 0x141414));
        assert_eq!(theme.ai[0], Palette::new(0xe68c5a, 0x3e281e, 0xebebeb));
        assert_eq!(theme.code_background, Color::Rgb(30, 30, 30));
        assert_eq!(theme.border, Color::DarkGray);
        assert_eq!(theme.inline_code, Color::Rgb(229, 192, 123));
        assert_eq!(theme.status, None);
        assert_eq!(theme.trace, None);
        assert!(syntax_name(LIGHT_SYNTAX).is_some());
    }

    #[test]
    fn custom_theme_fills_missing_fields_from_base() {
        let dir = crate::store::tests::TestStore::new();
        let path = dir.0.themes_dir();
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("custom.json"),
            r##"{"base":"dark","user":{"header":"#aabbcc"},"syntax":"InspiredGitHub"}"##,
        )
        .unwrap();
        let mut expected = Theme::default();
        expected.user.header = rgb(0xaabbcc);
        expected.syntax = LIGHT_SYNTAX.into();
        assert_eq!(load(&path, "custom").unwrap(), Some(expected));
    }

    #[test]
    fn broken_theme_file_is_reported() {
        let dir = crate::store::tests::TestStore::new();
        let path = dir.0.themes_dir();
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("broken.json"),
            r#"{"base":"light","border":"bad"}"#,
        )
        .unwrap();
        assert!(load(&path, "broken").is_err());
        assert!(list(&path)["broken"].is_err());
    }
}
