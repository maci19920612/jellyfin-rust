//! Languages: the server's codes (`en`, `pt-BR`) against TheTVDB's (`eng`, `pt`), and picking a
//! translation with the user's fallbacks.

use crate::model::{Translation, Translations};

/// TheTVDB's code for a language the server names by ISO 639-1 code (or a region form such as
/// `en-US`). Three-letter codes pass through.
pub fn tvdb_language(lang: &str) -> Option<String> {
    let l = lang.trim().to_lowercase().replace('_', "-");
    if l.is_empty() {
        return None;
    }
    let special = match l.as_str() {
        "zh-tw" | "zh-hant" => Some("zhtw"),
        "pt-br" => Some("pt"),
        "pt-pt" => Some("por"),
        _ => None,
    };
    if let Some(s) = special {
        return Some(s.to_owned());
    }
    let base = l.split('-').next().unwrap_or(&l);
    if base.len() == 3 {
        return Some(base.to_owned());
    }
    let code = match base {
        "en" => "eng", "hu" => "hun", "de" => "deu", "fr" => "fra", "es" => "spa", "it" => "ita",
        "pt" => "por", "nl" => "nld", "sv" => "swe", "no" | "nb" | "nn" => "nor", "da" => "dan",
        "fi" => "fin", "pl" => "pol", "cs" => "ces", "sk" => "slk", "ru" => "rus", "uk" => "ukr",
        "ja" => "jpn", "ko" => "kor", "zh" => "zho", "el" => "ell", "tr" => "tur", "he" => "heb",
        "ar" => "ara", "hi" => "hin", "th" => "tha", "vi" => "vie", "id" => "ind", "ms" => "msa",
        "ro" => "ron", "bg" => "bul", "hr" => "hrv", "sr" => "srp", "sl" => "slv", "lt" => "lit",
        "lv" => "lav", "et" => "est", "ca" => "cat", "eu" => "eus", "gl" => "glg", "is" => "isl",
        "fa" => "fas", "bn" => "ben", "ta" => "tam", "te" => "tel", "ur" => "urd", "tl" => "tgl",
        "sq" => "sqi", "mk" => "mkd", "bs" => "bos", "ka" => "kat", "hy" => "hye", "kk" => "kaz",
        "be" => "bel", "af" => "afr", "sw" => "swa", "cy" => "cym", "ga" => "gle", "mt" => "mlt",
        _ => return None,
    };
    Some(code.to_owned())
}

/// The server's (ISO 639-1) code for a TheTVDB language code: `eng` → `en`, `pt` → `pt-br`.
pub fn jellyfin_language(tvdb: &str) -> Option<String> {
    let t = tvdb.trim().to_lowercase();
    match t.as_str() {
        "" => return None,
        "zhtw" => return Some("zh-tw".into()),
        "pt" => return Some("pt-br".into()),
        "por" => return Some("pt-pt".into()),
        _ => {}
    }
    const TWO: &[&str] = &[
        "en", "hu", "de", "fr", "es", "it", "nl", "sv", "no", "da", "fi", "pl", "cs", "sk", "ru", "uk", "ja",
        "ko", "zh", "el", "tr", "he", "ar", "hi", "th", "vi", "id", "ms", "ro", "bg", "hr", "sr", "sl", "lt",
        "lv", "et", "ca", "eu", "gl", "is", "fa", "bn", "ta", "te", "ur", "tl", "sq", "mk", "bs", "ka", "hy",
        "kk", "be", "af", "sw", "cy", "ga", "mt",
    ];
    TWO.iter().find(|two| tvdb_language(two).as_deref() == Some(t.as_str())).map(|two| two.to_string())
}

/// The languages to try, in order, for one item.
#[derive(Debug, Clone, Default)]
pub struct LanguagePrefs {
    /// TheTVDB codes: the metadata language, then the fallbacks.
    pub order: Vec<String>,
    /// Also accept the item's original language (`fallbackToOriginalLanguage`).
    pub fallback_to_original: bool,
}

