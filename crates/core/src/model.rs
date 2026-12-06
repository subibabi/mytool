//! The entity → attribute → value model.
//!
//! Every cheatable thing in any game is an [`Attribute`] on an [`Entity`]. An
//! attribute has a semantic [`Tag`], a type, an optional range, a content
//! rating, and a [`Binding`] (where it lives + how to decode it + how it may
//! be written). Profiles are YAML documents that deserialize into [`Profile`].

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::locator::Locator;
use crate::value::{parse_bool_word, Value};
use crate::vault::sanitize_game;

// ---------------------------------------------------------------- tags --

pub const TAG_NAMESPACES: &[&str] = &[
    "currency",
    "stat",
    "flag",
    "unlock",
    "progress",
    "relationship",
    "inventory",
    "meta",
    "mechanic",
];

/// A dotted semantic tag such as `currency.soft` or `stat.mood.lust`. The first
/// segment must be one of [`TAG_NAMESPACES`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Tag(String);

impl Tag {
    pub fn new(s: impl Into<String>) -> Result<Tag> {
        let s = s.into();
        let ns = s.split('.').next().unwrap_or("");
        if !TAG_NAMESPACES.contains(&ns) {
            return Err(Error::Profile(format!(
                "unknown tag namespace in `{s}` (expected one of: {})",
                TAG_NAMESPACES.join(", ")
            )));
        }
        let well_formed = s.split('.').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        });
        if !well_formed {
            return Err(Error::Profile(format!("malformed tag `{s}`")));
        }
        Ok(Tag(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn namespace(&self) -> &str {
        self.0.split('.').next().unwrap_or("")
    }
}

impl TryFrom<String> for Tag {
    type Error = Error;
    fn try_from(s: String) -> Result<Tag> {
        Tag::new(s)
    }
}

impl From<Tag> for String {
    fn from(t: Tag) -> String {
        t.0
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// ------------------------------------------------------------- ratings --

/// Adult-rated attributes are hidden behind the adult label pack in UIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentRating {
    #[default]
    Everyone,
    Adult,
}

// ---------------------------------------------------------------- types --

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AttrType {
    Int,
    Float,
    Bool,
    Enum,
    Str,
    Set(Box<AttrType>),
    Map(Box<AttrType>, Box<AttrType>),
}

impl AttrType {
    /// Best-effort type for a value seen while enumerating a save.
    pub fn of(v: &Value) -> AttrType {
        match v {
            Value::Int(_) => AttrType::Int,
            Value::Float(_) => AttrType::Float,
            Value::Bool(_) => AttrType::Bool,
            Value::Str(_) | Value::Null => AttrType::Str,
            Value::List(items) => AttrType::Set(Box::new(
                items.first().map(AttrType::of).unwrap_or(AttrType::Str),
            )),
            Value::Map(m) => AttrType::Map(
                Box::new(AttrType::Str),
                Box::new(m.values().next().map(AttrType::of).unwrap_or(AttrType::Str)),
            ),
        }
    }
}

fn split_top_level(s: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => return Some((s[..i].trim(), s[i + 1..].trim())),
            _ => {}
        }
    }
    None
}

impl FromStr for AttrType {
    type Err = Error;

    fn from_str(s: &str) -> Result<AttrType> {
        let s = s.trim();
        if let Some(open) = s.find('<') {
            if !s.ends_with('>') {
                return Err(Error::Profile(format!("malformed type `{s}`")));
            }
            let head = s[..open].trim();
            let inner = &s[open + 1..s.len() - 1];
            match head {
                "set" => Ok(AttrType::Set(Box::new(inner.parse::<AttrType>()?))),
                "map" => {
                    let (k, v) = split_top_level(inner).ok_or_else(|| {
                        Error::Profile(format!("map type needs two parameters: `{s}`"))
                    })?;
                    Ok(AttrType::Map(
                        Box::new(k.parse::<AttrType>()?),
                        Box::new(v.parse::<AttrType>()?),
                    ))
                }
                other => Err(Error::Profile(format!("unknown generic type `{other}`"))),
            }
        } else {
            match s {
                "int" | "integer" => Ok(AttrType::Int),
                "float" | "number" | "double" => Ok(AttrType::Float),
                "bool" | "boolean" => Ok(AttrType::Bool),
                "enum" => Ok(AttrType::Enum),
                "string" | "str" => Ok(AttrType::Str),
                other => Err(Error::Profile(format!("unknown type `{other}`"))),
            }
        }
    }
}

