use serde::{Deserialize, Serialize};
use std::path::Path;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub hotkey: String,
    pub max_history: usize,
    pub auto_delete_days: u32,
    pub paste_mode: String,
    pub paste_format: String,
    pub theme: String,
    pub font_size: f32,
    pub always_on_top: bool,
    pub autostart: bool,
    pub search_mode: String,
    pub accent_color: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: "Ctrl+Backquote".into(),
            max_history: 500,
            auto_delete_days: 0,
            paste_mode: "auto".into(),
            paste_format: "plain".into(),
            theme: "beetroot-dark".into(),
            font_size: 13.0,
            always_on_top: true,
            autostart: false,
            search_mode: "fuzzy".into(),
            accent_color: String::new(),
        }
    }
}
impl Settings {
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("settings.json");
        if !path.exists() {
            return Ok(Self::default());
        }
        if std::fs::metadata(&path)?.len() > 64 * 1024 {
            return Err("Settings file is too large".into());
        }
        let value: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        value.validate()?;
        Ok(value)
    }
    pub fn save(&self, root: &Path) -> Result<()> {
        self.validate()?;
        std::fs::create_dir_all(root)?;
        atomic_write(
            &root.join("settings.json"),
            &serde_json::to_vec_pretty(self)?,
        )
    }
    pub fn validate(&self) -> Result<()> {
        if !(1..=100_000).contains(&self.max_history) {
            return Err("History limit must be 1 to 100000".into());
        }
        if self.auto_delete_days > 36500 {
            return Err("Expiry must be 0 to 36500 days".into());
        }
        if !self.font_size.is_finite() || !(10.0..=24.0).contains(&self.font_size) {
            return Err("Font size must be 10 to 24".into());
        }
        if !["auto", "copy"].contains(&self.paste_mode.as_str()) {
            return Err("Invalid paste mode".into());
        }
        if !["plain", "original"].contains(&self.paste_format.as_str()) {
            return Err("Invalid paste format".into());
        }
        if !["fuzzy", "regex", "plain"].contains(&self.search_mode.as_str()) {
            return Err("Invalid search mode".into());
        }
        let themes: serde_json::Value = serde_json::from_str(include_str!("../ui/themes.json"))?;
        if !["system", "auto"].contains(&self.theme.as_str())
            && !themes.as_array().is_some_and(|a| {
                a.iter()
                    .any(|v| v["id"].as_str() == Some(self.theme.as_str()))
            })
        {
            return Err("Invalid theme".into());
        }
        if !self.accent_color.is_empty()
            && !(self.accent_color.len() == 7
                && self.accent_color.starts_with('#')
                && self.accent_color.as_bytes()[1..]
                    .iter()
                    .all(u8::is_ascii_hexdigit))
        {
            return Err("Accent color must be #RRGGBB".into());
        }
        validate_hotkey(&self.hotkey)?;
        Ok(())
    }
}
fn validate_hotkey(value: &str) -> Result<()> {
    if value.len() > 128 {
        return Err("Hotkey is too long".into());
    }
    let mut modifiers = 0u8;
    let mut keys = 0;
    for token in value.split('+').map(str::trim) {
        let token = token.to_ascii_uppercase();
        let modifier = match token.as_str() {
            "CTRL" | "CONTROL" => 1,
            "ALT" => 2,
            "SHIFT" => 4,
            "WIN" | "SUPER" | "META" => 8,
            _ => 0,
        };
        if modifier != 0 {
            if modifiers & modifier != 0 {
                return Err("Duplicate hotkey modifier".into());
            }
            modifiers |= modifier;
        } else {
            let valid = (token.len() == 1 && token.as_bytes()[0].is_ascii_alphanumeric())
                || [
                    "BACKQUOTE",
                    "GRAVE",
                    "SPACE",
                    "ENTER",
                    "RETURN",
                    "TAB",
                    "ESC",
                    "ESCAPE",
                    "INSERT",
                    "HOME",
                    "END",
                    "PAGEUP",
                    "PAGEDOWN",
                ]
                .contains(&token.as_str())
                || token
                    .strip_prefix('F')
                    .and_then(|n| n.parse::<u32>().ok())
                    .is_some_and(|n| (1..=24).contains(&n));
            if !valid {
                return Err("Unsupported hotkey key".into());
            }
            keys += 1;
        }
    }
    if modifiers == 0 || keys != 1 {
        return Err("Hotkey requires modifiers and exactly one key".into());
    }
    Ok(())
}
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let parent = path.parent().ok_or("Destination has no parent")?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let temp = parent.join(format!(".beetroot-{}-{nonce}.tmp", std::process::id()));
    let result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_persist_and_bad_updates_preserve_last_good_file() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.max_history = 321;
        s.font_size = 15.0;
        s.save(d.path()).unwrap();
        assert_eq!(Settings::load(d.path()).unwrap(), s);
        let old = std::fs::read(d.path().join("settings.json")).unwrap();
        s.max_history = 0;
        assert!(s.save(d.path()).is_err());
        assert_eq!(std::fs::read(d.path().join("settings.json")).unwrap(), old);
    }
    #[test]
    fn rejects_invalid_settings_and_corruption() {
        let d = tempfile::tempdir().unwrap();
        for patch in [
            r#"{"font_size":1000}"#,
            r#"{"paste_mode":"execute"}"#,
            r#"{"paste_format":"arbitrary"}"#,
            r#"{"theme":"unknown"}"#,
            r#"{"hotkey":""}"#,
            r#"{"auto_delete_days":999999}"#,
        ] {
            std::fs::write(d.path().join("settings.json"), patch).unwrap();
            assert!(
                Settings::load(d.path()).is_err(),
                "accepted invalid settings"
            );
        }
        std::fs::write(d.path().join("settings.json"), "{broken").unwrap();
        assert!(Settings::load(d.path()).is_err());
    }
}
