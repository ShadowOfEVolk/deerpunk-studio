//! Component icons for the entity inspector. The server registers an icon
//! per component (`icon` + `icon_color` on the component snapshot — the
//! `components.schema` fields of the darkdemo-lib protocol): `icon` is a
//! Font Awesome solid name (`"cube"`, `"fa-skull"`), drawn from the embedded
//! [`crate::fa`] font in `icon_color` (`#rrggbb`, default gray). Components
//! the server does not describe — or names FA does not know — fall back to
//! the built-in set below, anything else to a neutral placeholder.

use gpui_kit::*;

use crate::fa;

/// Wire icon name → FA6 solid codepoint (the reference inspector's name
/// map). Keys are lowercase and carry no `fa-` prefix: [`fa_glyph`]
/// normalizes lookups.
pub(crate) const FA_NAMES: &[(&str, char)] = &[
    ("skull", '\u{f54c}'),
    ("user", '\u{f007}'),
    ("robot", '\u{f544}'),
    ("dragon", '\u{f6d5}'),
    ("bolt", '\u{f0e7}'),
    ("bolt-lightning", '\u{e0b7}'),
    ("cube", '\u{f1b2}'),
    ("person", '\u{f183}'),
    ("helicopter", '\u{f533}'),
    ("gun", '\u{e19b}'),
    ("crosshairs", '\u{f05b}'),
    ("explosion", '\u{e4e9}'),
    ("heart", '\u{f004}'),
    ("shield", '\u{f132}'),
    ("eye", '\u{f06e}'),
    ("ghost", '\u{f6e2}'),
    ("skull-crossbones", '\u{f714}'),
    ("radiation", '\u{f7b9}'),
    ("key", '\u{f084}'),
    ("door-open", '\u{f52b}'),
    ("lightbulb", '\u{f0eb}'),
    ("wrench", '\u{f0ad}'),
    ("cog", fa::GEAR),
    ("gear", fa::GEAR),
    ("database", fa::DATABASE),
    ("server", '\u{f233}'),
    ("satellite-dish", '\u{f7c0}'),
    ("map-marker", '\u{f3c5}'),
    ("bullseye", '\u{f140}'),
    ("fire", '\u{f06d}'),
    ("water", '\u{f773}'),
    ("snowflake", '\u{f2dc}'),
    ("cloud", '\u{f0c2}'),
    ("circle", '\u{f111}'),
    ("square", '\u{f0c8}'),
    ("triangle-exclamation", '\u{f071}'),
    ("circle-exclamation", fa::CIRCLE_EXCLAMATION),
    ("check", fa::CHECK),
    ("xmark", '\u{f00d}'),
    ("info", '\u{f129}'),
    ("lock", '\u{f023}'),
    ("arrow-up", '\u{f062}'),
    ("arrows-up-down", '\u{f07d}'),
    ("up-right-and-down-left-from-center", '\u{f424}'),
    ("play", fa::PLAY),
    ("stop", fa::STOP),
    ("bug", '\u{f188}'),
    ("bomb", '\u{f1e2}'),
    ("globe", '\u{f0ac}'),
    ("music", '\u{f001}'),
    ("sun", '\u{f185}'),
    // Legacy spellings the reference map resolves to the cube.
    ("pr", '\u{f1b2}'),
    ("prop", '\u{f1b2}'),
];

/// Built-in icons (SVG path in a 16×16 viewBox) for the slugs the mock
/// ships art for.
const BUILTIN: &[(&str, &str)] = &[
    (
        "TransformComponent",
        "M8 1 5 4h2v3H4V5L1 8l3 3V9h3v3H5l3 3 3-3H9V9h3v2l3-3-3-3v2H9V4h2Z",
    ),
    (
        "NetworkEntity",
        "M5 1h6v5H9v2h5v2h2v5h-6v-5h2V9H4v1h2v5H0v-5h2V8h5V6H5Z",
    ),
    (
        "PrefabId",
        "M8 0 15 4v8l-7 4-7-4V4Zm0 2L3 5l5 3 5-3Zm-5 5v4l4 2V9Zm6 2v4l4-2V7Z",
    ),
    (
        "Worldspawn",
        "M1 1h7l7 7-7 7-7-7Zm4 2a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3",
    ),
    (
        "WorldTransformComponent",
        "M8 0a8 8 0 1 0 0 16A8 8 0 0 0 8 0ZM3 4h3L5 7H2Zm0 8-1-3h3l1 3Zm5 2-2-5h4Zm0-12 2 5H6Zm5 2 1 3h-3l-1-3Zm0 8h-3l1-3h3Z",
    ),
    (
        "NetworkInterp",
        "M0 7h3V2h6v10h3V7h4v2h-2v5H7V4H5v5H0Z",
    ),
];

const PLACEHOLDER: &str =
    "M3 2h10a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1Zm3 3v6h4V5Z";

/// Tint of an FA glyph the server left uncolored.
const GLYPH_COLOR: &str = "#9ca3af";
/// Tint of a built-in icon outside every named family.
const NEUTRAL: &str = "#a5adba";

