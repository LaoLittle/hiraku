//! A directory snapshot owns the texts. This index keeps only declarations and the
//! dependency edges actually requested, keyed by indices into that same snapshot.
use crate::authoring::{ScriptDomain, script_domain};
use hiraku_script::{Program, ScriptSource, project::{import_owner, references::{SourceExports, SourceReferences}}};
use std::{collections::{BTreeMap, BTreeSet}, ops::Bound, sync::{LazyLock, OnceLock}};

// Native imports and imports of the embedded profile library participate in
// alias resolution, but never produce user-file IDs.
static ENGINE_NAMES: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    let mut names: BTreeSet<_> = crate::script::capabilities::story_manifest()
        .callable_name_candidates().map(|(name, _)| name).collect();
    let profile = crate::script::stdlib::profile_source(ScriptDomain::Story);
    let program = hiraku_script::parse_program(&profile.source).expect("embedded profile must parse");
    let namespace = profile.namespace.expect("embedded profile namespace");
    names.extend(SourceExports::collect(&program).names.into_iter().map(|name| format!("{namespace}.{name}")));
    names
});

#[derive(Default)]
struct Unit {
    namespace: Option<String>,
    exports: BTreeSet<String>,
    dependencies: OnceLock<Result<Dependencies, String>>,
}

struct Dependencies {
    modules: Vec<usize>,
    calls: BTreeSet<Option<String>>,
}

pub(super) struct StoryIndex {
    paths: BTreeMap<String, usize>,
    modules: BTreeMap<String, usize>,
    // Navigable scripts can supply unqualified globals, functions, and extensions
    // without being navigation targets themselves. Do not execute their entries.
    bare: BTreeMap<String, Vec<usize>>,
    extensions: BTreeMap<String, Vec<usize>>,
    hooks: Vec<usize>,
    units: Vec<Unit>,
}

impl StoryIndex {
    pub(super) fn new(sources: &[ScriptSource], mut visit: impl FnMut(usize, &Program)) -> Result<Self, String> {
        let mut index = Self {
            paths: BTreeMap::new(), modules: BTreeMap::new(),
            bare: BTreeMap::new(), extensions: BTreeMap::new(), hooks: Vec::new(),
            units: (0..sources.len()).map(|_| Unit::default()).collect(),
        };
        // Build in pathname order, both for reproducible diagnostics and stable
        // declaration-provider ordering independent of VFS enumeration order.
        let mut order: Vec<_> = (0..sources.len()).filter(|&id| script_domain(&sources[id].path) == Some(ScriptDomain::Story)).collect();
        order.sort_unstable_by(|&a, &b| sources[a].path.cmp(&sources[b].path));
        for id in order {
            let source = &sources[id];
            if index.paths.insert(source.path.clone(), id).is_some() {
                return Err(format!("duplicate script path `{}`", source.path));
            }
            let (header, exports) = match hiraku_script::parse_program(&source.source) {
                Ok(program) => {
                    visit(id, &program);
                    let exports = SourceExports::collect(&program);
                    (program.module.map(|decl| decl.name), exports)
                }
                // Do not reject unrelated, unfinished chapters. Preserve a valid
                // module header so importing a broken library reports its own error.
                Err(_) => (module_header(&source.source), SourceExports::default()),
            };
            let namespace = header.or_else(|| source.namespace.clone());
            if let Some(name) = &namespace {
                if let Some(old) = index.modules.insert(name.clone(), id) {
                    return Err(format!("duplicate module `{name}` in `{}` and `{}`", sources[old].path, source.path));
                }
                index.units[id].exports = exports.names;
            } else {
                for name in exports.names { index.bare.entry(name).or_default().push(id); }
                for name in exports.members { index.extensions.entry(name).or_default().push(id); }
                if exports.statement_hook { index.hooks.push(id); }
            }
            index.units[id].namespace = namespace;
        }
        Ok(index)
    }