impl fmt::Display for AttrType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AttrType::Int => f.write_str("int"),
            AttrType::Float => f.write_str("float"),
            AttrType::Bool => f.write_str("bool"),
            AttrType::Enum => f.write_str("enum"),
            AttrType::Str => f.write_str("string"),
            AttrType::Set(t) => write!(f, "set<{t}>"),
            AttrType::Map(k, v) => write!(f, "map<{k},{v}>"),
        }
    }
}

impl Serialize for AttrType {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for AttrType {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse::<AttrType>().map_err(serde::de::Error::custom)
    }
}

// -------------------------------------------------------------- binding --

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// How a raw stored value maps to the logical value the user sees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Codec {
    /// Stored as-is.
    Identity,
    /// Stored as an integer `round(logical * scale)`.
    FixedPoint { scale: f64 },
    /// Stored as an integer XOR-ed with `key`.
    Xor { key: i64 },
}

impl Default for Codec {
    fn default() -> Codec {
        Codec::Identity
    }
}

impl Codec {
    pub fn decode(&self, raw: Value) -> Result<Value> {
        match self {
            Codec::Identity => Ok(raw),
            Codec::FixedPoint { scale } => match raw.as_f64() {
                Some(x) => Ok(Value::Float(x / scale)),
                None => Err(Error::type_mismatch("number", raw.type_name())),
            },
            Codec::Xor { key } => match raw {
                Value::Int(i) => Ok(Value::Int(i ^ key)),
                other => Err(Error::type_mismatch("int", other.type_name())),
            },
        }
    }

    pub fn encode(&self, logical: Value) -> Result<Value> {
        match self {
            Codec::Identity => Ok(logical),
            Codec::FixedPoint { scale } => {
                let x = logical
                    .as_f64()
                    .ok_or_else(|| Error::type_mismatch("number", logical.type_name()))?;
                let scaled = (x * scale).round();
                if !scaled.is_finite() || scaled.abs() > 9.0e18 {
                    return Err(Error::OutOfRange {
                        value: x.to_string(),
                        min: "i64::MIN / scale".into(),
                        max: "i64::MAX / scale".into(),
                    });
                }
                Ok(Value::Int(scaled as i64))
            }
            Codec::Xor { key } => match logical {
                Value::Int(i) => Ok(Value::Int(i ^ key)),
                other => Err(Error::type_mismatch("int", other.type_name())),
            },
        }
    }
}

/// Constraints on writing an attribute.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WritePolicy {
    /// Clamp out-of-range writes into the range instead of rejecting them.
    pub clamp: bool,
    /// The value should be re-asserted continuously (memory adapters only).
    pub freeze: bool,
    /// The game must be restarted (or the save reloaded) to see the change.
    pub needs_restart: bool,
    /// Never write this attribute; read-only display.
    pub read_only: bool,
}

/// Locator + codec + write policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    #[serde(flatten)]
    pub locator: Locator,
    #[serde(default, skip_serializing_if = "is_default")]
    pub codec: Codec,
    #[serde(default, skip_serializing_if = "is_default")]
    pub policy: WritePolicy,
}

// ------------------------------------------------------------- universe --

/// The finite set of ids an unlock-style attribute ranges over, derived from
/// the game's own data. "Unlock all" writes the resolved universe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "from")]
pub enum Universe {
    /// Files under the game directory matching a glob (`*`, `**`, `?`);
    /// ids are file stems.
    #[serde(rename = "static.assets")]
    StaticAssets { glob: String },
    /// An explicit list.
    #[serde(rename = "static.list")]
    List { items: Vec<String> },
    /// `prefix` + zero-padded number for `start..=end`.
    #[serde(rename = "static.sequence")]
    Sequence {
        prefix: String,
        start: u32,
        end: u32,
        #[serde(default)]
        pad: usize,
    },
}

