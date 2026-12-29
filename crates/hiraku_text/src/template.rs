use crate::{Document, TextError};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TextValue {
    Opaque,
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
    List(Vec<Arc<TextValue>>),
    Object(BTreeMap<String, Arc<TextValue>>),
}

/// Values captured for one text line. Keys are `#env` roots or dotted field
/// paths (`player.name`); [`TextSnapshot::resolve`] reads either form.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextSnapshot {
    pub values: BTreeMap<String, Arc<TextValue>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalizableText {
    pub key: Option<String>,
    pub source: String,
    pub context: Arc<TextSnapshot>,
}

impl LocalizableText {
    pub fn render_with(
        &self,
        translate: impl FnOnce(Option<&str>, &str) -> Result<String, TextError>,
    ) -> Result<Document, TextError> {
        Template::parse(&translate(self.key.as_deref(), &self.source)?)?.render(&self.context)
    }
}

/// Translation identity marker extracted from an inline `#id[key]` directive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextIdSpec {
    /// Explicit stable translation key (`#id[speaker.hero]`, or legacy `#id("speaker.hero")`).
    Explicit(String),
}

/// Rich text whose data is read only through `#env.path.to.field` (markup) or
/// `env.path.to.field` (Typst code arguments and `#let` initializers).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Template {
    source: String,
    id: Option<TextIdSpec>,
    env_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_map: Option<crate::parser::SourceMap>,
}