    /// The entry's closure plus that of each extra library: a navigation
    /// whose retained session values reference those libraries' code or types.
    pub(super) fn sources_for(&self, sources: &[ScriptSource], entry: &str, libraries: &[String], resolve_path: impl Fn(&str, &str) -> String) -> Result<Vec<usize>, String> {
        let &entry_id = self.paths.get(entry).ok_or_else(|| format!("story entry `{entry}` is missing"))?;
        if let Some(name) = &self.units[entry_id].namespace {
            return Err(format!("library module `{name}` cannot be a story entry or navigation target"));
        }
        let mut selected = BTreeSet::new();
        let mut entries = vec![entry_id];
        entries.extend(libraries.iter().filter_map(|path| self.paths.get(path).copied()));
        let mut visited_entries = BTreeSet::new();
        let mut dynamic = false;
        while let Some(origin) = entries.pop() {
            if !visited_entries.insert(origin) { continue; }
            let mut pending = self.hooks.clone();
            pending.push(origin);
            let mut visited = BTreeSet::new();
            while let Some(id) = pending.pop() {
                if !dynamic && !visited.insert(id) { continue; }
                if !selected.insert(id) && dynamic { continue; }
                let deps = self.units[id].dependencies.get_or_init(|| self.dependencies(sources, id)).as_ref().map_err(Clone::clone)?;
                pending.extend(deps.modules.iter().copied());
                if dynamic { continue; } // Every navigable target is already on the worklist.
                // story.call uses the active navigation path, even when invoked by
                // an exported function defined in a differently located library.
                for call in &deps.calls {
                    if let Some(path) = call {
                        let target = resolve_path(&sources[origin].path, path);
                        // Unavailable targets are rejected by the navigation boundary,
                        // which preserves a resumable caller; not a compile-time error.
                        if let Some(&next) = self.paths.get(&target) && self.units[next].namespace.is_none() {
                            entries.push(next);
                        }
                    } else {
                        dynamic = true;
                        entries.extend(self.paths.values().copied().filter(|&id| self.units[id].namespace.is_none()));
                        break;
                    }
                }
            }
        }
        let mut selected: Vec<_> = selected.into_iter().collect();
        selected.sort_unstable_by(|&a, &b| sources[a].path.cmp(&sources[b].path));
        Ok(selected)
    }

    fn dependencies(&self, sources: &[ScriptSource], id: usize) -> Result<Dependencies, String> {
        let source = &sources[id];
        let program = hiraku_script::parse_program(&source.source).map_err(|errors| {
            let mut map = hiraku_script::SourceMap::new();
            map.insert(&source.path, &source.source);
            let diagnostics: Vec<_> = errors.iter().map(|error| error.diagnostic(hiraku_script::SourceId::new(&source.path))).collect();
            hiraku_script::render_diagnostics(&diagnostics, &map, hiraku_script::RenderOptions::terminal())
        })?;
        let facts = SourceReferences::collect(&program, "story.call").map_err(|error| format!("{}: {error}", source.path))?;
        let mut modules = BTreeSet::new();
        let mut aliases = BTreeSet::new();
        let mut call_imported = false;
        for (path, wildcard) in &facts.imports {
            let owner = import_owner(&self.modules, path, *wildcard);
            if let Some((&id, member)) = owner {
                modules.insert(id);
                match member {
                    Some(member) => { aliases.insert(member); }
                    None if *wildcard => aliases.extend(self.units[id].exports.iter().map(String::as_str)),
                    None => {}
                }
            }
            // Embedded profile and native namespaces are available to the actual
            // compiler but have no source index here. Native imports also shadow
            // unqualified declarations in other navigable files.
            let prefix = format!("{path}.");
            let mut descendants = ENGINE_NAMES.range::<str, _>((Bound::Included(prefix.as_str()), Bound::Unbounded))
                .take_while(|name| name.starts_with(&prefix)).peekable();
            let exact = ENGINE_NAMES.contains(path);
            if owner.is_none() && !exact && descendants.peek().is_none() && path != "profile" && !path.starts_with("profile.") {
                return Err(format!("{}: unknown module `{path}`; only declared libraries can be imported", source.path));
            }
            if *wildcard {
                aliases.extend(descendants.filter_map(|name| name.strip_prefix(&prefix)));
            } else if exact {
                aliases.insert(path.rsplit('.').next().unwrap_or(path));
            }
            call_imported |= (path == "story" && *wildcard) || (path == "story.call" && !*wildcard);
        }
        let mut implicit = BTreeSet::new();
        for path in &facts.names {
            let root = path.split('.').next().unwrap_or(path);
            if aliases.contains(root) { continue; }
            // A qualified export wins before treating its root as an unqualified
            // variable or its members as nested module names.
            if path.match_indices('.').any(|(dot, _)| {
                let rest = &path[dot + 1..];
                self.modules.get(&path[..dot]).is_some_and(|id| modules.contains(id)
                    && self.units[*id].exports.contains(rest.split('.').next().unwrap_or(rest)))
            }) { continue; }
            if let Some(providers) = self.bare.get(root) { implicit.extend(providers.iter().copied()); }
            // Keep namespace identities for the compiler's precise "not visible;
            // import its module" check, without silently granting that import.
            if !ENGINE_NAMES.contains(path) &&
                let Some(owner) = path.rmatch_indices('.').find_map(|(dot, _)| self.modules.get(&path[..dot]))
            {
                implicit.insert(*owner);
            }
        }
        for member in &facts.members {
            if let Some(providers) = self.extensions.get(member) { modules.extend(providers); }
        }
        modules.append(&mut implicit);
        let mut modules: Vec<_> = modules.into_iter().collect();
        modules.sort_unstable_by(|&a, &b| sources[b].path.cmp(&sources[a].path));
        let calls = facts.calls.into_iter().filter_map(|(name, path)| {
            (name == "story.call" || call_imported).then_some(path)
        }).collect();
        Ok(Dependencies { modules, calls })
    }
}

