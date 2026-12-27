//! English source strings, their translations from `po/`.

use std::collections::HashMap;
use std::fmt::Display;
use std::mem::take;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::plural::Plural;

/// Percentage of its texts a file has to translate before its language exists.
const THRESHOLD: usize = 80;

/// The files of `po/`, each with the code it is named after.
static FILES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/po.rs"));

struct Language {
    code: &'static str,
    /// Its own name, so it can be found without reading the current one.
    name: String,
    plural: Plural,
    catalog: Catalog,
}

impl Language {
    /// None below the threshold, where the language counts as missing everywhere.
    fn of(code: &'static str, po: &str) -> Option<Language> {
        let po = parse_po(po);
        let translated = po.catalog.len();
        if translated == 0 || translated * 100 < po.total * THRESHOLD {
            return None;
        }
        let name = po.catalog.get("English").and_then(|forms| forms.first());
        Some(Language {
            code,
            name: name.cloned().unwrap_or_else(|| code.to_uppercase()),
            plural: Plural::of(&po.header)?,
            catalog: po.catalog,
        })
    }
}

/// The first is the one in the code, which has no file. The others follow by name.
static LANGUAGES: LazyLock<Vec<Language>> = LazyLock::new(|| {
    let english = Language {
        code: "en",
        name: "English".into(),
        plural: Plural::default(),
        catalog: Catalog::new(),
    };
    let files = FILES.iter().filter_map(|(code, po)| Language::of(code, po));
    let mut languages: Vec<Language> = files.collect();
    languages.sort_by(|a, b| a.name.cmp(&b.name));
    languages.insert(0, english);
    languages
});

/// A language by its place in `LANGUAGES`, English by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lang(usize);

impl Lang {
    pub fn all() -> impl Iterator<Item = Lang> {
        (0..LANGUAGES.len()).map(Lang)
    }

    pub fn code(self) -> &'static str {
        LANGUAGES[self.0].code
    }

    pub fn name(self) -> &'static str {
        &LANGUAGES[self.0].name
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        Lang::all().find(|l| l.code() == code)
    }

    /// The language of messages as the environment sets it, the way gettext reads it.
    pub fn detect() -> Lang {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty())
            .and_then(|locale| Lang::from_locale(&locale))
            .unwrap_or_default()
    }

    fn from_locale(locale: &str) -> Option<Lang> {
        codes(locale).into_iter().find_map(Lang::from_code)
    }

    fn text(self, msgid: &str) -> &str {
        let first = self.forms(msgid).and_then(<[String]>::first);
        first.map_or(msgid, String::as_str)
    }

    /// The form `n` takes, in English where the text has no translation.
    fn counted<'a>(self, one: &'a str, many: &'a str, n: usize) -> &'a str {
        let form = LANGUAGES[self.0].plural.form(n);
        let text = form.and_then(|form| self.forms(one)?.get(form));
        text.map_or(if n == 1 { one } else { many }, String::as_str)
    }

    /// The translation of a text, a form per number.
    fn forms(self, msgid: &str) -> Option<&'static [String]> {
        LANGUAGES[self.0].catalog.get(msgid).map(Vec::as_slice)
    }
}

/// What the file for a locale may be called: `de_AT` or `de` for `de_AT.UTF-8@euro`.
fn codes(locale: &str) -> [&str; 2] {
    let up_to = |ends: &[char]| locale.split(ends).next().unwrap_or(locale);
    [up_to(&['.', '@']), up_to(&['_', '.', '@'])]
}

/// The language in force, for every thread of the program.
static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn set(lang: Lang) {
    CURRENT.store(lang.0, Ordering::Relaxed);
}

pub fn current() -> Lang {
    Lang(CURRENT.load(Ordering::Relaxed))
}

/// The translations of a text, each with the code of its language, for a file that names them all.
pub fn translations(msgid: &str) -> impl Iterator<Item = (&'static str, &'static str)> {
    let first = move |lang: Lang| lang.forms(msgid).and_then(<[String]>::first);
    Lang::all().filter_map(move |lang| Some((lang.code(), first(lang)?.as_str())))
}

pub fn t(msgid: &str) -> &str {
    current().text(msgid)
}

/// Translates, then fills `{name}` placeholders.
pub fn tf(msgid: &str, args: &[(&str, &dyn Display)]) -> String {
    fill(t(msgid), args)
}

/// The form `n` takes in the language, then the placeholders.
pub fn tn(one: &str, many: &str, n: usize, args: &[(&str, &dyn Display)]) -> String {
    let text = current().counted(one, many, n);
    fill(&fill(text, &[("n", &n)]), args)
}

fn fill(text: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = text.to_string();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), &value.to_string());
    }
    out
}

/// msgid → msgstr, a form per number.
type Catalog = HashMap<String, Vec<String>>;

