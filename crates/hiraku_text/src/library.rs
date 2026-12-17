use std::sync::LazyLock;

use typst_library::{
    diag::{StrResult, bail},
    foundations::{Content, NativeElement, Scope, Str, Value, elem, func},
    model::{EmphElem, StrongElem},
    text::{LinebreakElem, StrikeElem, TextElem, UnderlineElem},
};

#[elem]
pub(crate) struct RubyElem {
    #[required]
    pub reading: Str,
    #[required]
    pub body: Content,
}

#[elem]
pub(crate) struct ColorElem {
    #[required]
    pub rgba: Str,
    #[required]
    pub body: Content,
}

#[elem]
pub(crate) struct FamilyElem {
    #[required]
    pub name: Str,
    #[required]
    pub body: Content,
}

/// A print-layout return, not a character in the underlying text.
#[elem]
pub(crate) struct LayoutBreakElem {
    #[required]
    pub count: i64,
}

#[elem]
pub(crate) struct CompactElem {
    #[required]
    pub body: Content,
}

#[elem]
pub(crate) struct SingleLineElem {
    #[required]
    pub body: Content,
}

pub(crate) static SCOPE: LazyLock<Scope> = LazyLock::new(|| {
    let mut scope = Scope::deduplicating();
    scope.define_func::<text>();
    scope.define_func::<ruby>();
    scope.define_func::<color>();
    scope.define_func::<family>();
    scope.define_func::<strong>();
    scope.define_func::<emph>();
    scope.define_func::<strike>();
    scope.define_func::<underline>();
    scope.define_func::<linebreak>();
    scope.define_func::<layoutbreak>();
    scope.define_func::<compact>();
    scope.define_func::<singleline>();
    scope.define_func::<id>();
    scope.define("br", LinebreakElem::new().pack());
    scope
});

pub(crate) fn contains(name: &str) -> bool {
    SCOPE.get(name).is_some()
}

fn content(value: Value) -> StrResult<Content> {
    let text = match value {
        Value::Content(content) => return Ok(content),
        Value::Str(text) => text.to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) if value.is_finite() => value.to_string(),
        Value::Bool(value) => value.to_string(),
        _ => bail!("text requires content or a finite scalar value"),
    };
    if text.len() > 64 * 1024 {
        bail!("text exceeds the 64 KiB limit");
    }
    Ok(TextElem::new(text.into()).pack())
}

#[func]
fn text(value: Value) -> StrResult<Content> {
    content(value)
}

/// Zero-width localization tag (`#id[key]`), rendering as empty content.
#[func]
fn id(value: Value) -> StrResult<Content> {
    match value {
        Value::Content(body) if !body.is_empty() => Ok(Content::empty()),
        Value::Str(s) if crate::parser::is_valid_text_id(s.as_str()) => Ok(Content::empty()),
        Value::Int(_) => {
            bail!("integer `#id(n)` salt has been removed; use an explicit key like `#id[key]`")
        }
        _ => bail!("`#id[key]` requires a valid key in brackets (e.g. `#id[speaker.hero]`)"),
    }
}

#[func]
fn ruby(reading: Str, body: Value) -> StrResult<Content> {
    if reading.is_empty() || reading.as_str().contains(['\n', '\r']) {
        bail!("ruby requires a nonempty single-line reading");
    }
    Ok(RubyElem::new(reading, content(body)?).pack())
}

#[func]
fn color(rgba: Str, body: Value) -> StrResult<Content> {
    let hex = rgba.strip_prefix('#').unwrap_or("");
    if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        bail!("color requires #RRGGBB or #RRGGBBAA");
    }
    Ok(ColorElem::new(rgba, content(body)?).pack())
}

/// Select a named font family for the body. Nested selections are scoped.
#[func]
fn family(name: Str, body: Value) -> StrResult<Content> {
    if name.as_str().trim().is_empty() || name.as_str().chars().any(char::is_control) {
        bail!("family requires a nonempty single-line font family name");
    }
    Ok(FamilyElem::new(name, content(body)?).pack())
}

#[func]
fn strong(body: Value) -> StrResult<Content> {
    Ok(StrongElem::new(content(body)?).pack())
}

#[func]
fn emph(body: Value) -> StrResult<Content> {
    Ok(EmphElem::new(content(body)?).pack())
}

#[func]
fn strike(body: Value) -> StrResult<Content> {
    Ok(StrikeElem::new(content(body)?).pack())
}

#[func]
fn underline(body: Value) -> StrResult<Content> {
    Ok(UnderlineElem::new(content(body)?).pack())
}

#[func]
fn linebreak() -> Content {
    LinebreakElem::new().pack()
}

#[func]
fn layoutbreak(count: i64) -> StrResult<Content> {
    if !(1..=65536).contains(&count) {
        bail!("layoutbreak count must be positive and fit the 64 KiB text limit");
    }
    Ok(LayoutBreakElem::new(count).pack())
}

/// Ignore layout-only returns and collapse repeated authored breaks.
#[func]
fn compact(body: Value) -> StrResult<Content> {
    Ok(CompactElem::new(content(body)?).pack())
}

/// Omit authored line breaks, for layout in a constrained text field.
#[func]
fn singleline(body: Value) -> StrResult<Content> {
    Ok(SingleLineElem::new(content(body)?).pack())
}
