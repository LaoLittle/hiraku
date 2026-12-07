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

/// Translation identity marker extracted from an inline `#id(...)` directive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextIdSpec {
    /// Local disambiguation salt (`#id(1)`): hashed with `(path, source, salt)`.
    Salt(i64),
    /// Explicit stable translation key (`#id("speaker.atri")`).
    Explicit(String),
}

/// Rich text whose data is read only through `#env.path.to.field` (markup) or
/// `env.path.to.field` (Typst code arguments and `#let` initializers).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Template {
    source: String,
    id: Option<TextIdSpec>,
    env_paths: Vec<String>,
}

impl Template {
    /// Validate the text, extract any top-level `#id(...)` directive, and
    /// collect its `#env` field paths without data.
    pub fn parse(source: &str) -> Result<Self, TextError> {
        let (clean, id) = crate::parser::extract_text_id(source)?;
        let env_paths = crate::parser::env_paths(&clean)?;
        Ok(Self {
            source: clean,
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
        crate::parse_with_snapshot(&self.source, snapshot)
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
        let salted = Template::parse("你好#id(1)").expect("salted");
        assert_eq!(salted.source(), "你好");
        assert_eq!(salted.id(), Some(&TextIdSpec::Salt(1)));

        let prefixed = Template::parse("#id(2);你好").expect("prefixed");
        assert_eq!(prefixed.source(), "你好");
        assert_eq!(prefixed.id(), Some(&TextIdSpec::Salt(2)));

        let explicit = Template::parse("アトリ#id(\"speaker.atri\")").expect("explicit");
        assert_eq!(explicit.source(), "アトリ");
        assert_eq!(explicit.id(), Some(&TextIdSpec::Explicit("speaker.atri".into())));

        assert_eq!(crate::parse("你好#id(1)").expect("plain").text, "你好");
        assert!(Template::parse("#id(1)").is_err());
        assert!(Template::parse("你好#id(1)#id(2)").is_err());
        assert!(Template::parse("#strong[你好#id(1)]").is_err());
        assert!(Template::parse("你好#id(\"\")").is_err());
    }
}