/// What a file in `po/` holds.
#[derive(Default)]
struct Po {
    header: String,
    /// Without what is untranslated or marked as fuzzy, which nobody has confirmed.
    catalog: Catalog,
    /// How many texts there are, translated or not.
    total: usize,
}

fn parse_po(src: &str) -> Po {
    let mut po = Po::default();
    let (mut ids, mut forms) = (Vec::<String>::new(), Vec::<String>::new());
    let mut fuzzy = false;
    for line in src.lines().map(str::trim).chain([""]) {
        let begins = line.starts_with('#') || line.starts_with("msgid ");
        if line.is_empty() || begins && !forms.is_empty() {
            let (ids, forms) = (take(&mut ids), take(&mut forms));
            match ids.into_iter().next() {
                Some(id) if id.is_empty() => po.header = forms.concat(),
                Some(id) => {
                    po.total += 1;
                    let whole = !forms.is_empty() && forms.iter().all(|form| !form.is_empty());
                    if whole && !fuzzy {
                        po.catalog.insert(id, forms);
                    }
                }
                None => {}
            }
            fuzzy = false;
        }
        if let Some(flags) = line.strip_prefix("#,") {
            fuzzy |= flags.split(',').any(|flag| flag.trim() == "fuzzy");
        } else if line.starts_with('"') {
            if let Some(text) = forms.last_mut().or(ids.last_mut()) {
                *text += &unquote(line);
            }
        } else if let Some((keyword, text)) = line.split_once(' ') {
            match keyword {
                "msgid" | "msgid_plural" => ids.push(unquote(text)),
                _ if keyword.starts_with("msgstr") => forms.push(unquote(text)),
                _ => {}
            }
        }
    }
    po
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let inner = s.strip_prefix('"').unwrap_or(s);
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(po: &str) -> Vec<(String, Vec<String>)> {
        let mut entries: Vec<_> = parse_po(po).catalog.into_iter().collect();
        entries.sort();
        entries
    }

    fn entry(id: &str, forms: &[&str]) -> (String, Vec<String>) {
        (id.into(), forms.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn parses_multiline_entries_escapes_and_plurals() {
        let po = r#"
msgid ""
msgstr "Content-Type: text/plain; charset=UTF-8\n"

msgid "One"
msgstr "Eins"
msgid ""
"Two "
"lines\n"
msgstr ""
"Zwei "
"\"Zeilen\"\n"

#, python-brace-format
msgid "{n} file"
msgid_plural "{n} files"
msgstr[0] "{n} Datei"
msgstr[1] ""
"{n} "
"Dateien"

msgid "Say \"hi\""
msgstr "Sag \"hallo\""
"#;
        assert_eq!(
            catalog(po),
            [
                entry("One", &["Eins"]),
                entry("Say \"hi\"", &["Sag \"hallo\""]),
                entry("Two lines\n", &["Zwei \"Zeilen\"\n"]),
                entry("{n} file", &["{n} Datei", "{n} Dateien"]),
            ]
        );
    }

    #[test]
    fn what_nobody_translated_or_confirmed_stays_english() {
        let po = r#"
msgid "Open"
msgstr ""

msgid "{n} file"
msgid_plural "{n} files"
msgstr[0] "{n} Datei"
msgstr[1] ""

#, python-brace-format, fuzzy
#| msgid "Close {name}"
msgid "Close {name}?"
msgstr "{name} schließen"

# Checked by a person.
msgid "Close"
msgstr "Schließen"

#, fuzzy
#~ msgid "Gone"
#~ msgstr "Weg"

msgid "Last"
msgstr "Letzte"
"#;
        assert_eq!(
            catalog(po),
            [entry("Close", &["Schließen"]), entry("Last", &["Letzte"])]
        );
    }

    /// A file of 100 texts, one of them with a plural, the first `translated` in Polish.
    fn polish(translated: usize) -> String {
        let mut po = String::from(
            r#"msgid ""
msgstr ""
"Language: pl\n"
"Plural-Forms: nplurals=3; plural=n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 "
"|| n%100>=20) ? 1 : 2;\n"

msgid "{n} file"
msgid_plural "{n} files"
msgstr[0] "{n} plik"
msgstr[1] "{n} pliki"
msgstr[2] "{n} plików"

#. The language's own name.
msgid "English"
msgstr "Polski"
"#,
        );
        for n in 2..100 {
            let text = if n < translated { "Tekst" } else { "" };
            po += &format!("\nmsgid \"Text {n}\"\nmsgstr \"{text}\"\n");
        }
        po
    }

    #[test]
    fn a_language_exists_from_the_threshold_on() {
        let whole = polish(THRESHOLD);
        let fuzzy = whole.replacen("\nmsgid \"Text 2\"", "\n#, fuzzy\nmsgid \"Text 2\"", 1);
        let form = whole.replacen("{n} plików", "", 1);
        assert!(fuzzy != whole && form != whole);
        for (case, po, exists) in [
            ("an empty file", "", false),
            ("no text", "msgid \"\"\nmsgstr \"Language: pl\\n\"\n", false),
            ("one text short", &polish(THRESHOLD - 1), false),
            ("one text unconfirmed", &fuzzy, false),
            ("one form missing", &form, false),
            ("at the threshold", &whole, true),
            ("complete", &polish(100), true),
        ] {
            assert_eq!(Language::of("pl", po).is_some(), exists, "{case}");
        }
    }

    #[test]
    fn a_file_brings_the_name_and_the_rule() {
        let polish = polish(100);
        let language = Language::of("pl", &polish).unwrap();
        assert_eq!((language.code, &*language.name), ("pl", "Polski"));
        let forms = [1, 2, 5, 22].map(|n| language.plural.form(n));
        assert_eq!(forms, [0, 1, 2, 1].map(Some));
        let unnamed = polish.replace("Polski", "");
        assert_eq!(Language::of("pl", &unnamed).unwrap().name, "PL");
    }

    #[test]
    fn english_comes_first_then_the_files() {
        assert_eq!(Lang::default().code(), "en");
        let german = Lang::from_code("de").unwrap();
        assert_eq!(german.name(), "Deutsch");
        let names: Vec<_> = Lang::all().skip(1).map(Lang::name).collect();
        assert!(names.is_sorted(), "{names:?}");
    }

    #[test]
    fn a_number_takes_its_form_in_each_language() {
        let german = Lang::from_code("de").unwrap();
        for (lang, n, expected) in [
            (Lang::default(), 0, "{n} files"),
            (Lang::default(), 1, "{n} file"),
            (german, 0, "{n} files"),
            (german, 1, "{n} file"),
        ] {
            assert_eq!(lang.counted("{n} file", "{n} files", n), expected);
        }
        let update = |n| german.counted("{n} update", "{n} updates", n);
        assert_eq!(
            [0, 1, 2].map(update),
            ["{n} Updates", "{n} Update", "{n} Updates"]
        );
    }

    #[test]
    fn a_locale_names_its_language() {
        let code = |locale| Lang::from_locale(locale).map(Lang::code);
        for locale in ["de", "de_AT", "de_DE.UTF-8", "de_DE@euro", "de.UTF-8"] {
            assert_eq!(code(locale), Some("de"), "{locale}");
        }
        for locale in ["C", "C.UTF-8", "POSIX", "den_CA", ""] {
            assert_eq!(code(locale), None, "{locale}");
        }
        assert_eq!(codes("pt_BR.UTF-8"), ["pt_BR", "pt"]);
    }
}

/// The text of the string literal `src` begins with, possibly on the next line where rustfmt put
/// it, and what follows it.
#[cfg(test)]
fn literal(src: &str) -> Option<(String, &str)> {
    let src = src.trim_start().strip_prefix('"')?;
    let mut text = String::new();
    let mut chars = src.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((text, &src[i + 1..])),
            '\\' => match chars.next() {
                Some((_, 'n')) => text.push('\n'),
                Some((_, other)) => text.push(other),
                None => {}
            },
            _ => text.push(c),
        }
    }
    None
}

