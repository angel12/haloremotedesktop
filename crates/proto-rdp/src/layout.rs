//! Keyboard layouts: a BCP-47 language tag (what the app reports for the
//! hardware keyboard, or the connection's setting) → a Windows layout id
//! (KLID). Two private-use tags name layouts a language can't: `en-US-x-intl`
//! (United States-International) and `fr-CA-x-csa` (Canadian Multilingual
//! Standard).

/// US English, used when a tag isn't known.
pub const US: u32 = 0x0409;

const EXACT: &[(&str, u32)] = &[
    ("en-us", 0x0409),
    ("en-us-x-intl", 0x0002_0409),
    ("en-gb", 0x0809),
    // Canadian English keyboards are US ones; 0x1009 is Canadian French.
    ("en-ca", 0x0409),
    ("en-au", 0x0409),
    ("en-ie", 0x1809),
    ("de-de", 0x0407),
    ("de-ch", 0x0807),
    ("de-at", 0x0c07),
    ("fr-fr", 0x040c),
    // Canadian French, Windows' default for fr-CA (0x0c0c is its legacy layout).
    ("fr-ca", 0x1009),
    ("fr-ca-x-csa", 0x0001_1009),
    ("fr-ch", 0x100c),
    ("fr-be", 0x080c),
    ("es-es", 0x040a),
    ("es-mx", 0x080a),
    ("it-it", 0x0410),
    ("nl-nl", 0x0413),
    ("nl-be", 0x0813),
    ("pt-br", 0x0416),
    ("pt-pt", 0x0816),
];

/// The language alone, when the region isn't listed.
const LANGUAGE: &[(&str, u32)] = &[
    ("en", 0x0409),
    ("de", 0x0407),
    ("fr", 0x040c),
    ("es", 0x040a),
    ("it", 0x0410),
    ("nl", 0x0413),
    ("pt", 0x0816),
    ("sv", 0x041d),
    ("nb", 0x0414),
    ("no", 0x0414),
    ("da", 0x0406),
    ("fi", 0x040b),
    ("is", 0x040f),
    ("pl", 0x0415),
    ("cs", 0x0405),
    ("sk", 0x041b),
    ("hu", 0x040e),
    ("tr", 0x041f),
    ("el", 0x0408),
    ("ru", 0x0419),
    ("uk", 0x0422),
    ("he", 0x040d),
    ("ar", 0x0401),
    ("ja", 0x0411),
    ("ko", 0x0412),
    ("zh", 0x0804),
];

/// The Windows keyboard layout for `tag` ("de-CH", "fr", "en_GB"…);
/// [`US`] when it isn't known.
pub fn layout_id(tag: &str) -> u32 {
    let tag = tag.trim().replace('_', "-").to_ascii_lowercase();
    let exact = |tag: &str| EXACT.iter().find(|(t, _)| *t == tag).map(|(_, id)| *id);
    if let Some(id) = exact(&tag) {
        return id;
    }
    // An unknown private-use part (`fr-CA-x-other`) still has its region.
    if let Some(id) = tag.split_once("-x-").and_then(|(base, _)| exact(base)) {
        return id;
    }
    let language = tag.split('-').next().unwrap_or_default();
    LANGUAGE
        .iter()
        .find(|(t, _)| *t == language)
        .map_or(US, |(_, id)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_map_to_layouts() {
        assert_eq!(layout_id("en-US"), 0x0409);
        assert_eq!(layout_id("en_GB"), 0x0809);
        assert_eq!(layout_id("de-CH"), 0x0807);
        assert_eq!(layout_id("de"), 0x0407);
        assert_eq!(layout_id("sv-SE"), 0x041d);
        assert_eq!(layout_id("pt-BR"), 0x0416);
        assert_eq!(layout_id("en-CA"), 0x0409, "Canadian English is US-like");
        assert_eq!(layout_id("fr-CA"), 0x1009);
        assert_eq!(layout_id("fr-CA-x-csa"), 0x0001_1009);
        assert_eq!(layout_id("en-US-x-intl"), 0x0002_0409);
        assert_eq!(
            layout_id("fr-CA-x-other"),
            0x1009,
            "the region, not just the language"
        );
        assert_eq!(layout_id("de-x-other"), 0x0407);
        assert_eq!(layout_id("ja-JP"), 0x0411);
        assert_eq!(layout_id("xx-YY"), US);
        assert_eq!(layout_id(""), US);
    }
}
