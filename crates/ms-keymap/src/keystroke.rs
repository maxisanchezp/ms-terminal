use std::fmt;
use std::str::FromStr;

/// A single key press with modifiers, e.g. `ctrl-shift-p`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Keystroke {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
    /// Lowercase key name: `"p"`, `"enter"`, `"up"`, `"f5"`, `"-"`.
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeystrokeParseError(pub String);

impl fmt::Display for KeystrokeParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid keystroke: {}", self.0)
    }
}

impl std::error::Error for KeystrokeParseError {}

impl FromStr for Keystroke {
    type Err = KeystrokeParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = |msg: &str| KeystrokeParseError(format!("{msg} in {s:?}"));
        let lower = s.to_lowercase();
        let (mods, key) = if lower == "-" {
            ("", "-")
        } else if let Some(prefix) = lower.strip_suffix("--") {
            (prefix, "-")
        } else if let Some((m, k)) = lower.rsplit_once('-') {
            (m, k)
        } else {
            ("", lower.as_str())
        };
        if key.is_empty() {
            return Err(err("missing key"));
        }
        let mut ks = Keystroke {
            ctrl: false,
            shift: false,
            alt: false,
            super_key: false,
            key: key.to_string(),
        };
        if !mods.is_empty() {
            for m in mods.split('-') {
                match m {
                    "ctrl" => ks.ctrl = true,
                    "shift" => ks.shift = true,
                    "alt" => ks.alt = true,
                    "super" => ks.super_key = true,
                    other => return Err(err(&format!("unknown modifier {other:?}"))),
                }
            }
        }
        Ok(ks)
    }
}

impl fmt::Display for Keystroke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, name) in [
            (self.ctrl, "ctrl"),
            (self.alt, "alt"),
            (self.shift, "shift"),
            (self.super_key, "super"),
        ] {
            if on {
                write!(f, "{name}-")?;
            }
        }
        f.write_str(&self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifiers_and_key() {
        let k: Keystroke = "ctrl-shift-p".parse().unwrap();
        assert!(k.ctrl && k.shift && !k.alt && !k.super_key);
        assert_eq!(k.key, "p");
    }
    #[test]
    fn modifier_order_is_irrelevant_and_case_insensitive() {
        assert_eq!(
            "Shift-Ctrl-P".parse::<Keystroke>().unwrap(),
            "ctrl-shift-p".parse().unwrap()
        );
    }
    #[test]
    fn minus_key() {
        assert_eq!("ctrl--".parse::<Keystroke>().unwrap().key, "-");
    }
    #[test]
    fn rejects_unknown_modifier() {
        assert!("hyper-p".parse::<Keystroke>().is_err());
    }
    #[test]
    fn rejects_empty_and_modifier_only() {
        assert!("".parse::<Keystroke>().is_err());
        assert!("ctrl-".parse::<Keystroke>().is_err());
    }
    #[test]
    fn display_is_canonical() {
        assert_eq!(
            "shift-ctrl-p".parse::<Keystroke>().unwrap().to_string(),
            "ctrl-shift-p"
        );
    }
}
