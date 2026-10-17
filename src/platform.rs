//! Native Windows integration. Unit tests never open the system clipboard or send keys.
use crate::commands::{Capture, ClipboardContent};
use std::path::PathBuf;

pub enum Event {
    Clipboard(Capture),
    Toggle { target: isize },
    Open,
    Settings,
    Pause(bool),
    Quit,
    Warning(String),
}

const TEXT_LIMIT: usize = 1024 * 1024;
const PNG_LIMIT: usize = 16 * 1024 * 1024;
const PIXEL_LIMIT: u64 = 16_777_216;

fn consume_sequence(current:u32,last:&mut u32)->bool {
    if current==*last {false} else {*last=current;true}
}

fn image_dimensions_ok(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && u64::from(w) * u64::from(h) <= PIXEL_LIMIT
}

fn excluded_format(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "clipboard viewer ignore",
        "excludeclipboardcontentfrommonitorprocessing",
        "keepass",
        "1password",
        "onepassword",
        "agilebits",
        "bitwarden",
        "lastpass",
        "passwordsafe",
        "enpass",
        "dashlane",
        "concealed",
        "transient",
    ]
    .iter()
    .any(|marker| name.contains(marker))
}

fn exclusion_flag(bytes: &[u8]) -> Result<bool, String> {
    match bytes {
        [0, 0, 0, 0] => Ok(true),
        [1, 0, 0, 0] => Ok(false),
        _ => Err("Malformed clipboard privacy flag; capture skipped".into()),
    }
}

fn paste_allowed(target: isize, current: isize, alive: bool, held: bool) -> bool {
    target != 0 && target == current && alive && !held
}

fn parse_hotkey(value: &str) -> Result<(u32, u32), String> {
    let mut modifiers = 0;
    let mut key = None;
    for token in value.split('+').map(str::trim) {
        let token = token.to_ascii_uppercase();
        let modifier = match token.as_str() {
            "ALT" => 1,
            "CTRL" | "CONTROL" => 2,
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
            let vk = match token.as_str() {
                "BACKQUOTE" | "GRAVE" | "`" => 0xc0,
                "SPACE" => 0x20,
                "ENTER" | "RETURN" => 0x0d,
                "TAB" => 9,
                "ESC" | "ESCAPE" => 0x1b,
                "INSERT" => 0x2d,
                "HOME" => 0x24,
                "END" => 0x23,
                "PAGEUP" => 0x21,
                "PAGEDOWN" => 0x22,
                t if t.len() == 1 && t.as_bytes()[0].is_ascii_alphanumeric() => {
                    t.as_bytes()[0] as u32
                }
                t if t.len() == 4
                    && t.starts_with("KEY")
                    && t.as_bytes()[3].is_ascii_uppercase() =>
                {
                    t.as_bytes()[3] as u32
                }
                t if t.len() == 6 && t.starts_with("DIGIT") && t.as_bytes()[5].is_ascii_digit() => {
                    t.as_bytes()[5] as u32
                }
                t if t.starts_with('F') => t[1..]
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=24).contains(n))
                    .map(|n| 0x6f + n)
                    .ok_or("Invalid function key")?,
                _ => return Err(format!("Unsupported hotkey key: {token}")),
            };
            if key.replace(vk).is_some() {
                return Err("Hotkey must contain exactly one key".into());
            }
        }
    }
    if modifiers == 0 {
        return Err("Hotkey requires Ctrl, Alt, Shift or Win".into());
    }
    Ok((modifiers | 0x4000, key.ok_or("Hotkey requires a key")?))
}

fn cf_html(fragment: &str) -> Vec<u8> {
    let template = "Version:1.0\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
    let before = "<html><body><!--StartFragment-->";
    let after = "<!--EndFragment--></body></html>";
    let start = template.len();
    let fragment_start = start + before.len();
    let fragment_end = fragment_start + fragment.len();
    format!("Version:1.0\r\nStartHTML:{start:010}\r\nEndHTML:{end:010}\r\nStartFragment:{fragment_start:010}\r\nEndFragment:{fragment_end:010}\r\n{before}{fragment}{after}\0", end=fragment_end+after.len()).into_bytes()
}