impl Universe {
    pub fn resolve(&self, root: &Path) -> Result<Vec<String>> {
        match self {
            Universe::List { items } => Ok(items.clone()),
            Universe::Sequence {
                prefix,
                start,
                end,
                pad,
            } => {
                if start > end {
                    return Err(Error::Profile(format!(
                        "sequence universe start {start} is after end {end}"
                    )));
                }
                if end - start > 1_000_000 {
                    return Err(Error::Safety("sequence universe is too large".into()));
                }
                Ok((*start..=*end)
                    .map(|n| format!("{prefix}{n:0width$}", width = *pad))
                    .collect())
            }
            Universe::StaticAssets { glob } => {
                let pattern: Vec<char> = glob.replace('\\', "/").chars().collect();
                let mut found = BTreeSet::new();
                let mut budget = 200_000usize;
                walk(root, root, 0, &pattern, &mut found, &mut budget)?;
                Ok(found.into_iter().collect())
            }
        }
    }
}

fn walk(
    root: &Path,
    dir: &Path,
    depth: usize,
    pattern: &[char],
    out: &mut BTreeSet<String>,
    budget: &mut usize,
) -> Result<()> {
    if depth > 16 {
        return Ok(());
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) if depth > 0 => return Ok(()),
        Err(e) => {
            return Err(Error::IoAt {
                path: dir.to_path_buf(),
                source: e,
            })
        }
    };
    for entry in entries {
        let entry = entry.at(dir)?;
        if *budget == 0 {
            return Err(Error::Safety(
                "too many files while resolving a universe".into(),
            ));
        }
        *budget -= 1;
        let path = entry.path();
        let file_type = entry.file_type().at(&path)?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            walk(root, &path, depth + 1, pattern, out, budget)?;
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path.as_path())
            .to_string_lossy()
            .replace('\\', "/");
        let rel_chars: Vec<char> = rel.chars().collect();
        if glob_match(pattern, &rel_chars) {
            if let Some(stem) = path.file_stem() {
                out.insert(stem.to_string_lossy().into_owned());
            }
        }
    }
    Ok(())
}

/// `*` matches within one path segment, `**` crosses `/`, `?` matches one char.
pub fn glob_match(pattern: &[char], text: &[char]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some(('*', rest)) => {
            let (rest, crosses) = match rest.first() {
                Some('*') => (&rest[1..], true),
                _ => (rest, false),
            };
            let mut i = 0;
            loop {
                if glob_match(rest, &text[i..]) {
                    return true;
                }
                if i < text.len() && (crosses || text[i] != '/') {
                    i += 1;
                } else {
                    return false;
                }
            }
        }
        Some(('?', rest)) => !text.is_empty() && text[0] != '/' && glob_match(rest, &text[1..]),
        Some((c, rest)) => !text.is_empty() && text[0] == *c && glob_match(rest, &text[1..]),
    }
}

// ------------------------------------------------------------ attribute --

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attribute {
    pub id: String,
    pub tag: Tag,
    #[serde(rename = "type")]
    pub ty: AttrType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, alias = "content_rating", skip_serializing_if = "is_default")]
    pub rating: ContentRating,
    /// Allowed values for `enum` attributes.
    #[serde(default, alias = "values", skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// For set-typed unlock attributes: what "unlock all" means.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub universe: Option<Universe>,
    pub bind: Binding,
}

fn fmt_num(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}

impl Attribute {
    /// Human label; adult-rated attributes stay masked unless the adult label
    /// pack is enabled.
    pub fn display_label(&self, show_adult: bool) -> String {
        if self.rating == ContentRating::Adult && !show_adult {
            return "(adult attribute)".to_string();
        }
        self.label.clone().unwrap_or_else(|| self.id.clone())
    }

