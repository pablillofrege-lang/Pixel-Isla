//! Global hotkey chord parsing and formatting.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vkey: u16,
}

#[must_use]
pub fn parse(text: &str) -> Option<Chord> {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut win = false;
    let mut vkey = None;

    for part in text.split('+') {
        let token = part.trim();
        if token.is_empty() {
            return None;
        }
        let lower = token.to_lowercase();
        match lower.as_str() {
            "ctrl" => ctrl = true,
            "alt" => alt = true,
            "shift" | "mayús" => shift = true,
            "win" => win = true,
            key => {
                if vkey.is_some() {
                    return None;
                }
                vkey = Some(parse_key(key)?);
            }
        }
    }

    if !(ctrl || alt || win) {
        return None;
    }

    Some(Chord {
        ctrl,
        alt,
        shift,
        win,
        vkey: vkey?,
    })
}

fn parse_key(key: &str) -> Option<u16> {
    match key {
        "space" | "espacio" => Some(0x20),
        _ => {
            let bytes = key.as_bytes();
            if bytes.len() == 1 {
                let b = bytes[0];
                if b.is_ascii_lowercase() {
                    return Some(u16::from(b - b'a' + b'A'));
                }
                if b.is_ascii_digit() {
                    return Some(u16::from(b));
                }
            }
            if let Some(rest) = key.strip_prefix('f')
                && !rest.is_empty()
                && !rest.starts_with('0')
                && let Ok(num) = rest.parse::<u16>()
                && (1..=12).contains(&num)
            {
                return Some(0x70 + (num - 1));
            }
            None
        }
    }
}

impl Chord {
    #[must_use]
    pub fn with_shift(self) -> Option<Chord> {
        if self.shift {
            None
        } else {
            Some(Self {
                shift: true,
                ..self
            })
        }
    }

    #[must_use]
    pub fn label(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        if self.win {
            parts.push("Win".to_owned());
        }
        let key = match self.vkey {
            0x20 => "Space".to_owned(),
            0x30..=0x39 | 0x41..=0x5A => char::from(self.vkey as u8).to_string(),
            0x70..=0x7B => format!("F{}", self.vkey - 0x70 + 1),
            other => format!("0x{other:02X}"),
        };
        parts.push(key);
        parts.join("+")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_are_parsed_leniently() {
        let i = Chord {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            vkey: 0x49,
        };
        assert_eq!(parse("Ctrl+Alt+I"), Some(i));
        assert_eq!(parse(" ctrl + alt + i "), Some(i));
        assert_eq!(
            parse("Ctrl+Mayús+F5").map(|c| (c.shift, c.vkey)),
            Some((true, 0x74))
        );
        assert_eq!(parse("Ctrl+Alt+Espacio").map(|c| c.vkey), Some(0x20));
        assert_eq!(parse("Ctrl+Alt+Space").map(|c| c.vkey), Some(0x20));
        assert_eq!(
            parse("Win+Alt+7").map(|c| (c.win, c.vkey)),
            Some((true, 0x37))
        );
    }

    #[test]
    fn chords_need_a_real_modifier_and_one_key() {
        for invalid in [
            "",
            "I",
            "Shift+I",
            "Ctrl+Alt",
            "Ctrl+Alt+I+K",
            "Ctrl+Alt+Ñ",
            "Ctrl++I",
        ] {
            assert_eq!(parse(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn shift_is_added_once() -> Result<(), &'static str> {
        let base = parse("Ctrl+Alt+I").ok_or("base chord should parse")?;
        let shifted = base.with_shift();
        assert_eq!(
            shifted,
            Some(Chord {
                shift: true,
                ..base
            })
        );
        assert_eq!(shifted.and_then(Chord::with_shift), None);
        Ok(())
    }

    #[test]
    fn labels_parse_back() {
        for text in [
            "Ctrl+Alt+I",
            "Ctrl+Alt+K",
            "Ctrl+Alt+U",
            "Win+Shift+F12",
            "Ctrl+Alt+Space",
            "Alt+7",
        ] {
            let parsed = parse(text);
            assert!(parsed.is_some(), "{text}");
            if let Some(chord) = parsed {
                assert_eq!(parse(&chord.label()), Some(chord), "{text}");
            }
        }
    }
}