impl LanguagePrefs {
    pub fn new(language: &str, fallbacks: &[String], fallback_to_original: bool) -> Self {
        let mut order = Vec::new();
        for l in std::iter::once(language).chain(fallbacks.iter().map(String::as_str)) {
            if let Some(code) = tvdb_language(l)
                && !order.contains(&code)
            {
                order.push(code);
            }
        }
        LanguagePrefs { order, fallback_to_original }
    }

    /// The first translation with text, in the requested language, then each fallback, then
    /// (when allowed) the original language.
    pub fn pick<'a>(&self, translations: &'a [Translation], original: Option<&str>, text: impl Fn(&Translation) -> Option<&str>) -> Option<&'a Translation> {
        pick_translation(translations, &self.order, original.filter(|_| self.fallback_to_original), &text)
    }

    pub fn name(&self, t: Option<&Translations>, original: Option<&str>) -> Option<String> {
        let t = t?;
        self.pick(&t.name_translations, original, |t| t.name.as_deref().filter(|_| t.is_alias != Some(true)))
            .and_then(|t| t.name.clone())
    }

    /// Like [`Self::name`], aliases included (seasons).
    pub fn name_with_aliases(&self, t: Option<&Translations>, original: Option<&str>) -> Option<String> {
        let t = t?;
        self.pick(&t.name_translations, original, |t| t.name.as_deref()).and_then(|t| t.name.clone())
    }

    pub fn overview(&self, t: Option<&Translations>, original: Option<&str>) -> Option<String> {
        let t = t?;
        self.pick(&t.overview_translations, original, |t| t.overview.as_deref()).and_then(|t| t.overview.clone())
    }
}

/// The first of `translations` whose language is `languages[0]`, `languages[1]`, … or `original`,
/// and whose `text` is not blank.
pub fn pick_translation<'a>(
    translations: &'a [Translation],
    languages: &[String],
    original: Option<&str>,
    text: &dyn Fn(&Translation) -> Option<&str>,
) -> Option<&'a Translation> {
    languages
        .iter()
        .map(String::as_str)
        .chain(original)
        .find_map(|lang| {
            translations
                .iter()
                .find(|t| t.language.eq_ignore_ascii_case(lang) && text(t).is_some_and(|s| !s.trim().is_empty()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(lang: &str, name: Option<&str>) -> Translation {
        Translation { language: lang.into(), name: name.map(str::to_owned), ..Default::default() }
    }

    #[test]
    fn server_codes_map_to_tvdb_codes() {
        assert_eq!(tvdb_language("en").as_deref(), Some("eng"));
        assert_eq!(tvdb_language("hu-HU").as_deref(), Some("hun"));
        assert_eq!(tvdb_language("pt-BR").as_deref(), Some("pt"));
        assert_eq!(tvdb_language("zh-TW").as_deref(), Some("zhtw"));
        assert_eq!(tvdb_language("deu").as_deref(), Some("deu"));
        assert_eq!(tvdb_language(""), None);
        assert_eq!(jellyfin_language("eng").as_deref(), Some("en"));
        assert_eq!(jellyfin_language("hun").as_deref(), Some("hu"));
        assert_eq!(jellyfin_language("pt").as_deref(), Some("pt-br"));
        assert_eq!(jellyfin_language("xyz"), None);
    }

    #[test]
    fn picks_language_then_fallbacks_then_original() {
        let list = vec![tr("eng", Some("English")), tr("hun", Some("  ")), tr("jpn", Some("Original"))];
        let p = LanguagePrefs::new("hu", &["en".into()], false);
        assert_eq!(p.pick(&list, Some("jpn"), |t| t.name.as_deref()).unwrap().language, "eng", "blank Hungarian is skipped");
        let p = LanguagePrefs::new("hu", &[], false);
        assert!(p.pick(&list, Some("jpn"), |t| t.name.as_deref()).is_none());
        let p = LanguagePrefs::new("hu", &[], true);
        assert_eq!(p.pick(&list, Some("jpn"), |t| t.name.as_deref()).unwrap().language, "jpn");
    }
}