    pub fn validate(&self, entity: &str) -> Result<()> {
        let name = format!("{entity}.{}", self.id);
        let bad = |msg: String| Error::Profile(format!("{name}: {msg}"));
        if self.id.is_empty() || self.id.contains('.') {
            return Err(bad("attribute ids must be non-empty and contain no `.`".into()));
        }
        if let Some([lo, hi]) = self.range {
            if !lo.is_finite() || !hi.is_finite() || lo > hi {
                return Err(bad(format!("invalid range [{lo}, {hi}]")));
            }
            if !matches!(self.ty, AttrType::Int | AttrType::Float) {
                return Err(bad("`range` only applies to int and float attributes".into()));
            }
        }
        if matches!(self.ty, AttrType::Enum) && self.options.is_empty() {
            return Err(bad("enum attributes need `options`".into()));
        }
        if self.universe.is_some() && !matches!(self.ty, AttrType::Set(_)) {
            return Err(bad("`universe` only applies to set<...> attributes".into()));
        }
        if let Codec::FixedPoint { scale } = &self.bind.codec {
            if !scale.is_finite() || *scale == 0.0 {
                return Err(bad("fixed_point scale must be finite and non-zero".into()));
            }
        }
        Ok(())
    }

    /// Convert a raw read value into this attribute's declared type.
    pub fn coerce(&self, v: Value) -> Result<Value> {
        self.coerce_as(&self.ty, v)
    }

    fn coerce_as(&self, ty: &AttrType, v: Value) -> Result<Value> {
        let mismatch = |got: &Value| Error::type_mismatch(ty.to_string(), got.type_name());
        match ty {
            AttrType::Int => match v {
                Value::Int(i) => Ok(Value::Int(i)),
                Value::Float(f) => Value::Float(f).as_i64().map(Value::Int).ok_or_else(|| {
                    Error::type_mismatch("int", format!("non-integral float {f}"))
                }),
                Value::Str(s) => s
                    .trim()
                    .parse::<i64>()
                    .map(Value::Int)
                    .map_err(|_| Error::type_mismatch("int", format!("string `{s}`"))),
                other => Err(mismatch(&other)),
            },
            AttrType::Float => match v {
                Value::Int(i) => Ok(Value::Float(i as f64)),
                Value::Float(f) => {
                    if f.is_finite() {
                        Ok(Value::Float(f))
                    } else {
                        Err(Error::type_mismatch("finite float", f.to_string()))
                    }
                }
                Value::Str(s) => match s.trim().parse::<f64>() {
                    Ok(f) if f.is_finite() => Ok(Value::Float(f)),
                    _ => Err(Error::type_mismatch("float", format!("string `{s}`"))),
                },
                other => Err(mismatch(&other)),
            },
            AttrType::Bool => match v {
                Value::Bool(b) => Ok(Value::Bool(b)),
                Value::Int(0) => Ok(Value::Bool(false)),
                Value::Int(1) => Ok(Value::Bool(true)),
                Value::Str(s) => parse_bool_word(&s)
                    .map(Value::Bool)
                    .ok_or_else(|| Error::type_mismatch("bool", format!("string `{s}`"))),
                other => Err(mismatch(&other)),
            },
            AttrType::Str => match v {
                Value::Str(s) => Ok(Value::Str(s)),
                Value::Int(i) => Ok(Value::Str(i.to_string())),
                Value::Float(f) => Ok(Value::Str(f.to_string())),
                other => Err(mismatch(&other)),
            },
            AttrType::Enum => match v {
                Value::Str(s) => {
                    if self.options.is_empty() || self.options.iter().any(|o| *o == s) {
                        return Ok(Value::Str(s));
                    }
                    if let Some(o) = self.options.iter().find(|o| o.eq_ignore_ascii_case(&s)) {
                        return Ok(Value::Str(o.clone()));
                    }
                    Err(Error::type_mismatch(
                        format!("one of [{}]", self.options.join(", ")),
                        format!("`{s}`"),
                    ))
                }
                other => Err(mismatch(&other)),
            },
            AttrType::Set(inner) => match v {
                Value::List(items) => {
                    let mut out: Vec<Value> = Vec::with_capacity(items.len());
                    for item in items {
                        let c = self.coerce_as(inner, item)?;
                        if !out.contains(&c) {
                            out.push(c);
                        }
                    }
                    Ok(Value::List(out))
                }
                other => Err(mismatch(&other)),
            },
            AttrType::Map(_, value_ty) => match v {
                Value::Map(m) => {
                    let mut out = BTreeMap::new();
                    for (k, val) in m {
                        out.insert(k, self.coerce_as(value_ty, val)?);
                    }
                    Ok(Value::Map(out))
                }
                other => Err(mismatch(&other)),
            },
        }
    }