impl Template {
    /// Validate the text, extract any top-level `#id[key]` directive, and
    /// collect its `#env` field paths without data.
    pub fn parse(source: &str) -> Result<Self, TextError> {
        let (clean, id, source_map) = crate::parser::extract_text_id(source)?;
        let env_paths = crate::parser::env_paths(&clean).map_err(|mut err| {
            err.range = source_map.map_range(err.range);
            err
        })?;
        Ok(Self {
            source: clean,
            source_map: id.is_some().then_some(source_map),
            id,
            env_paths,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn id(&self) -> Option<&TextIdSpec> {
        self.id.as_ref()
    }

    /// Distinct `#env` field paths such as `player.name`, in source order.
    pub fn env_paths(&self) -> impl Iterator<Item = &str> {
        self.env_paths.iter().map(String::as_str)
    }

    pub fn render(&self, snapshot: &TextSnapshot) -> Result<Document, TextError> {
        crate::parse_with_snapshot(&self.source, snapshot).map_err(|mut err| {
            if let Some(source_map) = &self.source_map {
                err.range = source_map.map_range(err.range);
            }
            err
        })
    }
}

impl TextSnapshot {
    /// Read the dotted field `path` (without the `env.` prefix). A root key
    /// shadows a captured dotted prefix of the same spelling.
    pub fn resolve(&self, path: &str, range: Range<usize>) -> Result<&TextValue, TextError> {
        let missing = || TextError::new(format!("unknown text value `env.{path}`"), range.clone());
        let root = path.split('.').next().unwrap_or(path);
        let (mut value, rest) = if let Some(value) = self.values.get(root) {
            (value.as_ref(), &path[root.len()..])
        } else {
            let mut end = path.len();
            loop {
                if let Some(value) = self.values.get(&path[..end]) {
                    break (value.as_ref(), &path[end..]);
                }
                end = path[..end].rfind('.').ok_or_else(missing)?;
            }
        };
        for field in rest.split('.').filter(|field| !field.is_empty()) {
            value = match value {
                TextValue::Object(fields) => fields.get(field).map(Arc::as_ref),
                _ => None,
            }
            .ok_or_else(missing)?;
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(values: impl IntoIterator<Item = (&'static str, TextValue)>) -> TextSnapshot {
        TextSnapshot {
            values: values
                .into_iter()
                .map(|(name, value)| (name.to_owned(), Arc::new(value)))
                .collect(),
        }
    }

    #[test]
    fn env_paths_render_from_roots_and_dotted_captures() {
        let template = Template::parse(
            "#let n = env.player.name;#ruby(env.reading)[#n] #env.player.name #env.count",
        )
        .expect("env template");
        assert_eq!(
            template.env_paths().collect::<Vec<_>>(),
            ["player.name", "reading", "count"]
        );
        let rooted = snapshot([
            (
                "player",
                TextValue::Object(BTreeMap::from([(
                    "name".into(),
                    Arc::new(TextValue::String("#include evil~".into())),
                )])),
            ),
            ("reading", TextValue::String("ありす".into())),
            ("count", TextValue::Int(2)),
        ]);
        let document = template.render(&rooted).expect("rooted snapshot");
        assert_eq!(document.text, "#include evil~ #include evil~ 2");
        assert_eq!(document.ruby[0].reading, "ありす");
        let dotted = snapshot([
            ("player.name", TextValue::String("Alice".into())),
            ("reading", TextValue::String("a".into())),
            ("count", TextValue::UInt(3)),
        ]);
        assert_eq!(template.render(&dotted).expect("dotted").text, "Alice Alice 3");
        assert_eq!(
            crate::parse(&document.to_markup()).expect("canonical markup"),
            document
        );
    }

    #[test]
    fn calls_operators_indices_and_old_selectors_are_rejected() {
        for source in [
            "#env",
            "#env.name.len()",
            "#(env.a + env.b)",
            "#env.list.at(0)",
            "#let env = 1;#env",
            "#ruby(\"{a}\")[{a}]#{a}",
            "#time()",
        ] {
            assert!(Template::parse(source).is_err(), "{source}");
        }
        assert_eq!(
            Template::parse("{a} {{b}}").unwrap().env_paths().count(),
            0,
            "braces are literal markup"
        );
    }

    #[test]
    fn missing_null_and_non_scalar_values_fail_to_render() {
        let template = Template::parse("#env.a.b").expect("template");
        for values in [
            snapshot([]),
            snapshot([("a", TextValue::Int(1))]),
            snapshot([("a.b", TextValue::Null)]),
            snapshot([("a.b", TextValue::List(Vec::new()))]),
            snapshot([("a.b", TextValue::Float(f64::NAN))]),
        ] {
            assert!(template.render(&values).is_err(), "{values:?}");
        }
        assert!(crate::parse("#env.a.b").is_err(), "plain rich text has no data");
    }

    #[test]
    fn translation_reads_the_frozen_snapshot_without_executing_script() {
        let old = Arc::new(snapshot([("name", TextValue::String("Alice".into()))]));
        let mut current = old.clone();
        *Arc::make_mut(Arc::make_mut(&mut current).values.get_mut("name").unwrap()) =
            TextValue::String("Bob".into());
        let text = LocalizableText {
            key: Some("greeting.001".into()),
            source: "Hello #env.name".into(),
            context: old,
        };
        let translated = text
            .render_with(|key, source| {
                assert_eq!(key, Some("greeting.001"));
                assert_eq!(source, "Hello #env.name");
                Ok("ようこそ、#env.name".into())
            })
            .expect("translated captured values");
        assert_eq!(translated.text, "ようこそ、Alice");
        assert_eq!(
            Template::parse("#env.name").unwrap().render(&current).unwrap().text,
            "Bob"
        );
        assert!(text.render_with(|_, _| Ok("#env.other".into())).is_err());
    }

    #[test]
    fn inline_id_directives_strip_from_source_and_render_empty() {
        let trailing = Template::parse("動けない。#id[ch03_bridge]").expect("trailing bracket id");
        assert_eq!(trailing.source(), "動けない。");
        assert_eq!(
            trailing.id(),
            Some(&TextIdSpec::Explicit("ch03_bridge".into()))
        );

        let leading = Template::parse("#id[abcd]你好").expect("leading bracket id");
        assert_eq!(leading.source(), "你好");
        assert_eq!(leading.id(), Some(&TextIdSpec::Explicit("abcd".into())));

        let full_charset =
            Template::parse("#id[UI.Menu_01:save-btn]保存").expect("full safe charset");
        assert_eq!(full_charset.source(), "保存");
        assert_eq!(
            full_charset.id(),
            Some(&TextIdSpec::Explicit("UI.Menu_01:save-btn".into()))
        );

        // Raw byte slicing inside `#id[...]` without Typst markup evaluation.
        for raw_key in ["_emph_", "a_b_c", "a--b", "a---b", "a...b", "-", "a.b:c-d_e"] {
            let input = format!("前#id[{raw_key}]後");
            let parsed = Template::parse(&input).expect(raw_key);
            assert_eq!(parsed.source(), "前後", "{raw_key}");
            assert_eq!(
                parsed.id(),
                Some(&TextIdSpec::Explicit(raw_key.into())),
                "{raw_key}"
            );
            assert_eq!(crate::parse(&input).expect(raw_key).text, "前後");
        }

        // Legacy `#id("key")` compatibility.
        let compat = Template::parse("アリス#id(\"speaker.hero\")").expect("compat string id");
        assert_eq!(compat.source(), "アリス");
        assert_eq!(
            compat.id(),
            Some(&TextIdSpec::Explicit("speaker.hero".into()))
        );
        let compat_semi =
            Template::parse("#id(\"speaker.hero\");アリス").expect("compat semicolon");
        assert_eq!(compat_semi.source(), "アリス");
        assert_eq!(
            compat_semi.id(),
            Some(&TextIdSpec::Explicit("speaker.hero".into()))
        );
        let compat_adj = Template::parse("#id(\"speaker.hero\")アリス").expect("compat adjacent");
        assert_eq!(compat_adj.source(), "アリス");
        assert_eq!(
            compat_adj.id(),
            Some(&TextIdSpec::Explicit("speaker.hero".into()))
        );
        assert_eq!(
            crate::parse("アリス#id(\"speaker.hero\")").expect("plain compat").text,
            "アリス"
        );
    }

    #[test]
    fn inline_id_zero_width_never_swallows_whitespace() {
        for (input, expected) in [
            ("I have #id[abcd] apples", "I have  apples"),
            ("#id[abcd] 你好", " 你好"),
            ("你好 #id[abcd]", "你好 "),
            ("　「#id[abcd]おはよう」", "　「おはよう」"),
            ("I have#id[abcd]", "I have"),
            ("#id[abcd]你好", "你好"),
            ("#id[abcd];你好", "你好"),
        ] {
            let template = Template::parse(input).expect(input);
            assert_eq!(template.source(), expected, "template source for {input:?}");
            assert_eq!(
                crate::parse(input).expect(input).text,
                expected,
                "plain parse for {input:?}"
            );
        }

        let snap = snapshot([("name", TextValue::String("Alice".into()))]);
        assert_eq!(
            crate::parse_with_snapshot("Hello #env.name#id[greet.01]", &snap)
                .expect("snapshot with id")
                .text,
            "Hello Alice"
        );
        assert_eq!(crate::parse("#id[only]").expect("zero-width plain").text, "");
    }

    #[test]
    fn inline_id_rejects_integer_salts_invalid_keys_and_bad_positions() {
        // Integer salt `#id(n)` is completely removed with a diagnostic pointing to `#id[key]`.
        for source in [
            "你好#id(1)",
            "你好#id(0)",
            "你好#id(-1)",
            "你好#id(+2)",
            "#id(1);你好",
        ] {
            let err = Template::parse(source).expect_err(source);
            assert!(
                err.message.contains("#id[key]"),
                "expected `#id[key]` hint for {source:?}, got: {}",
                err.message
            );
            let plain_err = crate::parse(source).expect_err(source);
            assert!(
                plain_err.message.contains("#id[key]"),
                "expected `#id[key]` hint in plain parse for {source:?}, got: {}",
                plain_err.message
            );
        }

        // Invalid keys / arity rejected by both Template::parse and plain parse.
        for source in [
            "你好#id[]",
            "你好#id(\"\")",
            "你好#id()",
            "你好#id[a][b]",
            "你好#id(\"a\", \"b\")",
            "你好#id(\"a\")[b]",
            "你好#id(k: \"a\")",
            "你好#id[a b]",
            "你好#id[ a]",
            "你好#id[a ]",
            "你好#id[a\tb]",
            "你好#id[a\nb]",
            "你好#id(\"a b\")",
            "你好#id[a/b]",
            "你好#id[a//b\n]",
            "你好#id[a/*b*/]",
            "你好#id[a\\b]",
            "你好#id[a[b]]",
            "你好#id[a#br]",
            "你好#id[a$x$]",
            "你好#id[a*b*]",
            "你好#id[a;b]",
            "你好#id[日本語]",
            "你好#id(\"a/b\")",
            "你好#id(\"a//b\")",
            "你好#id(\"a/*b*/\")",
            "你好#id(\"a#b\")",
            "你好#id(\"a$b\")",
            "你好#id(\"a[b]\")",
        ] {
            assert!(Template::parse(source).is_err(), "template should reject {source:?}");
            assert!(crate::parse(source).is_err(), "plain parse should reject {source:?}");
        }

        // Structural restrictions in Template::parse: empty text, duplicates, nesting.
        for source in [
            "#id[k]",
            "#id[k];",
            "#id(\"k\")",
            "你好#id[a]#id[b]",
            "你好#id[a]#id(\"b\")",
            "#strong[你好#id[k]]",
            "#ruby(\"に\")[日#id[k]]",
            "#strong[你好#id(\"k\")]",
            "#strong[你好#id(1)]",
        ] {
            assert!(Template::parse(source).is_err(), "template should reject {source:?}");
        }
    }

    #[test]
    fn list_and_enum_prefixed_templates_extract_id_and_env_paths_cleanly() {
        let choice = Template::parse("- Attack #env.target.name (#env.dmg DMG)#id[choice.attack]")
            .expect("list-prefixed template with id and env");
        assert_eq!(choice.source(), "- Attack #env.target.name (#env.dmg DMG)");
        assert_eq!(
            choice.id(),
            Some(&TextIdSpec::Explicit("choice.attack".into()))
        );
        assert_eq!(
            choice.env_paths().collect::<Vec<_>>(),
            ["target.name", "dmg"]
        );
        let snap = snapshot([
            ("target.name", TextValue::String("Slime".into())),
            ("dmg", TextValue::Int(42)),
        ]);
        assert_eq!(
            choice.render(&snap).expect("render list choice").text,
            "- Attack Slime (42 DMG)"
        );

        let ep = Template::parse("01. #strong[#env.chapter.title]#id[ep.01]")
            .expect("zero-padded enum template with id and env");
        assert_eq!(ep.source(), "01. #strong[#env.chapter.title]");
        assert_eq!(ep.id(), Some(&TextIdSpec::Explicit("ep.01".into())));
        assert_eq!(ep.env_paths().collect::<Vec<_>>(), ["chapter.title"]);
        let ep_snap = snapshot([("chapter.title", TextValue::String("夏日重现".into()))]);
        let ep_doc = ep.render(&ep_snap).expect("render ep");
        assert_eq!(ep_doc.text, "01. 夏日重现");
        assert!(!ep_doc.styles[0].bold);
        assert!(ep_doc.styles[4].bold);

        // Stars around `#env.*` are plain literal text under `#`-only control prefix.
        let lit_stars = Template::parse("01. *#env.chapter.title*#id[ep.01.lit]")
            .expect("literal stars with env and id");
        let lit_doc = lit_stars.render(&ep_snap).expect("render literal stars");
        assert_eq!(lit_doc.text, "01. *夏日重现*");
        assert!(lit_doc.styles.iter().all(|s| !s.bold));

        let term = Template::parse("/ HP: #color(red)[#env.hp] / #env.max_hp#id[hud.hp]")
            .expect("term-item template");
        assert_eq!(term.id(), Some(&TextIdSpec::Explicit("hud.hp".into())));
        assert_eq!(term.env_paths().collect::<Vec<_>>(), ["hp", "max_hp"]);
        let term_snap = snapshot([("hp", TextValue::Int(10)), ("max_hp", TextValue::Int(100))]);
        let term_doc = term.render(&term_snap).expect("render term");
        assert_eq!(term_doc.text, "/ HP: 10 / 100");
        assert_eq!(term_doc.styles[6].color, Some([0xff, 0x41, 0x36, 0xff]));

        // Nested `#id[...]` inside styled spans must still be rejected!
        assert!(Template::parse("- #strong[你好#id[k]]").is_err());
    }

    #[test]
    fn regression_p1_01_stripping_id_preserves_lexical_boundaries() {
        let snap = snapshot([("name", TextValue::String("Alice".into()))]);

        let t = Template::parse("#env.name#id[greeting]Suffix").expect("env + id + suffix");
        assert_eq!(t.env_paths().collect::<Vec<_>>(), ["name"]);
        assert_eq!(t.render(&snap).unwrap().text, "AliceSuffix");
        assert_eq!(
            crate::parse_with_snapshot("#env.name#id[greeting]Suffix", &snap)
                .unwrap()
                .text,
            "AliceSuffix"
        );

        let br = Template::parse("#br#id[k]Hello").expect("br + id + hello");
        assert_eq!(br.render(&snap).unwrap().text, "\nHello");
        assert_eq!(crate::parse("#br#id[k]Hello").unwrap().text, "\nHello");

        let block = Template::parse("#strong[a]#id[k];[b]").expect("strong + id; + bracket");
        assert_eq!(block.render(&snap).unwrap().text, "a[b]");
        assert_eq!(crate::parse("#strong[a]#id[k];[b]").unwrap().text, "a[b]");
    }

    #[test]
    fn regression_p1_02_template_errors_after_stripped_id_map_to_valid_utf8_spans() {
        let src = "#id[k]漢#bad";
        let err = Template::parse(src).expect_err("unknown constant must error");
        assert!(
            src.is_char_boundary(err.range.start) && src.is_char_boundary(err.range.end),
            "invalid UTF-8 boundary in range {:?}",
            err.range
        );
        assert_eq!(&src[err.range], "bad");

        // Also with synthetic semicolon inserted before CJK and error:
        let src2 = "#br#id[k]Hello漢#bad";
        let err2 = Template::parse(src2).expect_err("unknown constant after synthetic semi");
        assert!(
            src2.is_char_boundary(err2.range.start) && src2.is_char_boundary(err2.range.end),
            "invalid UTF-8 boundary in range {:?}",
            err2.range
        );
        assert_eq!(&src2[err2.range], "bad");
    }

    #[test]
    fn regression_r2_p1_03_stripping_id_preserves_let_initializer_boundaries() {
        let snap = snapshot([("name", TextValue::String("Alice".into()))]);

        // Exact reproducer 1: `#let x=1#id[k]2#x` must render "21", not "12".
        let num_src = "#let x=1#id[k]2#x";
        let num_tpl = Template::parse(num_src).expect("let numeric + id + digit");
        assert_eq!(num_tpl.render(&snap).unwrap().text, "21");
        assert_eq!(crate::parse(num_src).unwrap().text, "21");

        // Exact reproducer 2: `#let x=env.name#id[k]Suffix#x` must preserve `env.name`.
        let env_src = "#let x=env.name#id[k]Suffix#x";
        let env_tpl = Template::parse(env_src).expect("let env + id + suffix");
        assert_eq!(env_tpl.env_paths().collect::<Vec<_>>(), ["name"]);
        assert_eq!(env_tpl.render(&snap).unwrap().text, "SuffixAlice");
        assert_eq!(
            crate::parse_with_snapshot(env_src, &snap).unwrap().text,
            "SuffixAlice"
        );

        // Additional `#let` initializer forms: unary, func call, unit-like suffix, semicolons.
        for (src, expected) in [
            ("#let x=-1#id[k]2#x", "2-1"),
            ("#let x=strong[a]#id[k];[b]#x", "[b]a"),
            ("#let x=1#id[k]em#x", "em1"),
            ("#let x=1#id[k];2#x", "21"),
            ("#let x=1#id[k];;2#x", ";21"),
            ("#let x=true#id[k]story#x", "storytrue"),
        ] {
            let tpl = Template::parse(src).expect(src);
            assert_eq!(tpl.render(&snap).unwrap().text, expected, "{src:?}");
            assert_eq!(crate::parse(src).unwrap().text, expected, "{src:?}");
        }
    }

    #[test]
    fn regression_r2_p1_04_template_render_errors_map_to_original_source_offsets() {
        // Exact reproducer: stripped `#id[k]` before multibyte UTF-8 text and unresolved `#env.x`.
        let source = "#id[k]漢漢#env.x";
        let template = Template::parse(source).expect("valid template");
        let error = template
            .render(&TextSnapshot::default())
            .expect_err("missing env.x");
        assert!(
            source.is_char_boundary(error.range.start) && source.is_char_boundary(error.range.end),
            "invalid UTF-8 boundary in range {:?}",
            error.range
        );
        assert_eq!(&source[error.range], "env.x");

        // Error after synthetic boundary semicolon inserted for `#let` + `#id[k]`.
        let src_semi = "#let x=1#id[k]2漢#env.missing";
        let tpl_semi = Template::parse(src_semi).expect("valid let template");
        let err_semi = tpl_semi
            .render(&TextSnapshot::default())
            .expect_err("missing env.missing");
        assert!(
            src_semi.is_char_boundary(err_semi.range.start)
                && src_semi.is_char_boundary(err_semi.range.end),
            "invalid UTF-8 boundary in range {:?}",
            err_semi.range
        );
        assert_eq!(&src_semi[err_semi.range], "env.missing");

        // Runtime ruby validation error (empty base from snapshot) also remaps cleanly.
        let src_ruby = "#id[k]漢#ruby(\"r\")[#env.x]";
        let tpl_ruby = Template::parse(src_ruby).expect("valid ruby template");
        let err_ruby = tpl_ruby
            .render(&snapshot([("x", TextValue::String(String::new()))]))
            .expect_err("empty ruby base");
        assert!(
            src_ruby.is_char_boundary(err_ruby.range.start)
                && src_ruby.is_char_boundary(err_ruby.range.end),
            "invalid UTF-8 boundary in range {:?}",
            err_ruby.range
        );
        assert_eq!(&src_ruby[err_ruby.range], "ruby(\"r\")[#env.x]");

        // Null scalar runtime error also remaps cleanly.
        let err_null = template
            .render(&snapshot([("x", TextValue::Null)]))
            .expect_err("null env.x");
        assert!(
            source.is_char_boundary(err_null.range.start)
                && source.is_char_boundary(err_null.range.end)
        );
        assert_eq!(&source[err_null.range], "env.x");
    }
}