/// The FA glyph a server-registered icon name stands for: case-insensitive,
/// with or without the `fa-` prefix; `None` when FA does not know the name
/// (or there is no name).
fn fa_glyph(name: &str) -> Option<char> {
    let name = name.strip_prefix("fa-").unwrap_or(name);
    let name = if name.len() >= 3 && name[..3].eq_ignore_ascii_case("fa-") {
        &name[3..]
    } else {
        name
    };
    FA_NAMES
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, code)| *code)
}

/// `#rrggbb` / `#rrggbbaa` → color; anything else is `None`.
fn hex(s: &str) -> Option<Hsla> {
    let digits = s.strip_prefix('#').unwrap_or(s);
    let n = u32::from_str_radix(digits, 16).ok()?;
    let (rgb, a) = match digits.len() {
        6 => (n, 1.),
        8 => (n >> 8, (n & 0xff) as f32 / 255.),
        _ => return None,
    };
    Some(
        Rgba {
            r: ((rgb >> 16) & 0xff) as f32 / 255.,
            g: ((rgb >> 8) & 0xff) as f32 / 255.,
            b: (rgb & 0xff) as f32 / 255.,
            a,
        }
        .into(),
    )
}

/// Tint of a built-in icon by component family.
fn builtin_color(slug: &str) -> &'static str {
    if slug.starts_with("Network") {
        "#8eb8ec"
    } else if slug == "PrefabId" {
        "#dfb779"
    } else if slug.contains("Transform") {
        "#bda4eb"
    } else {
        NEUTRAL
    }
}

/// A 14×14 component icon: the server-registered FA glyph in
/// `icon_color`, else the built-in path for known slugs, else the
/// placeholder.
pub fn component_icon(slug: &str, icon: Option<&str>, color: Option<&str>) -> AnyElement {
    if let Some(code) = icon.and_then(fa_glyph) {
        return div()
            .flex_shrink_0()
            .text_color(color.and_then(hex).unwrap_or_else(|| hex(GLYPH_COLOR).expect("literal")))
            .child(fa::sized(code, px(14.)))
            .into_any_element();
    }
    let builtin = BUILTIN.iter().find(|(name, _)| *name == slug).map(|(_, d)| *d);
    let d = builtin.unwrap_or(PLACEHOLDER);
    let color = builtin.map(|_| builtin_color(slug)).unwrap_or(NEUTRAL);
    let markup = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><path fill-rule=\"evenodd\" d=\"{d}\"/></svg>"
    );
    svg()
        .data(markup.as_bytes())
        .size(px(14.))
        .text_color(hex(color).expect("literal"))
        .flex_shrink_0()
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{BUILTIN, FA_NAMES, builtin_color, component_icon, fa_glyph, hex};

    use crate::fa;
    #[::core::prelude::v1::test]
    fn fa_glyph_normalizes_the_wire_name() {
        let skull = Some('\u{f54c}');
        assert_eq!(fa_glyph("skull"), skull);
        assert_eq!(fa_glyph("Skull"), skull);
        assert_eq!(fa_glyph("fa-skull"), skull);
        assert_eq!(fa_glyph("FA-Skull"), skull);
        assert_eq!(fa_glyph("cog"), Some(fa::GEAR));
        // Not FA names → the caller falls back to the built-in icon.
        assert_eq!(fa_glyph("door-closed"), None);
        assert_eq!(fa_glyph(""), None);
    }

    #[::core::prelude::v1::test]
    fn fa_names_table_is_normalized() {
        let mut seen = std::collections::HashSet::new();
        for (name, _) in FA_NAMES {
            assert_eq!(*name, name.to_ascii_lowercase(), "{name}");
            assert!(!name.starts_with("fa-"), "{name}");
            assert!(seen.insert(*name), "duplicate {name}");
        }
    }

    #[::core::prelude::v1::test]
    fn hex_parses_six_and_eight_digit_css() {
        let c = hex("#ff8000").unwrap().to_rgb();
        assert_eq!((c.r, c.b), (1., 0.));
        assert!((c.g - 128. / 255.).abs() < 1e-5);
        let c = hex("#886644cc").unwrap();
        let rgb = c.to_rgb();
        assert!((rgb.r - 136. / 255.).abs() < 1e-5, "css order is #rrggbbaa");
        assert!((c.a - 204. / 255.).abs() < 1e-5);
        assert_eq!(hex("red"), None);
        assert_eq!(hex("#12345"), None);
        assert_eq!(hex("zzzzzz"), None);
        // Every literal the renderer falls back to is valid.
        for s in ["#9ca3af", "#a5adba", "#8eb8ec", "#dfb779", "#bda4eb"] {
            assert!(hex(s).is_some(), "{s}");
        }
    }

    #[::core::prelude::v1::test]
    fn builtins_are_well_formed_and_colored() {
        assert_eq!(BUILTIN.len(), 6);
        assert_eq!(builtin_color("NetworkEntity"), "#8eb8ec");
        assert_eq!(builtin_color("PrefabId"), "#dfb779");
        assert_eq!(builtin_color("WorldTransformComponent"), "#bda4eb");
        assert_eq!(builtin_color("Worldspawn"), "#a5adba");
        // Every branch renders without panicking.
        component_icon("TransformComponent", None, None);
        component_icon("TransformComponent", Some("cube"), Some("#886644"));
        component_icon("TransformComponent", Some("door-closed"), None);
        component_icon("Mystery", None, None);
    }
}
