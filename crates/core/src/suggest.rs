//! Heuristic tag suggestions for unnamed values found while enumerating a save.
//! These only *suggest*; a human (or a profile) confirms the tag.

use crate::model::Tag;

/// Split an identifier into lowercase tokens on non-alphanumerics and camelCase
/// boundaries: `hp_max` -> [hp, max], `affectionLevel` -> [affection, level].
pub fn tokens(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

const RULES: &[(&str, &str)] = &[
    // currency & resources
    ("gold", "currency.soft"),
    ("money", "currency.soft"),
    ("coins", "currency.soft"),
    ("coin", "currency.soft"),
    ("cash", "currency.soft"),
    ("credits", "currency.soft"),
    ("gems", "currency.premium"),
    ("gem", "currency.premium"),
    ("diamonds", "currency.premium"),
    ("crystals", "currency.premium"),
    ("energy", "currency.energy"),
    ("stamina", "currency.energy"),
    ("tickets", "currency.ticket"),
    ("tokens", "currency.token"),
    // character stats
    ("exp", "stat.exp"),
    ("xp", "stat.exp"),
    ("experience", "stat.exp"),
    ("level", "stat.level"),
    ("lvl", "stat.level"),
    ("hp", "stat.hp"),
    ("health", "stat.hp"),
    ("mp", "stat.mp"),
    ("mana", "stat.mp"),
    ("sp", "stat.sp"),
    ("strength", "stat.strength"),
    ("agility", "stat.agility"),
    ("intelligence", "stat.intelligence"),
    ("charisma", "stat.charisma"),
    ("luck", "stat.luck"),
    ("lust", "stat.mood.lust"),
    ("arousal", "stat.mood.arousal"),
    ("corruption", "stat.alignment.corruption"),
    ("purity", "stat.alignment.purity"),
    // relationships
    ("affection", "relationship.affection"),
    ("love", "relationship.affection"),
    ("trust", "relationship.trust"),
    ("submission", "relationship.submission"),
    ("reputation", "relationship.reputation"),
    // progression
    ("chapter", "progress.chapter"),
    ("day", "progress.day"),
    ("quest", "progress.quest"),
    // unlocks & meta
    ("gallery", "unlock.gallery"),
    ("cg", "unlock.gallery.cg"),
    ("scene", "unlock.scene"),
    ("scenes", "unlock.scene"),
    ("difficulty", "meta.difficulty"),
    ("debug", "meta.debug_menu"),
    ("achievement", "meta.achievement"),
    // mechanics
    ("speed", "mechanic.speed"),
    ("cooldown", "mechanic.cooldown"),
    ("encounter", "mechanic.encounter_rate"),
];

/// Suggest a tag for a variable called `name`. Booleans with no better match
/// fall back to `flag.misc`.
pub fn suggest_tag(name: &str, is_bool: bool) -> Option<Tag> {
    let toks = tokens(name);
    for t in &toks {
        if let Some((_, tag)) = RULES.iter().find(|(k, _)| *k == t.as_str()) {
            return Tag::new(*tag).ok();
        }
    }
    if is_bool {
        return Tag::new("flag.misc").ok();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_snake_and_camel() {
        assert_eq!(tokens("hp_max"), vec!["hp", "max"]);
        assert_eq!(tokens("affectionLevel"), vec!["affection", "level"]);
        assert_eq!(tokens("$.party.gold"), vec!["party", "gold"]);
    }

    #[test]
    fn suggests_known_names() {
        let t = |n: &str, b: bool| suggest_tag(n, b).map(|t| t.to_string());
        assert_eq!(t("gold", false).as_deref(), Some("currency.soft"));
        assert_eq!(t("npc_corruption", false).as_deref(), Some("stat.alignment.corruption"));
        assert_eq!(t("hp_max", false).as_deref(), Some("stat.hp"));
        assert_eq!(t("met", true).as_deref(), Some("flag.misc"));
        assert_eq!(t("whatever", false), None);
    }

    #[test]
    fn all_rule_tags_are_valid() {
        for (_, tag) in RULES {
            assert!(Tag::new(*tag).is_ok(), "bad rule tag {tag}");
        }
    }
}
