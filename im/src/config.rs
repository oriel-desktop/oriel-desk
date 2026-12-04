//! What the user may change: whether it is the input method, the way the
//! panel goes, how many words it offers at once, what is shown in the
//! field, and the skin.
//!
//! It is kept by oriel-config, in the namespace `oriel.im` (`src/settings.rs`
//! follows it there), one key for each thing; the README says what each
//! key is. A key left out is as it is built in, and so is one that is not
//! known or whose value does not fit, which is said on stderr.

use cosmic_text::Color;
use oriel_ui_palette::{Palette, Rgb};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// Where the keys are, in oriel-config.
pub const NAMESPACE: &str = "oriel.im";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// The words side by side, the way they are pressed.
    #[default]
    Horizontal,
    /// The words one below the other, with what librime says of each.
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Inline {
    /// The letters typed, as the panel shows them.
    #[default]
    Code,
    /// What Space would take, as the field would have it.
    Candidate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Light or dark as the desktop is (`mode` in `oriel.desk`).
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Debug, PartialEq)]
pub struct Config {
    /// Whether there is to be an input method at all: turned off, the
    /// place is left to another, and oriel-im only waits to be turned on.
    pub enabled: bool,
    pub layout: Layout,
    /// How many words a page has. librime is told by a patch of
    /// `default.custom.yaml` in the user's directory; a schema that says
    /// otherwise itself has its way.
    pub page_size: Option<u32>,
    pub inline: Inline,
    /// Whether switching between Chinese and letters, or to another
    /// schema, is shown for a moment.
    pub notice: bool,
    pub theme: Theme,
    pub skin: Skin,
    pub light: Colors,
    pub dark: Colors,
    /// Whether the desktop is dark, for `auto`: not a key of `oriel.im`,
    /// but what `oriel.desk` says.
    pub desk_dark: bool,
}

/// The shape of the panel, in logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Skin {
    /// The font of the words, by family name.
    pub font: String,
    /// The font of the letters typed.
    pub code_font: String,
    /// The size of the words; the rest of the panel grows and shrinks
    /// with it.
    pub font_size: f32,
    /// How round the corners of the panel are, and of the word chosen.
    pub radius: f32,
    pub item_radius: f32,
    /// How far the shadow spreads; 0 for none.
    pub shadow: f32,
}

/// The colours of the panel, each `"#rrggbb"` or `"#rrggbbaa"`.
#[derive(Clone, Debug, PartialEq)]
pub struct Colors {
    pub background: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    /// What matters less: labels, comments, the mode.
    pub dim: Rgba,
    /// The word Space would take, the letters typed and the hover.
    pub accent: Rgba,
    /// The text on the accent.
    pub accent_text: Rgba,
    /// The line under the letters typed, and before the arrows.
    pub separator: Rgba,
    pub shadow: Rgba,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba(pub Color);

impl Rgba {
    fn parse(text: &str) -> Result<Rgba, String> {
        let hex = text
            .strip_prefix('#')
            .filter(|hex| matches!(hex.len(), 6 | 8));
        let value = hex.and_then(|hex| u32::from_str_radix(hex, 16).ok().map(|v| (v, hex.len())));
        let (value, len) =
            value.ok_or_else(|| format!("`{text}` is not a colour like \"#2f6e5f\""))?;
        let value = if len == 6 { value << 8 | 0xff } else { value };
        let [r, g, b, a] = value.to_be_bytes();
        Ok(Rgba(Color::rgba(r, g, b, a)))
    }
}

fn from_rgb(rgb: Rgb, a: u8) -> Rgba {
    let [r, g, b] = rgb.0;
    Rgba(Color::rgba(r, g, b, a))
}

impl Default for Config {
    fn default() -> Config {
        Config {
            enabled: true,
            layout: Layout::default(),
            page_size: None,
            inline: Inline::default(),
            notice: true,
            theme: Theme::default(),
            skin: Skin::default(),
            light: Colors::light(),
            dark: Colors::dark(),
            desk_dark: false,
        }
    }
}

impl Default for Skin {
    fn default() -> Skin {
        Skin {
            font: "sans-serif".into(),
            code_font: "monospace".into(),
            font_size: 17.0,
            radius: 12.0,
            item_radius: 8.0,
            shadow: 6.0,
        }
    }
}

impl Colors {
    fn from_palette(p: Palette) -> Colors {
        let separator = p.surface.mix(p.text, if p.dark { 0.12 } else { 0.10 });
        Colors {
            background: from_rgb(p.surface, 0xff),
            border: if p.dark {
                from_rgb(Rgb::WHITE, 0x1a)
            } else {
                from_rgb(Rgb::BLACK, 0x14)
            },
            text: from_rgb(p.text, 0xff),
            dim: from_rgb(p.text_faint, 0xff),
            accent: from_rgb(p.accent, 0xff),
            accent_text: from_rgb(p.accent_text, 0xff),
            separator: from_rgb(separator, 0xff),
            shadow: from_rgb(Rgb::BLACK, if p.dark { 0x38 } else { 0x1e }),
        }
    }

