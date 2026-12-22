//! Save and open My theme files safely, treating opened files as untrusted input.
use super::{DarkTheme, LightTheme, store_io, ui_prefs::MY_THEME_COLOUR_IDS};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

pub const FORMAT: &str = "sidenote.theme";
pub const VERSION: u32 = 1;
pub const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeColours<T> {
    pub base: T,
    pub accent: Option<[u8; 3]>,
    pub colors: BTreeMap<String, [u8; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemeFile {
    pub light: Option<ThemeColours<LightTheme>>,
    pub dark: Option<ThemeColours<DarkTheme>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeFileError {
    TooLarge,
    BadJson,
    WrongFormat,
    NewerVersion,
    UnknownField,
    UnknownTheme,
    UnknownToken,
    BadColour,
    Empty,
    ReadFailed,
    WriteFailed,
}

impl ThemeFileError {
    pub fn message(self) -> &'static str {
        match self {
            Self::TooLarge => "That theme file is too large to open (over 64 KB).",
            Self::BadJson => "That file is not a valid theme file.",
            Self::WrongFormat => "That file is not a Sidenote theme file.",
            Self::NewerVersion => "That theme file was made by a newer version of Sidenote.",
            Self::UnknownField => "That theme file has settings this version does not know.",
            Self::UnknownTheme => "That theme file names a theme this version does not know.",
            Self::UnknownToken => "That theme file names a colour this version does not know.",
            Self::BadColour => "That theme file has a colour that is not a six-digit hex code.",
            Self::Empty => "That theme file has no theme colours in it.",
            Self::ReadFailed => "Could not read that theme file.",
            Self::WriteFailed => "Could not save the theme file.",
        }
    }
}

fn light_theme_id(theme: LightTheme) -> &'static str {
    match theme {
        LightTheme::Olive => "olive",
        LightTheme::OliveSoft => "olive_soft",
        LightTheme::Sage => "sage",
        LightTheme::Lime => "lime",
        LightTheme::Rose => "rose",
    }
}

fn parse_light_theme(id: &str) -> Option<LightTheme> {
    match id {
        "olive" => Some(LightTheme::Olive),
        "olive_soft" => Some(LightTheme::OliveSoft),
        "sage" => Some(LightTheme::Sage),
        "lime" => Some(LightTheme::Lime),
        "rose" => Some(LightTheme::Rose),
        _ => None,
    }
}

fn dark_theme_id(theme: DarkTheme) -> &'static str {
    match theme {
        DarkTheme::OliveCharcoal => "olive_charcoal",
        DarkTheme::OliveLayers => "olive_layers",
        DarkTheme::Charcoal => "charcoal",
        DarkTheme::Lime => "lime",
        DarkTheme::Rose => "rose",
    }
}

fn parse_dark_theme(id: &str) -> Option<DarkTheme> {
    match id {
        "olive_charcoal" => Some(DarkTheme::OliveCharcoal),
        "olive_layers" => Some(DarkTheme::OliveLayers),
        "charcoal" => Some(DarkTheme::Charcoal),
        "lime" => Some(DarkTheme::Lime),
        "rose" => Some(DarkTheme::Rose),
        _ => None,
    }
}

fn format_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

fn encode_side<T>(side: &ThemeColours<T>, id: impl Fn(T) -> &'static str) -> Value
where
    T: Copy,
{
    let mut colors = Map::new();
    if let Some(rgb) = side.accent {
        colors.insert("accent".into(), Value::String(format_hex(rgb)));
    }
    for (token, &rgb) in &side.colors {
        if MY_THEME_COLOUR_IDS.contains(&token.as_str()) {
            colors.insert(token.clone(), Value::String(format_hex(rgb)));
        }
    }
    let mut map = Map::new();
    map.insert("base".into(), Value::String(id(side.base).into()));
    map.insert("colors".into(), Value::Object(colors));
    Value::Object(map)
}

fn parse_side<T>(
    value: &Value,
    parse_base: impl Fn(&str) -> Option<T>,
) -> Result<ThemeColours<T>, ThemeFileError> {
    let obj = value.as_object().ok_or(ThemeFileError::BadJson)?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "base" | "colors") {
            return Err(ThemeFileError::UnknownField);
        }
    }
    let base_id = obj
        .get("base")
        .and_then(Value::as_str)
        .ok_or(ThemeFileError::UnknownTheme)?;
    let base = parse_base(base_id).ok_or(ThemeFileError::UnknownTheme)?;
    let mut accent = None;
    let mut colors = BTreeMap::new();
    if let Some(raw_colors) = obj.get("colors") {
        let cmap = raw_colors.as_object().ok_or(ThemeFileError::BadJson)?;
        for (token, raw) in cmap {
            let hex = raw.as_str().ok_or(ThemeFileError::BadColour)?;
            let rgb = parse_hex(hex).ok_or(ThemeFileError::BadColour)?;
            if token == "accent" {
                accent = Some(rgb);
            } else if MY_THEME_COLOUR_IDS.contains(&token.as_str()) {
                colors.insert(token.clone(), rgb);
            } else {
                return Err(ThemeFileError::UnknownToken);
            }
        }
    }
    Ok(ThemeColours {
        base,
        accent,
        colors,
    })
}

pub fn to_json_value(theme: &ThemeFile) -> Result<Value, ThemeFileError> {
    if theme.light.is_none() && theme.dark.is_none() {
        return Err(ThemeFileError::Empty);
    }
    let mut root = Map::new();
    root.insert("format".into(), Value::String(FORMAT.into()));
    root.insert("version".into(), Value::from(VERSION));
    if let Some(light) = &theme.light {
        root.insert("light".into(), encode_side(light, light_theme_id));
    }
    if let Some(dark) = &theme.dark {
        root.insert("dark".into(), encode_side(dark, dark_theme_id));
    }
    Ok(Value::Object(root))
}

