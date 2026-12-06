//! Stage 3: parse. A parsed save is a [`Document`]: either a JSON tree (keeping
//! key order and the file's indentation style) or a format-preserving INI model.

use lodestone_core::{Error, Locator, Result, Value};
use serde::Serialize;
use serde_json::Value as J;

use crate::ini::IniDoc;
use crate::jsonpath::{self, Seg};
use crate::sniff::Format;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indent {
    Compact,
    Spaces(usize),
    Tab,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JsonDoc {
    pub root: J,
    pub indent: Indent,
    pub crlf: bool,
    pub trailing_newline: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Document {
    Json(JsonDoc),
    Ini(IniDoc),
}

/// One scalar (or short scalar list) found in a save.
#[derive(Debug, Clone, PartialEq)]
pub struct Leaf {
    pub locator: Locator,
    /// The variable's own name (last key), used for tag suggestions.
    pub name: String,
    /// Human-readable location, e.g. `$.party.gold` or `[Game] Difficulty`.
    pub display: String,
    pub value: Value,
}

fn detect_indent(text: &str) -> Indent {
    let body = text.trim_end();
    if !body.contains('\n') {
        return Indent::Compact;
    }
    for line in body.lines().skip(1) {
        if line.starts_with('\t') {
            return Indent::Tab;
        }
        let n = line.len() - line.trim_start_matches(' ').len();
        if n > 0 {
            return Indent::Spaces(n);
        }
    }
    Indent::Spaces(2)
}

fn pretty(v: &J, indent: &str) -> Result<String> {
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    v.serialize(&mut ser)?;
    String::from_utf8(buf).map_err(|e| Error::Parse(e.to_string()))
}

impl Document {
    pub fn parse(format: Format, text: &str) -> Result<Document> {
        match format {
            Format::Json => {
                let root: J = serde_json::from_str(text)?;
                Ok(Document::Json(JsonDoc {
                    root,
                    indent: detect_indent(text),
                    crlf: text.contains("\r\n"),
                    trailing_newline: text.ends_with('\n'),
                }))
            }
            Format::Ini => Ok(Document::Ini(IniDoc::parse(text))),
            Format::Unknown => Err(Error::Unsupported("unrecognized save format".into())),
        }
    }

    pub fn serialize(&self) -> Result<String> {
        match self {
            Document::Json(j) => {
                let mut s = match j.indent {
                    Indent::Compact => serde_json::to_string(&j.root)?,
                    Indent::Spaces(n) => pretty(&j.root, &" ".repeat(n))?,
                    Indent::Tab => pretty(&j.root, "\t")?,
                };
                if j.crlf {
                    s = s.replace('\n', "\r\n");
                }
                if j.trailing_newline {
                    s.push_str(if j.crlf { "\r\n" } else { "\n" });
                }
                Ok(s)
            }
            Document::Ini(i) => Ok(i.to_text()),
        }
    }

    /// Same data, ignoring cosmetic style differences. Used by the verify stage.
    pub fn same_content(&self, other: &Document) -> bool {
        match (self, other) {
            (Document::Json(a), Document::Json(b)) => a.root == b.root,
            (Document::Ini(a), Document::Ini(b)) => a == b,
            _ => false,
        }
    }

    pub fn get(&self, loc: &Locator) -> Result<Value> {
        match (self, loc) {
            (Document::Json(j), Locator::Json { path, .. }) => {
                let segs = jsonpath::parse(path)?;
                let node = jsonpath::get(&j.root, &segs)
                    .ok_or_else(|| Error::NotFound(format!("JSON path {path}")))?;
                Ok(Value::from_json(node))
            }
            (Document::Ini(i), Locator::Ini { section, key, .. }) => {
                let raw = i
                    .get(section, key)
                    .ok_or_else(|| Error::NotFound(format!("INI key [{section}] {key}")))?;
                Ok(ini_text_to_value(raw))
            }
            (Document::Json(_), Locator::Ini { .. }) | (Document::Ini(_), Locator::Json { .. }) => {
                Err(Error::type_mismatch(
                    "a locator matching the file format",
                    loc.adapter_id(),
                ))
            }
            (_, other) => Err(Error::Unsupported(format!(
                "the save layer cannot resolve `{}` locators",
                other.adapter_id()
            ))),
        }
    }

    /// Replace the value at `loc`, returning the previous value. Never creates
    /// new fields: a missing path or key is an error.
    pub fn set(&mut self, loc: &Locator, new: &Value) -> Result<Value> {
        match (self, loc) {
            (Document::Json(j), Locator::Json { path, .. }) => {
                let segs = jsonpath::parse(path)?;
                if segs.is_empty() {
                    return Err(Error::Safety("refusing to replace the whole document".into()));
                }
                let node = jsonpath::get_mut(&mut j.root, &segs).ok_or_else(|| {
                    Error::NotFound(format!("JSON path {path} (refusing to create new fields)"))
                })?;
                let previous = Value::from_json(node);
                let replacement = merge_leaf(node, new)?;
                *node = replacement;
                Ok(previous)
            }
            (Document::Ini(i), Locator::Ini { section, key, .. }) => {
                let old_raw = i
                    .get(section, key)
                    .ok_or_else(|| {
                        Error::NotFound(format!(
                            "INI key [{section}] {key} (refusing to create new keys)"
                        ))
                    })?
                    .to_string();
                let new_raw = value_to_ini_text(&old_raw, new)?;
                let previous = ini_text_to_value(&old_raw);
                i.set_raw(section, key, &new_raw)?;
                Ok(previous)
            }
            (Document::Json(_), Locator::Ini { .. }) | (Document::Ini(_), Locator::Json { .. }) => {
                Err(Error::type_mismatch(
                    "a locator matching the file format",
                    loc.adapter_id(),
                ))
            }
            (_, other) => Err(Error::Unsupported(format!(
                "the save layer cannot resolve `{}` locators",
                other.adapter_id()
            ))),
        }
    }

    /// Every scalar (and every short list of scalars) in the document, up to `limit`.
    pub fn leaves(&self, limit: usize) -> Vec<Leaf> {
        let mut out = Vec::new();
        match self {
            Document::Json(j) => {
                let mut path: Vec<Seg> = Vec::new();
                walk_json(&j.root, &mut path, &mut out, limit);
            }
            Document::Ini(i) => {
                for e in i.entries() {
                    if out.len() >= limit {
                        break;
                    }
                    let display = if e.section.is_empty() {
                        e.key.clone()
                    } else {
                        format!("[{}] {}", e.section, e.key)
                    };
                    out.push(Leaf {
                        locator: Locator::Ini {
                            section: e.section.clone(),
                            key: e.key.clone(),
                            file: None,
                        },
                        name: e.key.clone(),
                        display,
                        value: ini_text_to_value(&e.value),
                    });
                }
            }
        }
        out
    }
}

// ---------------------------------------------------------------- JSON --

fn json_kind(v: &J) -> &'static str {
    match v {
        J::Null => "null",
        J::Bool(_) => "bool",
        J::Number(n) => {
            if n.is_f64() {
                "float"
            } else {
                "int"
            }
        }
        J::String(_) => "string",
        J::Array(_) => "array",
        J::Object(_) => "object",
    }
}

fn number_from_f64(f: f64) -> Result<J> {
    serde_json::Number::from_f64(f)
        .map(J::Number)
        .ok_or_else(|| Error::Parse(format!("cannot store {f} in JSON")))
}

/// Build the JSON node that replaces `old`, keeping the field's existing shape:
/// an integer field stays an integer, a float field stays a float.
fn merge_leaf(old: &J, new: &Value) -> Result<J> {
    match (old, new) {
        (J::Bool(_), Value::Bool(b)) => Ok(J::Bool(*b)),
        (J::Number(n), Value::Int(i)) => {
            if n.is_f64() {
                number_from_f64(*i as f64)
            } else {
                Ok(J::Number((*i).into()))
            }
        }
        (J::Number(n), Value::Float(f)) => {
            if n.is_f64() {
                number_from_f64(*f)
            } else if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.0e18 {
                Ok(J::Number((*f as i64).into()))
            } else {
                Err(Error::type_mismatch(
                    "integer (the existing field is an integer)",
                    format!("float {f}"),
                ))
            }
        }
        // Flags are often stored as 0/1 integers; keep them that way.
        (J::Number(n), Value::Bool(b)) if !n.is_f64() => Ok(J::Number(i64::from(*b).into())),
        (J::String(_), Value::Str(s)) => Ok(J::String(s.clone())),
        (J::Array(_), Value::List(_)) | (J::Object(_), Value::Map(_)) => new.to_json(),
        (J::Null, v) => v.to_json(),
        _ => Err(Error::type_mismatch(json_kind(old), new.type_name())),
    }
}

fn is_scalar(v: &J) -> bool {
    !v.is_object() && !v.is_array()
}

fn emit_leaf(v: &J, path: &[Seg], out: &mut Vec<Leaf>) {
    let name = path
        .iter()
        .rev()
        .find_map(|s| match s {
            Seg::Key(k) => Some(k.clone()),
            Seg::Index(_) => None,
        })
        .unwrap_or_default();
    let text = jsonpath::fmt_path(path);
    out.push(Leaf {
        locator: Locator::Json {
            path: text.clone(),
            file: None,
        },
        name,
        display: text,
        value: Value::from_json(v),
    });
}

fn walk_json(v: &J, path: &mut Vec<Seg>, out: &mut Vec<Leaf>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    match v {
        J::Object(m) => {
            for (k, child) in m {
                path.push(Seg::Key(k.clone()));
                walk_json(child, path, out, limit);
                path.pop();
            }
        }
        // A short list of scalars (e.g. an unlocked-gallery list) is one value.
        J::Array(a) if !a.is_empty() && a.len() <= 64 && a.iter().all(is_scalar) => {
            emit_leaf(v, path, out);
        }
        J::Array(a) => {
            for (i, child) in a.iter().enumerate() {
                path.push(Seg::Index(i));
                walk_json(child, path, out, limit);
                path.pop();
            }
        }
        scalar => emit_leaf(scalar, path, out),
    }
}

// ----------------------------------------------------------------- INI --

fn ini_bool_word(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => Some(true),
        "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// INI values are text; type them heuristically (the profile's declared type
/// is what ultimately counts).
fn ini_text_to_value(raw: &str) -> Value {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        return Value::Str(t[1..t.len() - 1].to_string());
    }
    if let Some(b) = ini_bool_word(t) {
        return Value::Bool(b);
    }
    if let Ok(i) = t.parse::<i64>() {
        return Value::Int(i);
    }
    let numeric_start = t
        .chars()
        .next()
        .map_or(false, |c| c.is_ascii_digit() || c == '-' || c == '+' || c == '.');
    if numeric_start {
        if let Ok(f) = t.parse::<f64>() {
            if f.is_finite() {
                return Value::Float(f);
            }
        }
    }
    Value::Str(t.to_string())
}

#[derive(Clone, Copy)]
enum BoolWords {
    TrueFalse,
    YesNo,
    OnOff,
    OneZero,
}

#[derive(Clone, Copy)]
enum BoolCase {
    Lower,
    Title,
    Upper,
}

/// Keep writing booleans the way the file already spells them (`yes`/`no`,
/// `On`/`Off`, `TRUE`/`FALSE`, `1`/`0`).
fn detect_bool_style(raw: &str) -> (BoolWords, BoolCase) {
    let t = raw.trim();
    let words = match t.to_ascii_lowercase().as_str() {
        "yes" | "no" => BoolWords::YesNo,
        "on" | "off" => BoolWords::OnOff,
        "1" | "0" => BoolWords::OneZero,
        _ => BoolWords::TrueFalse,
    };
    let case = if t.chars().any(|c| c.is_ascii_alphabetic()) {
        if t == t.to_ascii_uppercase() {
            BoolCase::Upper
        } else if t.chars().next().map_or(false, |c| c.is_ascii_uppercase()) {
            BoolCase::Title
        } else {
            BoolCase::Lower
        }
    } else {
        BoolCase::Lower
    };
    (words, case)
}

fn format_bool(b: bool, style: (BoolWords, BoolCase)) -> String {
    let (words, case) = style;
    let base = match (words, b) {
        (BoolWords::TrueFalse, true) => "true",
        (BoolWords::TrueFalse, false) => "false",
        (BoolWords::YesNo, true) => "yes",
        (BoolWords::YesNo, false) => "no",
        (BoolWords::OnOff, true) => "on",
        (BoolWords::OnOff, false) => "off",
        (BoolWords::OneZero, true) => "1",
        (BoolWords::OneZero, false) => "0",
    };
    match case {
        BoolCase::Lower => base.to_string(),
        BoolCase::Upper => base.to_ascii_uppercase(),
        BoolCase::Title => {
            let mut chars = base.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

fn value_to_ini_text(old_raw: &str, v: &Value) -> Result<String> {
    match v {
        Value::Bool(b) => Ok(format_bool(*b, detect_bool_style(old_raw))),
        Value::Int(i) => Ok(i.to_string()),
        Value::Float(f) => {
            if !f.is_finite() {
                return Err(Error::Parse(format!("cannot store {f} in an INI file")));
            }
            Ok(format!("{f:?}"))
        }
        Value::Str(s) => {
            if s.contains('\n') || s.contains('\r') {
                return Err(Error::Parse("INI values cannot contain line breaks".into()));
            }
            let old = old_raw.trim();
            let was_quoted = old.len() >= 2 && old.starts_with('"') && old.ends_with('"');
            if was_quoted {
                if s.contains('"') {
                    Err(Error::Parse(
                        "cannot store a double quote inside a quoted INI value".into(),
                    ))
                } else {
                    Ok(format!("\"{s}\""))
                }
            } else {
                Ok(s.clone())
            }
        }
        other => Err(Error::type_mismatch("a scalar", other.type_name())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_loc(p: &str) -> Locator {
        Locator::Json {
            path: p.into(),
            file: None,
        }
    }

    fn ini_loc(s: &str, k: &str) -> Locator {
        Locator::Ini {
            section: s.into(),
            key: k.into(),
            file: None,
        }
    }

    #[test]
    fn indent_detection() {
        assert_eq!(detect_indent("{\"a\":1}"), Indent::Compact);
        assert_eq!(detect_indent("{\n  \"a\": 1\n}\n"), Indent::Spaces(2));
        assert_eq!(detect_indent("{\n    \"a\": 1\n}\n"), Indent::Spaces(4));
        assert_eq!(detect_indent("{\n\t\"a\": 1\n}\n"), Indent::Tab);
    }

    #[test]
    fn json_style_survives_serialize() {
        for text in [
            "{\"a\":1,\"b\":[1,2]}",
            "{\n  \"a\": 1,\n  \"b\": [\n    1,\n    2\n  ]\n}\n",
            "{\n    \"a\": 1\n}",
            "{\n\t\"a\": 1\n}\n",
            "{\r\n  \"a\": 1\r\n}\r\n",
        ] {
            let d = Document::parse(Format::Json, text).unwrap();
            assert_eq!(d.serialize().unwrap(), text, "style lost for {text:?}");
        }
    }

    #[test]
    fn json_set_preserves_int_vs_float_shape() {
        let mut d = Document::parse(Format::Json, "{\"i\": 5, \"f\": 2.5, \"s\": \"x\", \"b\": true}").unwrap();
        d.set(&json_loc("i"), &Value::Float(7.0)).unwrap();
        d.set(&json_loc("f"), &Value::Int(3)).unwrap();
        assert_eq!(d.get(&json_loc("i")).unwrap(), Value::Int(7));
        assert_eq!(d.get(&json_loc("f")).unwrap(), Value::Float(3.0));
        // A fractional value would silently change an integer field into a float.
        assert!(d.set(&json_loc("i"), &Value::Float(7.5)).is_err());
        // Wrong kinds are rejected.
        assert!(d.set(&json_loc("s"), &Value::Int(1)).is_err());
        assert!(d.set(&json_loc("b"), &Value::Int(1)).is_err());
        // Missing paths are never created.
        assert!(d.set(&json_loc("nope"), &Value::Int(1)).is_err());
        assert!(d.set(&json_loc("$"), &Value::Int(1)).is_err());
    }

    #[test]
    fn json_flags_stored_as_integers_stay_integers() {
        let mut d = Document::parse(Format::Json, "{\"seen\": 0, \"ratio\": 0.5}").unwrap();
        d.set(&json_loc("seen"), &Value::Bool(true)).unwrap();
        assert_eq!(d.get(&json_loc("seen")).unwrap(), Value::Int(1));
        assert_eq!(d.serialize().unwrap(), "{\"seen\":1,\"ratio\":0.5}");
        // A float field is not a flag.
        assert!(d.set(&json_loc("ratio"), &Value::Bool(true)).is_err());
    }

    #[test]
    fn json_set_replaces_arrays_with_lists() {
        let mut d = Document::parse(Format::Json, "{\"cg\": [\"cg_01\"]}").unwrap();
        let new = Value::List(vec![Value::Str("cg_01".into()), Value::Str("cg_02".into())]);
        d.set(&json_loc("cg"), &new).unwrap();
        assert_eq!(d.get(&json_loc("cg")).unwrap(), new);
    }

    #[test]
    fn ini_typing_and_bool_style() {
        let text = "[Game]\nFullscreen = Yes\nName = \"Hero\"\nVol = 80\nRatio = 1.5\nFlag = 1\n";
        let mut d = Document::parse(Format::Ini, text).unwrap();
        assert_eq!(d.get(&ini_loc("Game", "Fullscreen")).unwrap(), Value::Bool(true));
        assert_eq!(d.get(&ini_loc("Game", "Name")).unwrap(), Value::Str("Hero".into()));
        assert_eq!(d.get(&ini_loc("Game", "Vol")).unwrap(), Value::Int(80));
        assert_eq!(d.get(&ini_loc("Game", "Ratio")).unwrap(), Value::Float(1.5));
        d.set(&ini_loc("Game", "Fullscreen"), &Value::Bool(false)).unwrap();
        d.set(&ini_loc("Game", "Name"), &Value::Str("Mira".into())).unwrap();
        d.set(&ini_loc("Game", "Flag"), &Value::Bool(false)).unwrap();
        let out = d.serialize().unwrap();
        assert!(out.contains("Fullscreen = No\n"), "{out}");
        assert!(out.contains("Name = \"Mira\"\n"), "{out}");
        assert!(out.contains("Flag = 0\n"), "{out}");
    }

    #[test]
    fn locators_for_the_wrong_format_are_rejected() {
        let d = Document::parse(Format::Json, "{\"a\":1}").unwrap();
        assert!(d.get(&ini_loc("A", "b")).is_err());
        let r = d.get(&Locator::RenpyStore { path: "store.x".into() });
        assert!(matches!(r, Err(Error::Unsupported(_))));
    }

    #[test]
    fn leaves_enumerate_scalars_and_short_lists() {
        let d = Document::parse(
            Format::Json,
            "{\"party\":{\"gold\":120},\"cg\":[\"a\",\"b\"],\"actors\":[{\"hp\":5}]}",
        )
        .unwrap();
        let leaves = d.leaves(100);
        let shown: Vec<(&str, &str)> = leaves
            .iter()
            .map(|l| (l.display.as_str(), l.name.as_str()))
            .collect();
        assert_eq!(
            shown,
            vec![("$.party.gold", "gold"), ("$.cg", "cg"), ("$.actors[0].hp", "hp")]
        );
        assert_eq!(leaves[1].value, Value::List(vec!["a".into(), "b".into()]));
    }
}
