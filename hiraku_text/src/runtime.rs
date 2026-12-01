use std::{collections::HashMap, num::NonZeroU32, ops::Range, sync::LazyLock};

use comemo::Track;
use typst_library::{
    Library, LibraryBuilder, World,
    diag::{FileError, FileResult, bail},
    engine::{Route, Sink, Traced},
    foundations::{
        Binding, Bytes, Content, Datetime, Duration, Module, NativeRuleMap, Scope, SequenceElem,
    },
    model::{EmphElem, StrongElem},
    routines::Routines,
    text::{Font, FontBook, LinebreakElem, StrikeElem, TextElem, UnderlineElem},
};
use typst_syntax::{DiagSpanKind, FileId, Source, Span};
use typst_utils::LazyHash;

use crate::{
    Document, Ruby, TextError, TextStyle,
    library::{ColorElem, CompactElem, FamilyElem, LayoutBreakElem, RubyElem, SingleLineElem},
};

static ROUTINES: Routines = Routines {
    rules: NativeRuleMap::new,
    eval_string: typst_eval::eval_string,
    eval_closure: typst_eval::eval_closure,
    realize: |_, _, _, _, _, _| bail!(Span::detached(), "VN text does not support Typst layout"),
    layout_frame: |_, _, _, _, _| bail!(Span::detached(), "VN text does not support Typst layout"),
    html_module: || Module::anonymous(Scope::new()),
    html_mathml_body: |_, _| None,
    html_span_filled: |content, _| content,
};

static LIBRARY: LazyLock<Library> = LazyLock::new(|| {
    let mut library = LibraryBuilder::from_routines(&ROUTINES).build();
    library.global = Module::anonymous(crate::library::SCOPE.clone());
    library.math = Module::anonymous(Scope::new());
    library.std = Binding::detached(Module::anonymous(Scope::new()));
    library
});

struct InlineWorld {
    library: LazyHash<Library>,
    book: LazyHash<FontBook>,
    source: Source,
}

impl World for InlineWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }
    fn book(&self) -> &LazyHash<FontBook> {
        &self.book
    }
    fn main(&self) -> FileId {
        self.source.id()
    }
    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.source.id() {
            Ok(self.source.clone())
        } else {
            Err(FileError::AccessDenied)
        }
    }
    fn file(&self, _id: FileId) -> FileResult<Bytes> {
        Err(FileError::AccessDenied)
    }
    fn font(&self, _index: usize) -> Option<Font> {
        None
    }
    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        None
    }
}

pub(crate) fn evaluate(
    code: String,
    scope: Scope,
    mappings: &[(Range<usize>, Range<usize>)],
) -> Result<Document, TextError> {
    let mut library = LIBRARY.clone();
    library.global = Module::anonymous(scope);
    let world = InlineWorld {
        library: LazyHash::new(library),
        book: LazyHash::new(FontBook::new()),
        source: Source::detached(code),
    };
    let traced = Traced::default();
    let route = Route::default();
    let mut sink = Sink::new();
    let world_ref: &dyn World = &world;
    let result = typst_eval::eval(
        world_ref.track(),
        &world.library,
        traced.track(),
        sink.track_mut(),
        route.track(),
        &world.source,
    );
    comemo::evict(1);
    let module = result.map_err(|errors| {
        let error = &errors[0];
        let range = match error.span.get() {
            DiagSpanKind::Number { num, sub_range, .. } => world.source.range(num, sub_range),
            _ => None,
        }
        .unwrap_or(0..0);
        TextError::new(error.message.to_string(), original_range(range, mappings))
    })?;
    document(&module.content()).map_err(|mut error| {
        error.range = original_range(error.range, mappings);
        error
    })
}

fn original_range(range: Range<usize>, mappings: &[(Range<usize>, Range<usize>)]) -> Range<usize> {
    mappings
        .iter()
        .find(|(generated, _)| generated.start <= range.start && range.start < generated.end)
        .map(|(_, original)| original.clone())
        .unwrap_or(0..0)
}

fn document(content: &Content) -> Result<Document, TextError> {
    let mut output = Document::default();
    append_content(
        content,
        0,
        TextStyle::default(),
        None,
        LineFlow::default(),
        &mut Expansion::default(),
        &mut output,
    )?;
    Ok(output)
}

#[derive(Clone, Copy, Default)]
struct LineFlow {
    compact_from: Option<usize>,
    single_line: bool,
}

#[derive(Default)]
struct Expansion<'a> {
    families: HashMap<&'a str, NonZeroU32>,
    bytes: usize,
}