fn html_fragment(bytes: &[u8]) -> Option<String> {
    let header = String::from_utf8_lossy(bytes.get(..bytes.len().min(1024))?);
    let offset = |key: &str| -> Option<usize> {
        header
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .and_then(|s| s.trim().parse().ok())
    };
    let (start, end) = (offset("StartFragment:")?, offset("EndFragment:")?);
    if start > end || end - start > TEXT_LIMIT {
        return None;
    }
    Some(std::str::from_utf8(bytes.get(start..end)?).ok()?.to_owned())
}

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::*;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_clipboard_notifications_are_consumed_once_even_across_wrap() {
        let mut last=41;
        assert!(!consume_sequence(41,&mut last));
        assert!(consume_sequence(42,&mut last));
        assert!(!consume_sequence(42,&mut last));
        last=u32::MAX;
        assert!(consume_sequence(0,&mut last));
        assert!(!consume_sequence(0,&mut last));
    }
    #[test]
    fn hotkeys_require_one_key_and_a_modifier() {
        assert!(parse_hotkey("Ctrl+Shift+V").is_ok());
        assert!(parse_hotkey("Alt+Space").is_ok());
        assert!(parse_hotkey("Ctrl+Backquote").is_ok());
        assert_eq!(
            parse_hotkey("Control+KeyV").unwrap(),
            parse_hotkey("Ctrl+V").unwrap()
        );
        for bad in [
            "V",
            "Ctrl",
            "Ctrl+V+X",
            "Ctrl+Ctrl+V",
            "Ctrl+Unknown",
            "Ctrl+F25",
        ] {
            assert!(parse_hotkey(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn private_formats_are_case_insensitive_and_fail_closed() {
        for name in [
            "Clipboard Viewer Ignore",
            "ExcludeClipboardContentFromMonitorProcessing",
            "application/x-keepassxc",
            "com.agilebits.onepassword",
            "Bitwarden",
        ] {
            assert!(excluded_format(name));
            assert!(excluded_format(&name.to_uppercase()));
        }
        assert!(!excluded_format("HTML Format"));
        assert!(!excluded_format("PNG"));
    }
    #[test]
    fn privacy_dword_flags_distinguish_opt_out_and_explicit_allow() {
        assert_eq!(exclusion_flag(&[0, 0, 0, 0]).unwrap(), true);
        assert_eq!(exclusion_flag(&[1, 0, 0, 0]).unwrap(), false);
        assert!(exclusion_flag(&[1]).is_err());
        assert!(exclusion_flag(&[2, 0, 0, 0]).is_err());
    }
    #[test]
    fn paste_requires_same_nonzero_live_target_and_released_modifiers() {
        assert!(paste_allowed(42, 42, true, false));
        for (target, current, alive, held) in [
            (0, 0, true, false),
            (42, 0, true, false),
            (42, 43, true, false),
            (42, 42, false, false),
            (42, 42, true, true),
        ] {
            assert!(!paste_allowed(target, current, alive, held));
        }
    }
    #[test]
    fn html_offsets_count_utf8_bytes_and_extract_only_fragment() {
        let html = cf_html("<b>汉字 🥕</b>");
        assert_eq!(html_fragment(&html).unwrap(), "<b>汉字 🥕</b>");
        assert!(
            html_fragment(b"Version:1.0\r\nStartFragment:999999\r\nEndFragment:1\r\n").is_none()
        );
    }
    #[test]
    fn oversized_and_invalid_image_dimensions_are_rejected() {
        assert!(image_dimensions_ok(3840, 2160));
        assert!(image_dimensions_ok(4096, 4096));
        assert!(!image_dimensions_ok(4096, 4097));
        assert!(!image_dimensions_ok(0, 20));
        assert!(!image_dimensions_ok(u32::MAX, u32::MAX));
    }
}
