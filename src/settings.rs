use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize};

use crate::room::ToolKind;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    Box,
    #[default]
    Plain,
}

impl FromStr for Style {
    type Err = String;

    fn from_str(style: &str) -> Result<Self, Self::Err> {
        match style {
            "box" => Ok(Self::Box),
            "plain" => Ok(Self::Plain),
            _ => Err(format!("알 수 없는 블록 모양: {style}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default, deserialize_with = "read_style")]
    pub style: Style,
    #[serde(default, deserialize_with = "read_tools")]
    pub tools: Tools,
    #[serde(default = "default_theme")]
    pub theme: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tools {
    Off,
    #[default]
    On,
    All,
}

impl Tools {
    pub fn shows(self, kind: &ToolKind) -> bool {
        match self {
            Self::Off => false,
            Self::On => *kind != ToolKind::Thinking,
            Self::All => true,
        }
    }
}

fn read_tools<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Tools, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StoredTools {
        Level(Tools),
        Legacy(bool),
    }

    Ok(match StoredTools::deserialize(deserializer)? {
        StoredTools::Level(level) => level,
        StoredTools::Legacy(true) => Tools::On,
        StoredTools::Legacy(false) => Tools::Off,
    })
}

fn read_style<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Style, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value.as_str() {
        Some("box" | "a") => Style::Box,
        _ => Style::Plain,
    })
}

fn default_theme() -> String {
    "auto".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            style: Style::Plain,
            tools: Tools::On,
            theme: default_theme(),
        }
    }
}