impl Expansion<'_> {
    fn charge(&mut self, bytes: usize) -> Result<(), TextError> {
        self.bytes += bytes;
        if self.bytes > 64 * 1024 {
            return Err(TextError::new("expanded rich text exceeds the 64 KiB limit", 0..0));
        }
        Ok(())
    }
}

fn append_content<'a>(
    content: &'a Content,
    depth: usize,
    mut style: TextStyle,
    family: Option<&'a str>,
    mut flow: LineFlow,
    state: &mut Expansion<'a>,
    output: &mut Document,
) -> Result<(), TextError> {
    if depth > 64 {
        return Err(TextError::new("rich text nesting limit exceeded", 0..0));
    }
    if content.is_empty() {
        return Ok(());
    }
    if let Some(sequence) = content.to_packed::<SequenceElem>() {
        for child in &sequence.children {
            append_content(child, depth + 1, style, family, flow, state, output)?;
        }
        return Ok(());
    }
    if let Some(elem) = content.to_packed::<LayoutBreakElem>() {
        state.charge(elem.count as usize)?;
        if flow.compact_from.is_none() {
            let index = output.styles.len() as u32;
            if let Some((_, count)) = output.layout_breaks.last_mut().filter(|(at, _)| *at == index) {
                *count += elem.count as u32;
            } else {
                output.layout_breaks.push((index, elem.count as u32));
            }
        }
        return Ok(());
    }
    let text = if let Some(elem) = content.to_packed::<TextElem>() {
        Some(elem.text.as_str())
    } else if content.to_packed::<LinebreakElem>().is_some() {
        Some("\n")
    } else {
        None
    };
    if let Some(text) = text {
        state.charge(text.len())?;
        let count = if (flow.single_line || flow.compact_from.is_some()) && text.contains('\n') {
            let mut count = 0;
            for ch in text.chars() {
                if ch == '\n' && (flow.single_line || flow.compact_from.is_some_and(|start|
                    output.text.len() > start && output.text.ends_with('\n'))) {
                    continue;
                }
                output.text.push(ch);
                count += 1;
            }
            count
        } else {
            output.text.push_str(text);
            text.chars().count()
        };
        if count != 0 {
            style.family = family.map(|name| {
                *state.families.entry(name).or_insert_with(|| {
                    output.families.push(name.into());
                    NonZeroU32::new(output.families.len() as u32)
                        .expect("one family per character at most")
                })
            });
            output.styles.extend(std::iter::repeat_n(style, count));
        }
        return Ok(());
    }
    let body = if let Some(elem) = content.to_packed::<CompactElem>() {
        flow.compact_from.get_or_insert(output.text.len());
        &elem.body
    } else if let Some(elem) = content.to_packed::<SingleLineElem>() {
        flow.single_line = true;
        &elem.body
    } else if let Some(elem) = content.to_packed::<StrongElem>() {
        style.bold = true;
        &elem.body
    } else if let Some(elem) = content.to_packed::<EmphElem>() {
        style.italic = true;
        &elem.body
    } else if let Some(elem) = content.to_packed::<StrikeElem>() {
        style.strike = true;
        &elem.body
    } else if let Some(elem) = content.to_packed::<UnderlineElem>() {
        style.underline = true;
        &elem.body
    } else if let Some(elem) = content.to_packed::<FamilyElem>() {
        return append_content(
            &elem.body,
            depth + 1,
            style,
            Some(elem.name.as_str()),
            flow,
            state,
            output,
        );
    } else if let Some(elem) = content.to_packed::<RubyElem>() {
        let start = output.styles.len() as u32;
        let byte_start = output.text.len();
        let ruby_count = output.ruby.len();
        append_content(&elem.body, depth + 1, style, family, flow, state, output)?;
        let base = &output.text[byte_start..];
        if base.is_empty() || base.contains(['\n', '\r']) || output.ruby.len() != ruby_count {
            return Err(TextError::new(
                "ruby requires nonempty single-line base; nested ruby is disabled",
                0..0,
            ));
        }
        output.ruby.push(Ruby {
            start,
            end: output.styles.len() as u32,
            reading: elem.reading.to_string(),
        });
        return Ok(());
    } else if let Some(elem) = content.to_packed::<ColorElem>() {
        let hex = &elem.rgba[1..];
        let mut color = [255; 4];
        for (i, channel) in color.iter_mut().enumerate().take(hex.len() / 2) {
            *channel = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                .map_err(|_| TextError::new("invalid color", 0..0))?;
        }
        style.color = Some(color);
        &elem.body
    } else {
        return Err(TextError::new("unsupported Typst content in VN text", 0..0));
    };
    append_content(body, depth + 1, style, family, flow, state, output)
}
