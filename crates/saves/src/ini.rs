//! A format-preserving INI model.
//!
//! Every line keeps its exact bytes (comments, blank lines, spacing around `=`,
//! line endings, unknown lines). Editing a value rewrites only that value, so an
//! unedited file serializes back byte-for-byte.
//!
//! Inline comments are deliberately *not* parsed: a value runs to the end of the
//! line, so a `;` inside a value is never misread as a comment.

use lodestone_core::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// Blank, comment, or unrecognized line, kept verbatim.
    Raw(String),
    Section { raw: String, name: String },
    Pair {
        /// Everything up to the start of the value (leading space, key, `=`, space).
        prefix: String,
        key: String,
        value: String,
        /// Trailing whitespace after the value.
        suffix: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    kind: Kind,
    /// `"\n"`, `"\r\n"`, or `""` for a final line without a terminator.
    eol: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IniDoc {
    lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IniEntry {
    pub section: String,
    pub key: String,
    pub value: String,
}

fn classify(content: &str) -> Kind {
    let t = content.trim();
    if t.is_empty() || t.starts_with(';') || t.starts_with('#') {
        return Kind::Raw(content.to_string());
    }
    if t.len() >= 2 && t.starts_with('[') && t.ends_with(']') {
        return Kind::Section {
            raw: content.to_string(),
            name: t[1..t.len() - 1].trim().to_string(),
        };
    }
    if let Some(eq) = content.find('=') {
        let key = content[..eq].trim();
        if !key.is_empty() {
            let rest = &content[eq + 1..];
            let value = rest.trim();
            if value.is_empty() {
                return Kind::Pair {
                    prefix: content[..=eq].to_string(),
                    key: key.to_string(),
                    value: String::new(),
                    suffix: rest.to_string(),
                };
            }
            let lead = rest.len() - rest.trim_start().len();
            let value_end = rest.trim_end().len();
            return Kind::Pair {
                prefix: content[..eq + 1 + lead].to_string(),
                key: key.to_string(),
                value: value.to_string(),
                suffix: rest[value_end..].to_string(),
            };
        }
    }
    Kind::Raw(content.to_string())
}

impl IniDoc {
    pub fn parse(text: &str) -> IniDoc {
        let mut lines = Vec::new();
        for chunk in text.split_inclusive('\n') {
            let (content, eol) = if let Some(c) = chunk.strip_suffix("\r\n") {
                (c, "\r\n")
            } else if let Some(c) = chunk.strip_suffix('\n') {
                (c, "\n")
            } else {
                (chunk, "")
            };
            lines.push(Line {
                kind: classify(content),
                eol: eol.to_string(),
            });
        }
        IniDoc { lines }
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for l in &self.lines {
            match &l.kind {
                Kind::Raw(s) => out.push_str(s),
                Kind::Section { raw, .. } => out.push_str(raw),
                Kind::Pair {
                    prefix,
                    value,
                    suffix,
                    ..
                } => {
                    out.push_str(prefix);
                    out.push_str(value);
                    out.push_str(suffix);
                }
            }
            out.push_str(&l.eol);
        }
        out
    }

    /// Exact match wins; otherwise fall back to a case-insensitive match (Windows
    /// INI APIs are case-insensitive).
    fn find_pair(&self, section: &str, key: &str) -> Option<usize> {
        for case_insensitive in [false, true] {
            let same = |a: &str, b: &str| {
                if case_insensitive {
                    a.eq_ignore_ascii_case(b)
                } else {
                    a == b
                }
            };
            let mut current = "";
            for (i, l) in self.lines.iter().enumerate() {
                match &l.kind {
                    Kind::Section { name, .. } => current = name.as_str(),
                    Kind::Pair { key: k, .. } => {
                        if same(current, section) && same(k, key) {
                            return Some(i);
                        }
                    }
                    Kind::Raw(_) => {}
                }
            }
        }
        None
    }

    /// The raw value text (quotes and all) of the first matching key.
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        let i = self.find_pair(section, key)?;
        match &self.lines[i].kind {
            Kind::Pair { value, .. } => Some(value.as_str()),
            _ => None,
        }
    }

    /// Replace the raw value text. Returns the old raw text. Never creates keys.
    pub fn set_raw(&mut self, section: &str, key: &str, new_value: &str) -> Result<String> {
        if new_value.contains('\n') || new_value.contains('\r') {
            return Err(Error::Parse("INI values cannot contain line breaks".into()));
        }
        let i = self.find_pair(section, key).ok_or_else(|| {
            Error::NotFound(format!(
                "INI key [{section}] {key} (refusing to create new keys)"
            ))
        })?;
        match &mut self.lines[i].kind {
            Kind::Pair { value, .. } => Ok(std::mem::replace(value, new_value.to_string())),
            _ => Err(Error::Parse("internal error: line is not a key/value pair".into())),
        }
    }

    pub fn entries(&self) -> Vec<IniEntry> {
        let mut current = String::new();
        let mut out = Vec::new();
        for l in &self.lines {
            match &l.kind {
                Kind::Section { name, .. } => current = name.clone(),
                Kind::Pair { key, value, .. } => out.push(IniEntry {
                    section: current.clone(),
                    key: key.clone(),
                    value: value.clone(),
                }),
                Kind::Raw(_) => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "; settings\n\n[Game]\nDifficulty = normal\n  Fullscreen=yes  \nMusicVolume =   80\nEmpty =\nURL = http://x/?a=b;c\n\n[Cheats]\nDebugMenu = false\n";

    #[test]
    fn unedited_file_is_byte_exact() {
        assert_eq!(IniDoc::parse(SAMPLE).to_text(), SAMPLE);
        let crlf = SAMPLE.replace('\n', "\r\n");
        assert_eq!(IniDoc::parse(&crlf).to_text(), crlf);
        let no_final_newline = SAMPLE.trim_end();
        assert_eq!(IniDoc::parse(no_final_newline).to_text(), no_final_newline);
        let mixed = "[A]\r\nx=1\ny=2\r\n";
        assert_eq!(IniDoc::parse(mixed).to_text(), mixed);
    }

    #[test]
    fn lookup_and_values() {
        let d = IniDoc::parse(SAMPLE);
        assert_eq!(d.get("Game", "Difficulty"), Some("normal"));
        assert_eq!(d.get("Game", "Fullscreen"), Some("yes"));
        assert_eq!(d.get("Game", "MusicVolume"), Some("80"));
        assert_eq!(d.get("Game", "Empty"), Some(""));
        assert_eq!(d.get("Game", "URL"), Some("http://x/?a=b;c"));
        assert_eq!(d.get("Cheats", "DebugMenu"), Some("false"));
        // Case-insensitive fallback.
        assert_eq!(d.get("game", "difficulty"), Some("normal"));
        assert_eq!(d.get("Game", "Nope"), None);
        assert_eq!(d.get("Cheats", "Difficulty"), None);
    }

    #[test]
    fn edit_touches_only_the_value() {
        let mut d = IniDoc::parse(SAMPLE);
        let old = d.set_raw("Game", "MusicVolume", "55").unwrap();
        assert_eq!(old, "80");
        let new_text = d.to_text();
        assert_eq!(new_text, SAMPLE.replace("MusicVolume =   80", "MusicVolume =   55"));
        // Trailing whitespace and odd indentation on neighbours survive.
        let mut d2 = IniDoc::parse(SAMPLE);
        d2.set_raw("Game", "Fullscreen", "no").unwrap();
        assert!(d2.to_text().contains("  Fullscreen=no  \n"));
    }

    #[test]
    fn edit_of_empty_value_and_reparse_idempotence() {
        let mut d = IniDoc::parse(SAMPLE);
        d.set_raw("Game", "Empty", "5").unwrap();
        assert_eq!(d.get("Game", "Empty"), Some("5"));
        let again = IniDoc::parse(&d.to_text());
        assert_eq!(again, d);
    }

    #[test]
    fn refuses_unknown_keys_and_newlines() {
        let mut d = IniDoc::parse(SAMPLE);
        assert!(d.set_raw("Game", "Brand New", "1").is_err());
        assert!(d.set_raw("Game", "Difficulty", "a\nb").is_err());
    }

    #[test]
    fn global_keys_before_any_section() {
        let d = IniDoc::parse("Version=3\n[A]\nx=1\n");
        assert_eq!(d.get("", "Version"), Some("3"));
        assert_eq!(d.get("A", "Version"), None);
        let entries = d.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].section, "");
    }
}