// Error recovery only: parse the first statement with the real parser, stopping
// at a *token* separator (not a newline buried inside a comment or literal).
fn module_header(source: &str) -> Option<String> {
    use hiraku_script::lex::TokenKind;
    let mut end = 0;
    let mut started = false;
    for token in hiraku_script::lex::tokenize(source) {
        let start = end;
        end += token.len as usize;
        match token.kind {
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => {}
            TokenKind::NewLine | TokenKind::Semi if started => break,
            TokenKind::NewLine | TokenKind::Semi => {}
            TokenKind::Ident if !started && &source[start..end] == "module" => started = true,
            _ if !started => return None,
            _ => {}
        }
    }
    hiraku_script::parse_program(&source[..end]).ok()?.module.map(|header| header.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources(files: &[(&str, &str)]) -> Vec<ScriptSource> {
        files.iter().map(|&(path, source)| ScriptSource {
            path: path.into(), source: source.into(), namespace: None,
        }).collect()
    }

    fn selected<'a>(sources: &'a [ScriptSource], entry: &str) -> Result<Vec<&'a str>, String> {
        let index = StoryIndex::new(sources, |_, _| {})?;
        index.sources_for(sources, entry, &[], |origin, target| {
            let parent = std::path::Path::new(origin).parent().unwrap();
            crate::vfs::normalize_relative_path(&parent.join(target)).to_string_lossy().into_owned()
        }).map(|ids| ids.into_iter().map(|id| sources[id].path.as_str()).collect())
    }

    #[test]
    fn paths_are_not_names_and_only_reachable_declarations_are_linked() {
        let files = sources(&[
            ("elsewhere.hks", "module world.npcs\nimport people.alice\nglobal fn greet() { alice() }"),
            ("root.hks", "module world\nglobal var invalid = unknown()"),
            ("unrelated.hks", "global fn greet() { unrelated() }"),
            ("a.hks", "module people\nglobal fn alice() { legacy() }"),
            ("entry.hks", "import world.npcs.*\ngreet()"),
            ("legacy.hks", "global fn legacy() { log(\"world.ignored\") }"),
            ("else.ui.hks", "module people"),
            ("qualified.hks", "world.npcs.greet()"),
            ("shadow.hks", "let legacy = 2\nlet world = .{ npcs: 4 }\nlog(\"${legacy + world.npcs}\")"),
        ]);
        assert_eq!(selected(&files, "entry.hks").unwrap(), ["a.hks", "elsewhere.hks", "entry.hks", "legacy.hks"]);
        assert_eq!(selected(&files, "qualified.hks").unwrap(), ["a.hks", "elsewhere.hks", "legacy.hks", "qualified.hks"]);
        assert_eq!(selected(&files, "shadow.hks").unwrap(), ["shadow.hks"]);
        assert!(selected(&files, "legacy/no-entry.hks").unwrap_err().contains("missing"));
        assert!(selected(&files, "elsewhere.hks").unwrap_err().contains("library"));
    }

    #[test]
    fn calls_use_the_active_entry_as_origin_and_goto_is_not_a_link_edge() {
        let files = sources(&[
            ("one/main.hks", "import helpers.*\nrun()"),
            ("lib/helpers.hks", "module helpers\nimport story.call\nglobal fn run() { call(\"next.hks\") }"),
            ("one/next.hks", "story.call(\"../two/main.hks\")"),
            ("two/main.hks", "import helpers.*\nrun()"),
            ("two/next.hks", "story.goto(\"../other.hks\")"),
            ("other.hks", "syntax !"),
        ]);
        assert_eq!(selected(&files, "one/main.hks").unwrap(), ["lib/helpers.hks", "one/main.hks", "one/next.hks", "two/main.hks", "two/next.hks"]);
    }

    #[test]
    fn escaped_or_dynamic_calls_include_all_navigable_files_but_not_all_libraries() {
        for call in ["let target = \"part.hks\"; story.call(target)", "import story.*\nlet navigate = call; navigate(\"part.hks\")"] {
            let files = sources(&[
                ("start.hks", call), ("part.hks", "import needed"),
                ("a.hks", "module needed"), ("b.hks", "module unused"), ("c.ui.hks", "0"),
            ]);
            assert_eq!(selected(&files, "start.hks").unwrap(), ["a.hks", "part.hks", "start.hks"]);
        }
    }

    #[test]
    fn missing_import_and_duplicate_names_are_deterministic() {
        let files = sources(&[("z.hks", "module same"), ("a.hks", "/* comment */ module same\n???"), ("entry.hks", "0")]);
        assert_eq!(selected(&files, "entry.hks").unwrap_err(), "duplicate module `same` in `a.hks` and `z.hks`");
        let files = sources(&[("entry.hks", "import absent"), ("absent.hks", "0")]);
        assert!(selected(&files, "entry.hks").unwrap_err().contains("unknown module `absent`"));
    }
}