/// Every text the program shows, with its plural where a number decides: the name of the
/// language, the literals given to t, tf and tn in the order of the code, then the texts the
/// areas declare.
#[cfg(test)]
fn used() -> Vec<(String, Option<String>)> {
    let mut texts: Vec<(String, Option<String>)> = vec![("English".into(), None)];
    let mut add = |id: String, plural: Option<String>| match texts.iter_mut().find(|t| t.0 == id) {
        // One entry serves both calls, as gettext tells texts apart by the singular alone.
        Some(known) => {
            let same = known.1.is_none() || plural.is_none() || known.1 == plural;
            assert!(same, "two plurals of {id:?}");
            known.1 = known.1.take().or(plural);
        }
        None => texts.push((id, plural)),
    };
    let mut files = Vec::new();
    let mut folders = vec![std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src"
    ))];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    for path in files {
        let src = std::fs::read_to_string(&path).unwrap();
        for (i, _) in src.match_indices("t") {
            // Only calls, not words ending in t such as `print(`.
            let before = src[..i].chars().last().unwrap_or(' ');
            if before.is_alphanumeric() || before == '_' {
                continue;
            }
            let called = |name: &&str| {
                let rest = src[i..].strip_prefix(*name);
                rest.is_some_and(|rest| rest.starts_with('('))
            };
            let Some(name) = ["t", "tf", "tn"].into_iter().find(called) else {
                continue;
            };
            let Some((id, rest)) = literal(&src[i + name.len() + 1..]) else {
                continue;
            };
            let plural = rest.strip_prefix(',').filter(|_| name == "tn");
            add(id, plural.and_then(literal).map(|(plural, _)| plural));
        }
    }
    let mut add = |s: &str| add(s.to_string(), None);
    for area in crate::ops::AREAS {
        for o in area.ops {
            add(o.title);
            let steps = o.steps.iter().map(|(_, text)| text);
            o.confirm.iter().chain(steps).for_each(|s| add(s));
        }
        let texts = area.errors.iter().chain(area.declined);
        texts.for_each(|(_, text)| add(text));
    }
    let hints = crate::ops::AREAS.iter().flat_map(|area| area.hints);
    hints.chain(crate::ops::HINTS).for_each(|h| add(h.text));
    for (_, _, package) in crate::ops::features::packages() {
        add(package.adds);
        package.note.into_iter().for_each(&mut add);
    }
    crate::ops::desktop::INTERVALS
        .iter()
        .for_each(|every| add(every.label));
    crate::ops::desktop::DESCRIBED
        .iter()
        .for_each(|(_, described)| add(described));
    crate::ops::features::FACTS
        .iter()
        .for_each(|fact| add(fact.why));
    texts
}