    fn light() -> Colors {
        Self::from_palette(Palette::light())
    }

    fn dark() -> Colors {
        Self::from_palette(Palette::dark())
    }
}

impl Config {
    /// The configuration the keys of `oriel.im` say, as oriel-config
    /// keeps them, following the desktop's mode, accent colour and font
    /// unless overridden in `oriel.im`.
    pub fn from_settings(
        settings: &Map<String, Value>,
        desk_dark: bool,
        desk_accent: Option<&str>,
        desk_font: Option<&str>,
    ) -> Config {
        let mut skin = Skin::default();
        if let Some(font) = desk_font.map(str::trim).filter(|f| !f.is_empty()) {
            skin.font = font.to_owned();
        }
        let mut config = Config {
            desk_dark,
            skin,
            light: Colors::from_palette(Palette::from_desk(Some("light"), desk_accent)),
            dark: Colors::from_palette(Palette::from_desk(Some("dark"), desk_accent)),
            ..Config::default()
        };
        for (key, value) in settings {
            if let Err(err) = config.set(key, value) {
                eprintln!("oriel-im: `{key}` is left as it is built in: {err}");
            }
        }
        config
    }

    /// Takes one key.
    fn set(&mut self, key: &str, value: &Value) -> Result<(), String> {
        fn read<T: DeserializeOwned>(value: &Value) -> Result<T, String> {
            T::deserialize(value).map_err(|err| err.to_string())
        }
        let skin = &mut self.skin;
        match key {
            "enabled" => self.enabled = read(value)?,
            "layout" => self.layout = read(value)?,
            "page_size" => match read::<u32>(value)? {
                0 => return Err("a page has at least one word".into()),
                size => self.page_size = Some(size),
            },
            "inline" => self.inline = read(value)?,
            "notice" => self.notice = read(value)?,
            "theme" => self.theme = read(value)?,
            "font" => skin.font = read(value)?,
            "code_font" => skin.code_font = read(value)?,
            "font_size" => skin.font_size = read::<f32>(value)?.clamp(6.0, 72.0),
            "radius" => skin.radius = read::<f32>(value)?.max(0.0),
            "item_radius" => skin.item_radius = read::<f32>(value)?.max(0.0),
            "shadow" => skin.shadow = read::<f32>(value)?.max(0.0),
            "light" => self.light = self.light.clone().merged(&read(value)?)?,
            "dark" => self.dark = self.dark.clone().merged(&read(value)?)?,
            _ => return Err("there is no such key".into()),
        }
        Ok(())
    }

    /// The colours to draw with now: those of the theme asked for, or with
    /// `auto` of the mode the desktop is in.
    pub fn colors(&self) -> &Colors {
        let dark = match self.theme {
            Theme::Light => false,
            Theme::Dark => true,
            Theme::Auto => self.desk_dark,
        };
        if dark { &self.dark } else { &self.light }
    }
}

impl Colors {
    /// These colours, with those an object gives instead.
    fn merged(mut self, table: &Map<String, Value>) -> Result<Colors, String> {
        for (key, value) in table {
            let value = value
                .as_str()
                .ok_or_else(|| format!("`{key}` is not a string"))?;
            let color = Rgba::parse(value)?;
            let field = match key.as_str() {
                "background" => &mut self.background,
                "border" => &mut self.border,
                "text" => &mut self.text,
                "dim" => &mut self.dim,
                "accent" => &mut self.accent,
                "accent_text" => &mut self.accent_text,
                "separator" => &mut self.separator,
                "shadow" => &mut self.shadow,
                _ => return Err(format!("unknown colour `{key}`")),
            };
            *field = color;
        }
        Ok(self)
    }
}