    /// Parse user input (a CLI argument) according to the declared type.
    pub fn parse_input(&self, s: &str) -> Result<Value> {
        let t = s.trim();
        let raw = match &self.ty {
            AttrType::Set(_) | AttrType::Map(_, _) => {
                if t.starts_with('[') || t.starts_with('{') {
                    Value::from_json(&serde_json::from_str::<serde_json::Value>(t)?)
                } else if matches!(self.ty, AttrType::Set(_)) {
                    Value::List(
                        t.split(',')
                            .map(str::trim)
                            .filter(|x| !x.is_empty())
                            .map(|x| Value::Str(x.to_string()))
                            .collect(),
                    )
                } else {
                    return Err(Error::Parse(
                        "map values must be given as a JSON object".into(),
                    ));
                }
            }
            _ => Value::Str(t.to_string()),
        };
        self.coerce(raw)
    }

    pub fn check_range(&self, v: &Value) -> Result<()> {
        if let (Some([lo, hi]), Some(x)) = (self.range, v.as_f64()) {
            if x < lo || x > hi {
                return Err(Error::OutOfRange {
                    value: v.to_string(),
                    min: fmt_num(lo),
                    max: fmt_num(hi),
                });
            }
        }
        Ok(())
    }

    /// Clamp a numeric value into the declared range (no-op without a range).
    pub fn clamp(&self, v: Value) -> Value {
        let Some([lo, hi]) = self.range else {
            return v;
        };
        match v {
            Value::Int(i) => {
                let lo_i = lo.ceil() as i64;
                let hi_i = hi.floor() as i64;
                if lo_i > hi_i {
                    Value::Int(i)
                } else {
                    Value::Int(i.max(lo_i).min(hi_i))
                }
            }
            Value::Float(f) => Value::Float(f.max(lo).min(hi)),
            other => other,
        }
    }
}

// --------------------------------------------------------------- entity --

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntityKind {
    #[default]
    Player,
    Npc,
    Faction,
    Item,
    Global,
    Collection,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    pub id: String,
    #[serde(default)]
    pub kind: EntityKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub attributes: Vec<Attribute>,
}

// -------------------------------------------------------------- profile --

/// A per-game (and per-build) description of what can be cheated and where it lives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    /// `engine/name@build-hash`; the part before `@` keys backups.
    pub profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(default)]
    pub entities: Vec<Entity>,
}

impl Profile {
    pub fn from_yaml_str(s: &str) -> Result<Profile> {
        let p: Profile = serde_yaml::from_str(s)?;
        p.validate()?;
        Ok(p)
    }

    pub fn from_path(path: &Path) -> Result<Profile> {
        let text = std::fs::read_to_string(path).at(path)?;
        Profile::from_yaml_str(&text)
    }

    pub fn to_yaml(&self) -> Result<String> {
        Ok(serde_yaml::to_string(self)?)
    }

    /// Directory-safe key used for this game's backups and journal entries.
    pub fn game_key(&self) -> String {
        let base = self.profile.split('@').next().unwrap_or(&self.profile);
        sanitize_game(base)
    }