pub fn parse_bytes(bytes: &[u8]) -> Result<ThemeFile, ThemeFileError> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(ThemeFileError::TooLarge);
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| ThemeFileError::BadJson)?;
    let root = value.as_object().ok_or(ThemeFileError::BadJson)?;
    for key in root.keys() {
        if !matches!(key.as_str(), "format" | "version" | "light" | "dark") {
            return Err(ThemeFileError::UnknownField);
        }
    }
    let format = root
        .get("format")
        .and_then(Value::as_str)
        .ok_or(ThemeFileError::WrongFormat)?;
    if format != FORMAT {
        return Err(ThemeFileError::WrongFormat);
    }
    let version = root
        .get("version")
        .and_then(Value::as_u64)
        .ok_or(ThemeFileError::WrongFormat)?;
    if version > u64::from(VERSION) {
        return Err(ThemeFileError::NewerVersion);
    }
    if version != u64::from(VERSION) {
        return Err(ThemeFileError::WrongFormat);
    }
    let light = match root.get("light") {
        Some(v) => Some(parse_side(v, parse_light_theme)?),
        None => None,
    };
    let dark = match root.get("dark") {
        Some(v) => Some(parse_side(v, parse_dark_theme)?),
        None => None,
    };
    if light.is_none() && dark.is_none() {
        return Err(ThemeFileError::Empty);
    }
    Ok(ThemeFile { light, dark })
}

pub fn read(path: &Path) -> Result<ThemeFile, ThemeFileError> {
    let file = File::open(path).map_err(|_| ThemeFileError::ReadFailed)?;
    let len = file
        .metadata()
        .map_err(|_| ThemeFileError::ReadFailed)?
        .len();
    if len > MAX_BYTES {
        return Err(ThemeFileError::TooLarge);
    }
    let mut buf = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| ThemeFileError::ReadFailed)?;
    parse_bytes(&buf)
}

pub fn write(path: &Path, theme: &ThemeFile) -> Result<(), ThemeFileError> {
    let value = to_json_value(theme)?;
    store_io::write(path, &value).map_err(|_| ThemeFileError::WriteFailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_theme() -> ThemeFile {
        ThemeFile {
            light: Some(ThemeColours {
                base: LightTheme::Sage,
                accent: Some([0x2f, 0x64, 0x80]),
                colors: BTreeMap::from([("page_bg".into(), [0xee, 0xf2, 0xe4])]),
            }),
            dark: Some(ThemeColours {
                base: DarkTheme::Charcoal,
                accent: None,
                colors: BTreeMap::from([("side_bg".into(), [0x18, 0x20, 0x30])]),
            }),
        }
    }

    #[test]
    fn save_then_open_round_trips_without_extra_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my-theme.json");
        let original = sample_theme();
        write(&file, &original).unwrap();
        let raw = std::fs::read_to_string(&file).unwrap();
        let json: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(json["format"], FORMAT);
        assert_eq!(json["version"], VERSION);
        assert_eq!(json.as_object().unwrap().len(), 4);
        assert_eq!(read(&file).unwrap(), original);
    }

    #[test]
    fn refuses_each_bad_or_untrusted_file_with_plain_sentence() {
        let cases: [(&[u8], ThemeFileError); 10] = [
            (
                b"{\"format\":\"other\",\"version\":1,\"light\":{\"base\":\"olive\"}}",
                ThemeFileError::WrongFormat,
            ),
            (
                b"{\"format\":\"sidenote.theme\",\"version\":2,\"light\":{\"base\":\"olive\"}}",
                ThemeFileError::NewerVersion,
            ),
            (
                b"{\"format\":\"sidenote.theme\",\"version\":1,\"extra\":1,\"light\":{\"base\":\"olive\"}}",
                ThemeFileError::UnknownField,
            ),
            (
                b"{\"format\":\"sidenote.theme\",\"version\":1,\"light\":{\"base\":\"future\"}}",
                ThemeFileError::UnknownTheme,
            ),
            (
                b"{\"format\":\"sidenote.theme\",\"version\":1,\"light\":{\"base\":\"olive\",\"colors\":{\"bogus\":\"#112233\"}}}",
                ThemeFileError::UnknownToken,
            ),
            (
                b"{\"format\":\"sidenote.theme\",\"version\":1,\"light\":{\"base\":\"olive\",\"colors\":{\"accent\":\"#12345\"}}}",
                ThemeFileError::BadColour,
            ),
            (
                b"{\"format\":\"sidenote.theme\",\"version\":1,\"light\":{\"base\":\"olive\",\"colors\":{\"accent\":\"#+1+2+3\"}}}",
                ThemeFileError::BadColour,
            ),
            (
                b"{\"format\":\"sidenote.theme\",\"version\":1}",
                ThemeFileError::Empty,
            ),
            (b"not json at all", ThemeFileError::BadJson),
            (
                b"{\"format\":\"sidenote.theme\",\"version\":1,\"light\":{\"base\":\"ol",
                ThemeFileError::BadJson,
            ),
        ];
        for (bytes, expected) in cases {
            let err = parse_bytes(bytes).unwrap_err();
            assert_eq!(err, expected);
            assert!(!err.message().contains("bogus"));
            assert!(!err.message().contains("future"));
            assert!(!err.message().contains("other"));
        }

        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.json");
        std::fs::write(&big, vec![b'a'; (MAX_BYTES + 1) as usize]).unwrap();
        assert_eq!(read(&big).unwrap_err(), ThemeFileError::TooLarge);
    }
}