#[cfg(test)]
mod catalog {
    use super::*;

    const TEMPLATE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/po/system-manager.pot");

    /// A string the way gettext writes it, a line of its own for each line of the text.
    fn quoted(text: &str) -> String {
        let lines: Vec<String> = text
            .split_inclusive('\n')
            .map(|line| line.replace('\\', "\\\\").replace('"', "\\\""))
            .map(|line| format!("\"{}\"\n", line.replace('\n', "\\n")))
            .collect();
        match &lines[..] {
            [line] => line.clone(),
            _ => format!("\"\"\n{}", lines.concat()),
        }
    }

    fn template() -> String {
        let mut pot = String::from(
            r#"# Texts of the System Manager, written by `make pot`.
#
msgid ""
msgstr ""
"Project-Id-Version: system-manager\n"
"Language: \n"
"MIME-Version: 1.0\n"
"Content-Type: text/plain; charset=UTF-8\n"
"Content-Transfer-Encoding: 8bit\n"
"Plural-Forms: nplurals=INTEGER; plural=EXPRESSION;\n"
"#,
        );
        for (id, plural) in used() {
            pot += "\n";
            if id == "English" {
                pot += "#. The language's own name, such as Deutsch or Français.\n";
            }
            // Weblate and msgfmt compare the placeholders of what carries it.
            if !placeholders(plural.as_ref().unwrap_or(&id)).is_empty() {
                pot += "#, python-brace-format\n";
            }
            pot += &format!("msgid {}", quoted(&id));
            pot += &match plural {
                Some(plural) => format!(
                    "msgid_plural {}msgstr[0] \"\"\nmsgstr[1] \"\"\n",
                    quoted(&plural)
                ),
                None => "msgstr \"\"\n".into(),
            };
        }
        pot
    }

    fn placeholders(s: &str) -> Vec<&str> {
        let mut v: Vec<&str> = s
            .split('{')
            .skip(1)
            .filter_map(|p| p.split_once('}').map(|(name, _)| name))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn the_template_holds_every_text() {
        let template = template();
        if std::env::var_os("UPDATE_POT").is_some() {
            std::fs::write(TEMPLATE, &template).unwrap();
        }
        let file = std::fs::read_to_string(TEMPLATE).unwrap_or_default();
        assert!(
            file == template,
            "system-manager.pot is not of this code, `make pot` writes it"
        );
    }

    #[test]
    fn a_translation_keeps_the_placeholders_and_has_every_form() {
        let used: HashMap<String, Option<String>> = used().into_iter().collect();
        // Below the threshold as well, a file is checked before it counts.
        for (code, po) in FILES {
            let po = parse_po(po);
            let rule = Plural::of(&po.header);
            let rule = rule.unwrap_or_else(|| panic!("Plural-Forms in {code}.po"));
            for n in 0..1000 {
                assert!(rule.form(n).is_some(), "form of {n} in {code}.po");
            }
            for (id, texts) in po.catalog {
                // Gone from the code, until Weblate takes it out.
                let Some(plural) = used.get(&id) else {
                    continue;
                };
                let expected = if plural.is_some() { rule.forms } else { 1 };
                assert_eq!(texts.len(), expected, "forms in {code}.po: {id:?}");
                let source = placeholders(plural.as_ref().unwrap_or(&id));
                for text in &texts {
                    let mut found = placeholders(text);
                    // A form for a single number may spell it out.
                    if plural.is_some() && !found.contains(&"n") {
                        found.push("n");
                        found.sort();
                    }
                    assert_eq!(found, source, "placeholders in {code}.po: {id:?}");
                }
            }
        }
    }
}