    pub fn attributes<'a>(&'a self) -> impl Iterator<Item = (&'a Entity, &'a Attribute)> + 'a {
        self.entities
            .iter()
            .flat_map(|e| e.attributes.iter().map(move |a| (e, a)))
    }

    /// Resolve `entity.attribute`, or a bare attribute id if it is unique.
    pub fn resolve(&self, spec: &str) -> Result<(&Entity, &Attribute)> {
        if let Some((e, a)) = spec.split_once('.') {
            if let Some(ent) = self.entities.iter().find(|x| x.id == e) {
                if let Some(attr) = ent.attributes.iter().find(|x| x.id == a) {
                    return Ok((ent, attr));
                }
            }
        }
        let matches: Vec<(&Entity, &Attribute)> =
            self.attributes().filter(|(_, a)| a.id == spec).collect();
        match matches.len() {
            1 => Ok(matches[0]),
            0 => Err(Error::NotFound(format!(
                "attribute `{spec}` in profile `{}`",
                self.profile
            ))),
            _ => Err(Error::Profile(format!(
                "`{spec}` is ambiguous; use <entity>.<attribute> (candidates: {})",
                matches
                    .iter()
                    .map(|(e, a)| format!("{}.{}", e.id, a.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.profile.trim().is_empty() {
            return Err(Error::Profile("`profile` id must not be empty".into()));
        }
        let mut entity_ids = HashSet::new();
        for e in &self.entities {
            if e.id.is_empty() || e.id.contains('.') {
                return Err(Error::Profile(format!(
                    "entity id `{}` must be non-empty and contain no `.`",
                    e.id
                )));
            }
            if !entity_ids.insert(e.id.as_str()) {
                return Err(Error::Profile(format!("duplicate entity id `{}`", e.id)));
            }
            let mut attr_ids = HashSet::new();
            for a in &e.attributes {
                a.validate(&e.id)?;
                if !attr_ids.insert(a.id.as_str()) {
                    return Err(Error::Profile(format!(
                        "duplicate attribute `{}.{}`",
                        e.id, a.id
                    )));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attr_type_parse_and_display() {
        let t: AttrType = "set<string>".parse().unwrap();
        assert_eq!(t, AttrType::Set(Box::new(AttrType::Str)));
        assert_eq!(t.to_string(), "set<string>");
        let m: AttrType = "map<string, int>".parse().unwrap();
        assert_eq!(m.to_string(), "map<string,int>");
        assert!("set<".parse::<AttrType>().is_err());
        assert!("quux".parse::<AttrType>().is_err());
    }

    #[test]
    fn tag_namespaces_are_enforced() {
        assert!(Tag::new("currency.soft").is_ok());
        assert!(Tag::new("stat.mood.lust").is_ok());
        assert!(Tag::new("bogus.thing").is_err());
        assert!(Tag::new("stat..x").is_err());
    }

    #[test]
    fn glob_semantics() {
        let m = |p: &str, t: &str| {
            let p: Vec<char> = p.chars().collect();
            let t: Vec<char> = t.chars().collect();
            glob_match(&p, &t)
        };
        assert!(m("images/cg_*", "images/cg_01.png"));
        assert!(!m("images/cg_*", "images/sub/cg_01.png"));
        assert!(m("images/**/cg_*", "images/sub/deep/cg_01.png"));
        assert!(m("a?c", "abc"));
        assert!(!m("a?c", "a/c"));
    }

    fn int_attr(range: Option<[f64; 2]>) -> Attribute {
        Attribute {
            id: "gold".into(),
            tag: Tag::new("currency.soft").unwrap(),
            ty: AttrType::Int,
            range,
            step: None,
            label: None,
            rating: ContentRating::Everyone,
            options: vec![],
            universe: None,
            bind: Binding {
                locator: Locator::RenpyStore { path: "store.gold".into() },
                codec: Codec::Identity,
                policy: WritePolicy::default(),
            },
        }
    }

    #[test]
    fn coerce_and_range() {
        let a = int_attr(Some([0.0, 100.0]));
        assert_eq!(a.coerce(Value::Str("42".into())).unwrap(), Value::Int(42));
        assert_eq!(a.coerce(Value::Float(7.0)).unwrap(), Value::Int(7));
        assert!(a.coerce(Value::Float(7.5)).is_err());
        assert!(a.check_range(&Value::Int(101)).is_err());
        assert_eq!(a.clamp(Value::Int(101)), Value::Int(100));
        assert_eq!(a.clamp(Value::Int(-5)), Value::Int(0));
    }

    #[test]
    fn codecs_roundtrip() {
        let fp = Codec::FixedPoint { scale: 100.0 };
        assert_eq!(fp.encode(Value::Float(1.5)).unwrap(), Value::Int(150));
        assert_eq!(fp.decode(Value::Int(150)).unwrap(), Value::Float(1.5));
        let x = Codec::Xor { key: 0x5A };
        let enc = x.encode(Value::Int(1000)).unwrap();
        assert_ne!(enc, Value::Int(1000));
        assert_eq!(x.decode(enc).unwrap(), Value::Int(1000));
    }
}
