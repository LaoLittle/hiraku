//! Context-aware floating autocomplete popup for Dialogue `#` rich-text directives,
//! `#env.*` variables, project assets, script targets, `AuthoringIndex` project facts
//! (Story + UI profile keys, save slots, globals, functions, UI screens), and Hiraku `.hks` code fields.

use std::collections::BTreeSet;

use bevy::{
    feathers::constants::fonts,
    input_focus::InputFocus,
    picking::cursor::EntityCursor,
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit},
    window::{PrimaryWindow, SystemCursorIcon},
};

use crate::model::{
    EditorProject,
    authoring::{AuthoringIndex, TypeResolution},
    command_list::{escape_hks_string, semantic::profile_kind_hks},
    graph::display_script_name,
};
use crate::theme::colors;
use crate::ui::start_screen::AppViewMode;

/// Semantic completion domain attached to any `FeathersTextInput` that supports autocomplete.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AutocompleteContext {
    #[default]
    RichText,
    Speaker,
    Background,
    Character,
    Audio,
    ScriptTarget,
    HksCode,
}

#[derive(Clone, Debug)]
pub struct CompletionSuggestion {
    pub label: String,
    pub insert_text: String,
    pub detail: String,
    /// Number of Unicode characters to move the caret backward after inserting `insert_text`.
    pub caret_back_chars: usize,
    /// Number of Unicode characters immediately before the caret to replace.
    pub replace_chars: usize,
}

#[derive(Resource, Default)]
pub struct AutocompleteState {
    pub active_input: Option<Entity>,
    pub items: Vec<CompletionSuggestion>,
    pub selected: usize,
    pub anchor_logical: Vec2,
    pub anchor_above_y: f32,
    pub dismissed_for_text: Option<String>,
    pub revision: u64,
    last_built_revision: u64,
    last_observed_entity: Option<Entity>,
    last_observed_text: String,
    last_observed_cursor: usize,
    cached_env_vars_rev: u64,
    cached_env_vars: Vec<String>,
    cached_speakers_rev: u64,
    cached_speakers: Vec<String>,
    cached_index_rev: u64,
    cached_index: AuthoringIndex,
}

impl AutocompleteState {
    pub fn is_open(&self) -> bool {
        self.active_input.is_some() && !self.items.is_empty()
    }

    pub fn close(&mut self) {
        if self.active_input.is_some() || !self.items.is_empty() {
            self.active_input = None;
            self.items.clear();
            self.selected = 0;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct AutocompletePopupRoot;

#[derive(Component, Clone, Copy, Default)]
struct AutocompleteRowItem {
    index: usize,
}

pub struct AutocompletePlugin;

impl Plugin for AutocompletePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AutocompleteState>().add_systems(
            Update,
            (
                update_autocomplete_suggestions,
                handle_autocomplete_keyboard,
                rebuild_autocomplete_popup_on_change,
            )
                .chain(),
        );
    }
}

/// Floating popup overlay mounted inside `WorkbenchRootNode` at high ZIndex so it never clips.
pub fn autocomplete_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            min_width: px(248),
            max_width: px(340),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(4)),
            row_gap: px(2),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(7)),
        }
        ZIndex(130)
        AutocompletePopupRoot
        BackgroundColor({Color::srgba(0.105, 0.118, 0.138, 0.98)})
        BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.65))
        Pickable::default()
    }
}

/// Static catalog of all built-in `hiraku_text` rich-text `#` directives (`hiraku_text/src/library.rs`).
const RICH_TEXT_DIRECTIVES: &[(&str, &str, &str, usize)] = &[
    ("#ruby", "#ruby(\"\")[]", "Ruby / furigana annotation", 4),
    ("#color", "#color(\"#\")[]", "Colored text (#RRGGBB / #RRGGBBAA)", 4),
    ("#family", "#family(\"\")[]", "Scoped font family", 4),
    ("#strong", "#strong[]", "Bold emphasis", 1),
    ("#emph", "#emph[]", "Italic emphasis", 1),
    ("#underline", "#underline[]", "Underline span", 1),
    ("#strike", "#strike[]", "Strikethrough span", 1),
    ("#br;", "#br;", "Linebreak constant", 0),
    ("#linebreak", "#linebreak()", "Explicit linebreak", 0),
    ("#layoutbreak", "#layoutbreak(1)", "Print-layout return", 1),
    ("#compact", "#compact[]", "Collapse repeated breaks", 1),
    ("#singleline", "#singleline[]", "Omit authored line breaks", 1),
    ("#id", "#id[]", "Translation catalog ID", 1),
    ("#text", "#text()", "Format scalar or content value", 1),
    ("#env.", "#env.", "Runtime env variable interpolation", 0),
    ("#let", "#let name = ;", "Local template binding", 1),
];

/// Standard Hiraku script API snippets & keywords for Raw / Expression / Code completion.
const HKS_CODE_SNIPPETS: &[(&str, &str, &str, usize)] = &[
    ("story.goto", "story.goto(@)", "Jump to script module", 1),
    ("story.call", "story.call(@)", "Call script module & return", 1),
    ("profile.read", "profile.read<Bool>(\"\") ?: false", "Read persistent profile key", 10),
    ("profile.write", "profile.write(\"\", true)", "Write persistent profile key", 8),
    ("storage.save", "storage.save(\"\")", "Save checkpoint to slot", 2),
    ("storage.load", "storage.load(\"\")", "Load checkpoint from slot", 2),
    ("storage.delete", "storage.delete(\"\")", "Delete save slot", 2),
    ("storage.exists", "storage.exists(\"\")", "Check whether save slot exists", 2),
    ("ui.open", "ui.open(@, ())", "Open UI modal screen with props", 5),
    ("ui.openRole", "ui.openRole(roles.settings, ())", "Open built-in UI role modal", 0),
    ("ui.set", "ui.set(roles.dialogue, @)", "Bind UI screen to built-in role", 1),
    ("bg", "bg(\"\")", "Set background texture", 2),
    ("cg", "cg(\"\")", "Set CG texture", 2),
    ("scene.clearPictures", "scene.clearPictures()", "Clear active pictures", 0),
    ("char.show", "char(\"\").pose(\"\").show()", "Show character with pose", 17),
    ("char.hide", "char(\"\").hide()", "Hide character sprite", 9),
    ("char", "char(\"\").motion(\"\").show()", "Stage character with motion", 19),
    (".motion", ".motion(\"\")", "Looping actor motion", 2),
    (".play", ".play(\"\").await()", "One-shot actor motion clip", 10),
    (".stopMotion", ".stopMotion()", "Stop active actor motion", 0),
    ("bgm", "bgm(\"\")", "Play background music", 2),
    ("audio.stop", "audio.stop(.bgm)", "Stop audio channel", 1),
    ("audio.volume", "audio.volume(.bgm, 0.5)", "Adjust audio channel volume", 1),
    ("sfx", "sfx(\"\")", "Play sound effect", 2),
    ("delay", "delay().time(1s).await()", "Wait duration", 11),
    ("choice", "choice {\n    option(\"\") {\n    }\n}", "Player choice block", 10),
    ("if", "if () {\n}", "Conditional branch", 4),
    ("while", "while () {\n}", "Loop block", 4),
    ("@root.", "@root.", "Root module path", 0),
    ("global", "global ", "Declare global variable", 0),
];

const UI_ROLE_SYMBOLS: &[(&str, &str, bool)] = &[
    ("roles.dialogue", "Built-in dialogue UI role", false),
    ("roles.choice", "Built-in choice UI role", false),
    ("roles.title", "Built-in title screen UI role", true),
    ("roles.menu", "Built-in pause menu UI role", true),
    ("roles.save", "Built-in save screen UI role", true),
    ("roles.load", "Built-in load screen UI role", true),
    ("roles.history", "Built-in backlog UI role", true),
    ("roles.settings", "Built-in settings UI role", true),
    ("roles.gallery", "Built-in gallery UI role", true),
    ("roles.loading", "Built-in loading UI role", false),
    ("roles.book", "Built-in book UI role", true),
];

fn resolve_authoring_index<'a>(
    project: &'a EditorProject,
    scratch: &'a mut Option<AuthoringIndex>,
) -> &'a AuthoringIndex {
    let hks_count = project
        .documents
        .keys()
        .filter(|p| p.ends_with(".hks"))
        .count();
    let up_to_date = hks_count == 0
        || (project.authoring_index.documents.len() == hks_count
            && project.documents.iter().all(|(p, d)| {
                !p.ends_with(".hks")
                    || project
                        .authoring_index
                        .documents
                        .get(p)
                        .is_some_and(|f| f.source_revision == d.source_generation)
            }));
    if up_to_date {
        &project.authoring_index
    } else {
        let idx = scratch.insert(project.authoring_index.clone());
        idx.sync_project(project);
        idx
    }
}

/// Computes fuzzy-filtered context suggestions for `(context, text, cursor_byte)`.
pub fn compute_suggestions(
    context: AutocompleteContext,
    text: &str,
    cursor_byte: usize,
    project: &EditorProject,
    env_vars: &[String],
    speakers: &[String],
) -> Vec<CompletionSuggestion> {
    let mut scratch_index = None;
    let index = resolve_authoring_index(project, &mut scratch_index);
    compute_suggestions_with_index(context, text, cursor_byte, project, index, env_vars, speakers)
}

fn compute_suggestions_with_index(
    context: AutocompleteContext,
    text: &str,
    cursor_byte: usize,
    project: &EditorProject,
    index: &AuthoringIndex,
    env_vars: &[String],
    speakers: &[String],
) -> Vec<CompletionSuggestion> {
    let clamped = clamp_to_char_boundary(text, cursor_byte);
    let prefix = &text[..clamped];

    match context {
        AutocompleteContext::RichText => compute_rich_text_suggestions(prefix, env_vars),
        AutocompleteContext::ScriptTarget => {
            let query = prefix.trim().to_ascii_lowercase();
            let active = project.active_tab.as_deref().unwrap_or("startup.hks");
            let replace_chars = prefix.chars().count();
            let mut out = Vec::new();
            for (path, doc) in &project.documents {
                if !path.ends_with(".hks") || doc.is_ui_script {
                    continue;
                }
                let rel = EditorProject::format_relative_script_target(active, path);
                let score_match = query.is_empty()
                    || rel.to_ascii_lowercase().contains(&query)
                    || path.to_ascii_lowercase().contains(&query);
                if score_match && rel != prefix.trim() {
                    out.push(CompletionSuggestion {
                        label: rel.clone(),
                        insert_text: rel,
                        detail: display_script_name(path),
                        caret_back_chars: 0,
                        replace_chars,
                    });
                }
            }
            out.truncate(8);
            out
        }
        AutocompleteContext::Background => {
            let pairs = project.assets.texture_candidates();
            filter_asset_pair_list(prefix, &pairs, "Texture")
        }
        AutocompleteContext::Character => {
            let pairs = project.assets.character_candidates();
            filter_asset_pair_list(prefix, &pairs, "Character")
        }
        AutocompleteContext::Audio => {
            let pairs = project.assets.audio_candidates("all");
            filter_asset_pair_list(prefix, &pairs, "Audio")
        }
        AutocompleteContext::Speaker => {
            let mut pool: BTreeSet<String> = BTreeSet::new();
            for (id, display) in project.assets.character_candidates() {
                pool.insert(id);
                if !display.is_empty() {
                    pool.insert(display);
                }
            }
            for s in speakers {
                pool.insert(s.clone());
            }
            let list: Vec<String> = pool.into_iter().collect();
            filter_simple_list(prefix, &list, "Speaker")
        }
        AutocompleteContext::HksCode => {
            // 1. Inside `profile.read...("...")` / `profile.write...("...")` -> Story + UI profile keys!
            let profile_hits = compute_profile_key_arg_suggestions(prefix, text, clamped, index);
            if !profile_hits.is_empty() {
                return profile_hits;
            }
            // 2. Inside `storage.*("...")` -> discovered valid save slots + standard slot presets!
            let slot_hits = compute_save_slot_arg_suggestions(prefix, text, clamped, index);
            if !slot_hits.is_empty() {
                return slot_hits;
            }
            // 3. Inside `ui.open(.` / `ui.set(.` -> built-in UI role symbols & discovered UI screens!
            let ui_target_hits = compute_ui_target_arg_suggestions(prefix, project, index);
            if !ui_target_hits.is_empty() {
                return ui_target_hits;
            }
            // 4. Offer `#` rich text inside quoted strings in Raw/Code mode.
            let rich = compute_rich_text_suggestions(prefix, env_vars);
            if !rich.is_empty() {
                return rich;
            }
            // 5. Offer `@` module path & UI screen completions (`@adv02`, `@ui.dialogue.view`).
            let at_mods = compute_at_module_suggestions_with_index(prefix, project, index);
            if !at_mods.is_empty() {
                return at_mods;
            }
            // 6. HKS builtins + AuthoringIndex globals, active-script bindings, and project functions!
            let active = project.active_tab.as_deref().unwrap_or("startup.hks");
            compute_hks_code_suggestions_with_index(prefix, env_vars, Some((index, active)))
        }
    }
}

/// Extracts `(partial_key, has_open_quote)` when the caret sits in the first string argument of
/// `callee_prefixes` (e.g. `profile.read<Bool>("cg/` or `storage.save("sl`).
fn extract_first_string_arg_context<'a>(
    prefix: &'a str,
    callee_prefixes: &[&str],
) -> Option<(&'a str, bool)> {
    let open_paren = prefix.rfind('(')?;
    let head = prefix[..open_paren].trim_end();
    let head_base = if let Some(lt) = head.rfind('<')
        && head.ends_with('>')
        && lt < head.len()
    {
        head[..lt].trim_end()
    } else {
        head
    };
    let matched = callee_prefixes.iter().any(|callee| {
        head_base
            .strip_suffix(callee)
            .is_some_and(|before| {
                before
                    .chars()
                    .next_back()
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
            })
    });
    if !matched {
        return None;
    }
    let inside = &prefix[open_paren + 1..];
    let trimmed = inside.trim_start();
    if let Some(after_quote) = trimmed.strip_prefix('"') {
        // Must still be inside the first quoted string (no unescaped closing quote yet).
        let mut esc = false;
        for ch in after_quote.chars() {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                return None;
            }
        }
        Some((after_quote, true))
    } else if trimmed.is_empty() {
        Some(("", false))
    } else {
        None
    }
}

fn compute_profile_key_arg_suggestions(
    prefix: &str,
    full_text: &str,
    cursor_byte: usize,
    index: &AuthoringIndex,
) -> Vec<CompletionSuggestion> {
    let Some((partial, has_open_quote)) =
        extract_first_string_arg_context(prefix, &["profile.read", "profile.write"])
    else {
        return Vec::new();
    };
    if index.profile_keys.is_empty() {
        return Vec::new();
    }
    let has_closing_quote = full_text[cursor_byte..].starts_with('"');
    let replace_chars = partial.chars().count();
    let query = partial.to_ascii_lowercase();
    let mut out = Vec::new();
    for facts in index.profile_keys.values() {
        if !query.is_empty() && !facts.key.to_ascii_lowercase().contains(&query) {
            continue;
        }
        if facts.key == partial {
            continue;
        }
        let escaped = escape_hks_string(&facts.key);
        let insert_text = match (has_open_quote, has_closing_quote) {
            (true, true) => escaped,
            (true, false) => format!("{escaped}\""),
            (false, _) => format!("\"{escaped}\""),
        };
        let detail = match &facts.inferred_type {
            TypeResolution::Known(kind) => format!("Profile key · {}", profile_kind_hks(kind)),
            TypeResolution::Ambiguous(kinds) => {
                let joined = kinds
                    .iter()
                    .map(profile_kind_hks)
                    .collect::<Vec<_>>()
                    .join(" | ");
                format!("Profile key · {joined}")
            }
            TypeResolution::Unknown => "Profile key".to_string(),
        };
        out.push(CompletionSuggestion {
            label: facts.key.clone(),
            insert_text,
            detail,
            caret_back_chars: 0,
            replace_chars,
        });
    }
    out.truncate(10);
    out
}

fn compute_save_slot_arg_suggestions(
    prefix: &str,
    full_text: &str,
    cursor_byte: usize,
    index: &AuthoringIndex,
) -> Vec<CompletionSuggestion> {
    const STORAGE_CALLEES: &[&str] = &[
        "storage.save",
        "storage.load",
        "storage.delete",
        "storage.exists",
        "storage.setSuspendSlot",
        "storage.saveTitled",
        "storage.setComment",
        "storage.details",
        "storage.peekSlot",
        "storage.thumbnail",
        "storage.problem",
        "storage.copy",
        "storage.move",
    ];
    let Some((partial, has_open_quote)) = extract_first_string_arg_context(prefix, STORAGE_CALLEES)
    else {
        return Vec::new();
    };
    let has_closing_quote = full_text[cursor_byte..].starts_with('"');
    let replace_chars = partial.chars().count();
    let query = partial.to_ascii_lowercase();

    let mut candidates: Vec<(String, &'static str)> = index
        .save_slots
        .values()
        .filter(|s| s.is_valid_key)
        .map(|s| (s.key.clone(), "Project save slot"))
        .collect();
    for preset in ["continue", "quick", "auto", "slot_1", "slot_2", "slot_3"] {
        if !candidates.iter().any(|(k, _)| k == preset) {
            candidates.push((preset.to_string(), "Save slot"));
        }
    }

    let mut out = Vec::new();
    for (slot_key, detail) in candidates {
        if !query.is_empty() && !slot_key.to_ascii_lowercase().contains(&query) {
            continue;
        }
        if slot_key == partial {
            continue;
        }
        let insert_text = match (has_open_quote, has_closing_quote) {
            (true, true) => slot_key.clone(),
            (true, false) => format!("{slot_key}\""),
            (false, _) => format!("\"{slot_key}\""),
        };
        out.push(CompletionSuggestion {
            label: slot_key,
            insert_text,
            detail: detail.to_string(),
            caret_back_chars: 0,
            replace_chars,
        });
    }
    out.truncate(8);
    out
}

fn compute_ui_target_arg_suggestions(
    prefix: &str,
    project: &EditorProject,
    index: &AuthoringIndex,
) -> Vec<CompletionSuggestion> {
    let Some(open_paren) = prefix.rfind('(') else {
        return Vec::new();
    };
    let head = prefix[..open_paren].trim_end();
    let is_open_role = head.ends_with("ui.openRole");
    let is_role_call =
        is_open_role || head.ends_with("ui.set") || head.ends_with("ui.withRole");
    let is_direct_open = head.ends_with("ui.open");
    if !is_role_call && !is_direct_open {
        return Vec::new();
    }
    let inside = prefix[open_paren + 1..].trim_start();
    if inside.contains(',') || inside.starts_with('@') {
        return Vec::new();
    }

    let replace_chars = inside.chars().count();
    let lower = inside.to_ascii_lowercase();
    let mut out = Vec::new();

    if is_role_call {
        for &(role, detail, is_modal_role) in UI_ROLE_SYMBOLS {
            // `ui.openRole(...)` only accepts modal roles (`Modal<Unit, Unit>`), NEVER
            // `roles.dialogue`, `roles.choice`, or `roles.loading` (R2-P2-10).
            if is_open_role && !is_modal_role {
                continue;
            }
            let role_lower = role.to_ascii_lowercase();
            let short = role_lower.strip_prefix("roles.").unwrap_or(&role_lower);
            let matches = lower.is_empty()
                || role_lower.starts_with(&lower)
                || short.starts_with(&lower);
            if matches && role != inside {
                out.push(CompletionSuggestion {
                    label: role.to_string(),
                    insert_text: role.to_string(),
                    detail: detail.to_string(),
                    caret_back_chars: 0,
                    replace_chars,
                });
            }
        }
    } else if is_direct_open && inside.is_empty() {
        let active = project.active_tab.as_deref().unwrap_or("startup.hks");
        // `ui.open(component, props)` only accepts modal components (`@:context(Modal<P, R>) () -> UiNode`).
        for screen in index.ui_screens.values().filter(|s| s.is_modal()) {
            let mod_ref = EditorProject::format_relative_script_target(active, &screen.path);
            if mod_ref.is_empty() {
                continue;
            }
            let selector = format!("{mod_ref}.{}", screen.name);
            out.push(CompletionSuggestion {
                label: selector.clone(),
                insert_text: selector,
                detail: format!("Modal UI screen ({})", screen.path),
                caret_back_chars: 0,
                replace_chars: 0,
            });
        }
    }
    out.truncate(12);
    out
}

#[cfg(test)]
fn compute_at_module_suggestions(
    prefix: &str,
    project: &EditorProject,
) -> Vec<CompletionSuggestion> {
    let mut scratch = None;
    let index = resolve_authoring_index(project, &mut scratch);
    compute_at_module_suggestions_with_index(prefix, project, index)
}

fn compute_at_module_suggestions_with_index(
    prefix: &str,
    project: &EditorProject,
    index: &AuthoringIndex,
) -> Vec<CompletionSuggestion> {
    let Some(at_idx) = prefix.rfind('@') else {
        return Vec::new();
    };
    let token = &prefix[at_idx..];
    if token
        .chars()
        .skip(1)
        .any(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
    {
        return Vec::new();
    }
    let replace_chars = token.chars().count();
    let lower = token.to_ascii_lowercase();
    let active = project.active_tab.as_deref().unwrap_or("startup.hks");
    let mut out = Vec::new();
    let mut seen_labels = BTreeSet::new();

    for screen in index.ui_screens.values() {
        let mod_ref = EditorProject::format_relative_script_target(active, &screen.path);
        if mod_ref.is_empty() {
            continue;
        }
        let full = format!("{mod_ref}.{}", screen.name);
        if (lower == "@" || full.to_ascii_lowercase().contains(&lower))
            && seen_labels.insert(full.clone())
        {
            let detail = if screen.roles.is_empty() {
                format!("UI fn ({})", screen.path)
            } else {
                let roles = screen
                    .roles
                    .iter()
                    .map(|r| format!(".{r}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("UI fn ({} · {roles})", screen.path)
            };
            out.push(CompletionSuggestion {
                label: full.clone(),
                insert_text: full,
                detail,
                caret_back_chars: 0,
                replace_chars,
            });
        }
    }

    for (path, doc) in &project.documents {
        if !path.ends_with(".hks") {
            continue;
        }
        let mod_ref = EditorProject::format_relative_script_target(active, path);
        if mod_ref.is_empty() {
            continue;
        }
        if doc.is_ui_script {
            for fn_name in &doc.ui_export_fns {
                let full = format!("{mod_ref}.{fn_name}");
                if (lower == "@" || full.to_ascii_lowercase().contains(&lower))
                    && seen_labels.insert(full.clone())
                {
                    out.push(CompletionSuggestion {
                        label: full.clone(),
                        insert_text: full,
                        detail: format!("UI fn ({path})"),
                        caret_back_chars: 0,
                        replace_chars,
                    });
                }
            }
        } else if (lower == "@" || mod_ref.to_ascii_lowercase().contains(&lower))
            && seen_labels.insert(mod_ref.clone())
        {
            out.push(CompletionSuggestion {
                label: mod_ref.clone(),
                insert_text: mod_ref,
                detail: display_script_name(path),
                caret_back_chars: 0,
                replace_chars,
            });
        }
    }
    out.truncate(10);
    out
}

fn compute_rich_text_suggestions(prefix: &str, env_vars: &[String]) -> Vec<CompletionSuggestion> {
    let Some(hash_idx) = prefix.rfind('#') else {
        return Vec::new();
    };
    let token = &prefix[hash_idx..];
    // Stop triggering once the user has moved past the directive into whitespace or brackets.
    if token.chars().skip(1).any(|c| {
        c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '"' | ',' | ';')
    }) {
        return Vec::new();
    }
    let replace_chars = token.chars().count();
    let lower = token.to_ascii_lowercase();

    // Secondary trigger: `#env.<partial>` -> project env variables.
    if let Some(var_partial) = lower.strip_prefix("#env.") {
        let mut out = Vec::new();
        for var in env_vars {
            if var_partial.is_empty() || var.to_ascii_lowercase().contains(var_partial) {
                let full = format!("#env.{var}");
                if full == token {
                    continue;
                }
                out.push(CompletionSuggestion {
                    label: full.clone(),
                    insert_text: full,
                    detail: "env variable".to_string(),
                    caret_back_chars: 0,
                    replace_chars,
                });
            }
        }
        out.truncate(8);
        return out;
    }

    let mut out = Vec::new();
    for &(label, insert_text, detail, caret_back_chars) in RICH_TEXT_DIRECTIVES {
        if lower == "#" || label.to_ascii_lowercase().contains(&lower) {
            out.push(CompletionSuggestion {
                label: label.to_string(),
                insert_text: insert_text.to_string(),
                detail: detail.to_string(),
                caret_back_chars,
                replace_chars,
            });
        }
    }
    out.truncate(9);
    out
}

#[cfg(test)]
fn compute_hks_code_suggestions(prefix: &str, env_vars: &[String]) -> Vec<CompletionSuggestion> {
    compute_hks_code_suggestions_with_index(prefix, env_vars, None)
}

fn compute_hks_code_suggestions_with_index(
    prefix: &str,
    env_vars: &[String],
    index_ctx: Option<(&AuthoringIndex, &str)>,
) -> Vec<CompletionSuggestion> {
    let start = prefix
        .char_indices()
        .rev()
        .find(|&(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.')))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let token = &prefix[start..];
    if token.is_empty() {
        return Vec::new();
    }
    let replace_chars = token.chars().count();
    let lower = token.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    if let Some(var_partial) = lower.strip_prefix("env.") {
        for var in env_vars {
            if var_partial.is_empty() || var.to_ascii_lowercase().contains(var_partial) {
                let full = format!("env.{var}");
                if full != token && seen.insert(full.clone()) {
                    out.push(CompletionSuggestion {
                        label: full.clone(),
                        insert_text: full,
                        detail: "env variable".to_string(),
                        caret_back_chars: 0,
                        replace_chars,
                    });
                }
            }
        }
        out.truncate(8);
        return out;
    }

    for &(label, insert_text, detail, caret_back_chars) in HKS_CODE_SNIPPETS {
        if label.to_ascii_lowercase().starts_with(&lower)
            && label != token
            && seen.insert(label.to_string())
        {
            out.push(CompletionSuggestion {
                label: label.to_string(),
                insert_text: insert_text.to_string(),
                detail: detail.to_string(),
                caret_back_chars,
                replace_chars,
            });
        }
    }

    if let Some((index, active_script)) = index_ctx {
        // Active-script locals + Story/UI globals discovered by AuthoringIndex
        for binding in index.script_variables_at(active_script, None) {
            if binding.name.to_ascii_lowercase().starts_with(&lower)
                && binding.name != token
                && seen.insert(binding.name.clone())
            {
                let kind = if binding.scope.is_none() {
                    "global"
                } else {
                    "var"
                };
                let detail = match &binding.ty {
                    Some(ty) => format!("{kind}: {ty} ({})", binding.path),
                    None => format!("{kind} ({})", binding.path),
                };
                out.push(CompletionSuggestion {
                    label: binding.name.clone(),
                    insert_text: binding.name.clone(),
                    detail,
                    caret_back_chars: 0,
                    replace_chars,
                });
            }
        }

        // User-defined project functions (local helpers & exported module functions)
        for sig in index.functions.callable_functions_for(active_script) {
            if !sig.is_ui_component
                && sig.name.to_ascii_lowercase().starts_with(&lower)
                && sig.name != token
                && seen.insert(sig.name.clone())
            {
                let caret_back = usize::from(!sig.params.is_empty());
                let kind = if sig.exported { "global fn" } else { "fn" };
                out.push(CompletionSuggestion {
                    label: sig.name.clone(),
                    insert_text: format!("{}()", sig.name),
                    detail: format!("{kind} -> {} ({})", sig.return_type, sig.path),
                    caret_back_chars: caret_back,
                    replace_chars,
                });
            }
        }
    }

    out.truncate(10);
    out
}

fn filter_asset_pair_list(
    prefix: &str,
    candidates: &[(String, String)],
    fallback_detail: &str,
) -> Vec<CompletionSuggestion> {
    let query = prefix.trim().to_ascii_lowercase();
    let replace_chars = prefix.chars().count();
    let mut out = Vec::new();
    for (id, source_path) in candidates {
        let matches = query.is_empty()
            || id.to_ascii_lowercase().contains(&query)
            || source_path.to_ascii_lowercase().contains(&query);
        if matches && id != prefix.trim() {
            let short_src = source_path
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty() && *s != id)
                .unwrap_or(fallback_detail);
            out.push(CompletionSuggestion {
                label: id.clone(),
                insert_text: id.clone(),
                detail: short_src.to_string(),
                caret_back_chars: 0,
                replace_chars,
            });
        }
    }
    out.truncate(8);
    out
}

fn filter_simple_list(
    prefix: &str,
    candidates: &[String],
    detail: &str,
) -> Vec<CompletionSuggestion> {
    let query = prefix.trim().to_ascii_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let replace_chars = prefix.chars().count();
    let mut out = Vec::new();
    for item in candidates {
        let lower = item.to_ascii_lowercase();
        if lower.contains(&query) && item != prefix.trim() {
            out.push(CompletionSuggestion {
                label: item.clone(),
                insert_text: item.clone(),
                detail: detail.to_string(),
                caret_back_chars: 0,
                replace_chars,
            });
        }
    }
    out.truncate(8);
    out
}

fn clamp_to_char_boundary(s: &str, mut byte_idx: usize) -> usize {
    byte_idx = byte_idx.min(s.len());
    while byte_idx > 0 && !s.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

/// Scans project scripts for `env.<ident(.ident)*>` and merges AST-discovered `global` bindings
/// from [`AuthoringIndex`] across Story + UI `.hks` files.
fn collect_project_env_vars(project: &EditorProject, index: &AuthoringIndex) -> Vec<String> {
    let mut vars: BTreeSet<String> = index.globals.keys().cloned().collect();
    for doc in project.documents.values() {
        let bytes = doc.source.as_bytes();
        let mut i = 0usize;
        while i + 4 < bytes.len() {
            if &bytes[i..i + 4] == b"env."
                && (i == 0
                    || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            {
                let start = i + 4;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || bytes[end] == b'_'
                        || bytes[end] == b'.')
                {
                    end += 1;
                }
                let path = doc.source[start..end].trim_end_matches('.');
                if !path.is_empty() {
                    vars.insert(path.to_string());
                }
                i = end;
                continue;
            }
            i += 1;
        }
    }
    vars.into_iter().collect()
}

/// Collects speaker display names across loaded scripts for Speaker field completion.
fn collect_project_speakers(project: &EditorProject) -> Vec<String> {
    let mut speakers = BTreeSet::new();
    for doc in project.documents.values() {
        for line in doc.source.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix('"')
                && let Some(end_q) = rest.find('"')
            {
                let after = rest[end_q + 1..].trim_start();
                if after.starts_with(':') {
                    let name = &rest[..end_q];
                    if !name.is_empty() && name.len() <= 40 && !name.contains('\\') {
                        speakers.insert(name.to_string());
                    }
                }
            }
        }
        if speakers.len() >= 64 {
            break;
        }
    }
    speakers.into_iter().collect()
}

fn update_autocomplete_suggestions(
    view_mode: Res<AppViewMode>,
    focus: Res<InputFocus>,
    project: Res<EditorProject>,
    q_inputs: Query<(&AutocompleteContext, &EditableText, &ComputedNode, &UiGlobalTransform)>,
    mut state: ResMut<AutocompleteState>,
) {
    if *view_mode != AppViewMode::Workbench {
        state.close();
        return;
    }
    let Some(focused) = focus.get() else {
        state.close();
        return;
    };
    let Ok((&ctx, editable, computed, tf)) = q_inputs.get(focused) else {
        state.close();
        return;
    };

    let current_text = editable.value().to_string();
    let cursor_byte = editable.editor().raw_selection().focus().index();

    // Refresh cached AuthoringIndex, project env vars & speakers only when project revision advances.
    if state.cached_index_rev != project.revision {
        state.cached_index.sync_project(&project);
        state.cached_index_rev = project.revision;
    }
    if state.cached_env_vars_rev != project.revision {
        state.cached_env_vars = collect_project_env_vars(&project, &state.cached_index);
        state.cached_env_vars_rev = project.revision;
    }
    if state.cached_speakers_rev != project.revision {
        state.cached_speakers = collect_project_speakers(&project);
        state.cached_speakers_rev = project.revision;
    }

    let inv = computed.inverse_scale_factor();
    let (_, _, center) = tf.to_scale_angle_translation();
    let half = computed.size() * 0.5;
    let anchor_below = Vec2::new((center.x - half.x) * inv, (center.y + half.y) * inv + 4.0);
    let anchor_above_y = (center.y - half.y) * inv - 4.0;

    if state.last_observed_entity == Some(focused)
        && state.last_observed_text == current_text
        && state.last_observed_cursor == cursor_byte
    {
        state.anchor_logical = anchor_below;
        state.anchor_above_y = anchor_above_y;
        return;
    }

    state.last_observed_entity = Some(focused);
    state.last_observed_text = current_text.clone();
    state.last_observed_cursor = cursor_byte;

    if state.dismissed_for_text.as_deref() == Some(current_text.as_str()) {
        state.close();
        return;
    }
    state.dismissed_for_text = None;

    let suggestions = compute_suggestions_with_index(
        ctx,
        &current_text,
        cursor_byte,
        &project,
        &state.cached_index,
        &state.cached_env_vars,
        &state.cached_speakers,
    );
    if suggestions.is_empty() {
        state.close();
    } else {
        state.active_input = Some(focused);
        state.selected = state.selected.min(suggestions.len().saturating_sub(1));
        state.items = suggestions;
        state.anchor_logical = anchor_below;
        state.anchor_above_y = anchor_above_y;
        state.revision = state.revision.wrapping_add(1);
    }
}

fn accept_completion(
    target_entity: Entity,
    item: &CompletionSuggestion,
    q_edit: &mut Query<&mut EditableText>,
) {
    let Ok(mut editable) = q_edit.get_mut(target_entity) else {
        return;
    };
    for _ in 0..item.replace_chars {
        editable.queue_edit(TextEdit::Backspace);
    }
    editable.queue_edit(TextEdit::Insert(item.insert_text.clone().into()));
    for _ in 0..item.caret_back_chars {
        editable.queue_edit(TextEdit::Left(false));
    }
}

fn handle_autocomplete_keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<AutocompleteState>,
    mut q_edit: Query<&mut EditableText>,
) {
    if !state.is_open() {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        state.dismissed_for_text = Some(state.last_observed_text.clone());
        state.close();
        return;
    }
    if keys.just_pressed(KeyCode::ArrowDown) {
        let len = state.items.len();
        state.selected = (state.selected + 1) % len;
        state.revision = state.revision.wrapping_add(1);
        return;
    }
    if keys.just_pressed(KeyCode::ArrowUp) {
        let len = state.items.len();
        state.selected = if state.selected == 0 {
            len - 1
        } else {
            state.selected - 1
        };
        state.revision = state.revision.wrapping_add(1);
        return;
    }
    if (keys.just_pressed(KeyCode::Tab) || keys.just_pressed(KeyCode::Enter))
        && let (Some(target), Some(item)) =
            (state.active_input, state.items.get(state.selected).cloned())
    {
        accept_completion(target, &item, &mut q_edit);
        // Keep popup alive if user picked `#env.` so variable suggestions appear on next frame!
        if item.label != "#env." && item.label != "env." {
            state.close();
        }
    }
}

fn rebuild_autocomplete_popup_on_change(
    mut commands: Commands,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut state: ResMut<AutocompleteState>,
    mut q_popup: Query<(Entity, &mut Node), With<AutocompletePopupRoot>>,
) {
    if state.last_built_revision == state.revision {
        return;
    }
    state.last_built_revision = state.revision;

    let Ok((popup_entity, mut style)) = q_popup.single_mut() else {
        return;
    };
    commands.entity(popup_entity).despawn_children();

    if !state.is_open() {
        style.display = Display::None;
        return;
    }

    let win_size = windows
        .single()
        .map(|w| Vec2::new(w.width(), w.height()))
        .unwrap_or(Vec2::new(1540.0, 920.0));
    let est_h = (state.items.len() as f32) * 26.0 + 10.0;
    let est_w = 300.0;
    let x = state
        .anchor_logical
        .x
        .clamp(8.0, (win_size.x - est_w - 8.0).max(8.0));
    let y = if state.anchor_logical.y + est_h > win_size.y - 12.0 {
        (state.anchor_above_y - est_h).max(8.0)
    } else {
        state.anchor_logical.y.max(8.0)
    };
    style.left = px(x);
    style.top = px(y);
    style.display = Display::Flex;

    for (idx, item) in state.items.iter().enumerate() {
        let is_selected = idx == state.selected;
        let bg = if is_selected {
            colors::ROW_SELECTED_BG
        } else {
            Color::NONE
        };
        let label = item.label.clone();
        let detail = item.detail.clone();
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(10),
                    padding: UiRect::axes(px(8), px(4)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({bg})
                AutocompleteRowItem { index: {idx} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_autocomplete_row_over)
                on(on_autocomplete_row_press)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Text({detail})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(popup_entity).add_child(row);
    }
}

fn on_autocomplete_row_over(
    over: On<PointerOver>,
    rows: Query<&AutocompleteRowItem>,
    mut state: ResMut<AutocompleteState>,
) {
    if let Ok(row) = rows.get(over.event_target())
        && state.selected != row.index
    {
        state.selected = row.index;
        state.revision = state.revision.wrapping_add(1);
    }
}

fn on_autocomplete_row_press(
    mut press: On<PointerPress>,
    rows: Query<&AutocompleteRowItem>,
    mut state: ResMut<AutocompleteState>,
    mut q_edit: Query<&mut EditableText>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(row) = rows.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    if let (Some(target), Some(item)) = (state.active_input, state.items.get(row.index).cloned()) {
        accept_completion(target, &item, &mut q_edit);
        if item.label != "#env." && item.label != "env." {
            state.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_hks_code_completions() {
        let mut errors = Vec::new();
        for &(label, insert, _, caret_back) in HKS_CODE_SNIPPETS {
            let source = match label {
                "story.goto" | "story.call" => insert.replace("(@)", "(@root.route)"),
                "ui.open" => insert.replace("(@, ())", "(@ui.title.view, ())"),
                "ui.openRole" => insert.to_string(),
                "ui.set" => insert.replace("(roles.dialogue, @)", "(roles.dialogue, @ui.dialogue.view)"),
                "if" | "while" => insert.replace("()", "(true)"),
                "@root." => "let x = @root.route\n".to_string(),
                "global" => "global var flag = false\n".to_string(),
                _ if label.starts_with('.') => format!("char(\"Hero\"){insert}"),
                _ => {
                    assert!(
                        caret_back <= insert.chars().count(),
                        "{label}: caret_back {caret_back} exceeds snippet length"
                    );
                    insert.to_string()
                }
            };
            let diags = crate::model::snippet_tests::check_story("startup.hks", &source);
            if !diags.is_empty() {
                errors.push(format!("{label} {insert}: {diags:?}"));
            }
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    }

    #[test]
    fn hash_triggers_hiraku_rich_text_directives_and_env_subcompletion() {
        let env_vars = vec!["player.name".to_string(), "flag.secret".to_string()];

        // Bare `#` lists core rich-text directives including `#ruby` and `#color`.
        let all = compute_rich_text_suggestions("Hello #", &env_vars);
        assert!(
            all.iter()
                .any(|s| s.label == "#ruby" && s.caret_back_chars == 4)
        );
        assert!(all.iter().any(|s| s.label == "#color"));

        // Prefix `#ru` narrows cleanly to `#ruby`.
        let ruby = compute_rich_text_suggestions("漢字 #ru", &env_vars);
        assert_eq!(ruby.len(), 1);
        assert_eq!(ruby[0].label, "#ruby");
        assert_eq!(ruby[0].replace_chars, 3);

        // Prefix `#id` completes to `#id[]` with caret inside the brackets.
        let id_hits = compute_rich_text_suggestions("Hello #id", &env_vars);
        assert_eq!(id_hits.len(), 1);
        assert_eq!(id_hits[0].label, "#id");
        assert_eq!(id_hits[0].insert_text, "#id[]");
        assert_eq!(id_hits[0].caret_back_chars, 1);
        assert_eq!(id_hits[0].replace_chars, 3);

        // `#env.` switches into secondary variable completion.
        let env = compute_rich_text_suggestions("Name: #env.pl", &env_vars);
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].label, "#env.player.name");
        assert_eq!(env[0].replace_chars, 7);

        // Closed directive does not keep popping up while typing normal text.
        let closed = compute_rich_text_suggestions("#ruby(\"かな\")[漢字] 続き", &env_vars);
        assert!(closed.is_empty());
    }

    #[test]
    fn hks_code_completion_handles_multibyte_cjk_delimiters_without_panicking() {
        let env_vars = vec!["breakfast.ready".to_string()];
        // Cursor directly after a 3-byte CJK character must not slice mid-codepoint.
        assert!(compute_hks_code_suggestions("一起去吃早饭", &env_vars).is_empty());
        // Identifier token immediately after CJK characters completes cleanly.
        let hits = compute_hks_code_suggestions("一起去吃早饭story.g", &env_vars);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].label, "story.goto");
        assert_eq!(hits[0].replace_chars, 7);
    }

    #[test]
    fn at_prefix_completes_relative_modules_and_exported_ui_functions() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_at_complete_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = crate::model::workspace::scaffold_new_project_at(&tmp, "AtTest", (1920, 1080))
            .expect("scaffold workspace");
        let mut project = EditorProject::load_directory(&ws);
        project.active_tab = Some("startup.hks".into());

        let all = compute_at_module_suggestions("story.goto(@", &project);
        assert!(all.iter().any(|s| s.label == "@scripts.entry"));
        assert!(all.iter().any(|s| s.label == "@ui.dialogue.view"));

        let filtered = compute_at_module_suggestions("ui.set(roles.dialogue, @ui.d", &project);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].label, "@ui.dialogue.view");
        assert_eq!(filtered[0].replace_chars, 5);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn authoring_index_powers_profile_key_save_slot_global_fn_and_ui_role_completions() {
        let mut project = EditorProject::load_embedded_demo();
        project.documents.clear();
        project.documents.insert(
            "startup.hks".into(),
            crate::model::project::ScriptDocument::from_source_lazy(
                "startup.hks".into(),
                "global var routeTrust: Int = 3\n\
                 ui.set(roles.settings, @ui.settings.view)\n\
                 profile.write(\"gallery/cg_01\", true)\n\
                 storage.setSuspendSlot(\"continue_main\")\n"
                    .into(),
                false,
            ),
        );
        project.documents.insert(
            "scripts/common.hks".into(),
            crate::model::project::ScriptDocument::from_source_lazy(
                "scripts/common.hks".into(),
                "global fn setClearFlag(key: String, cleared: Bool) -> Unit {\n\
                     profile.write(key, cleared)\n\
                 }\n"
                    .into(),
                false,
            ),
        );
        project.documents.insert(
            "ui/settings.hks".into(),
            crate::model::project::ScriptDocument::from_source_lazy(
                "ui/settings.hks".into(),
                "global var askExitPref: Bool = true\n\
                 @:context(modal: Modal<Unit, Unit>)\n\
                 global fn view() -> UiNode {\n\
                     box {\n\
                         button { text(\"Save\") }.onClick { profile.write(\"prefs/ask_exit\", false); storage.save(\"quick_ui\") }\n\
                     }\n\
                 }\n"
                    .into(),
                false,
            ),
        );
        project.active_tab = Some("startup.hks".into());

        // 1. Story + UI profile keys both appear in `profile.read<Bool>("...")` completions!
        let prof_code = "let seen = profile.read<Bool>(\"";
        let prof_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            prof_code,
            prof_code.len(),
            &project,
            &[],
            &[],
        );
        assert!(
            prof_hits
                .iter()
                .any(|s| s.label == "gallery/cg_01" && s.detail.contains("Bool")),
            "expected Story profile key `gallery/cg_01`, got {prof_hits:?}"
        );
        assert!(
            prof_hits
                .iter()
                .any(|s| s.label == "prefs/ask_exit" && s.detail.contains("Bool")),
            "expected UI profile key `prefs/ask_exit`, got {prof_hits:?}"
        );

        // 2. Story + UI save slots appear in `storage.load("...")` completions!
        let slot_code = "storage.load(\"";
        let slot_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            slot_code,
            slot_code.len(),
            &project,
            &[],
            &[],
        );
        assert!(slot_hits.iter().any(|s| s.label == "continue_main"));
        assert!(slot_hits.iter().any(|s| s.label == "quick_ui"));

        // 3. `ui.openRole(roles.s` / `ui.set(roles.s` offer 0.5.0 typed `roles.*` symbols;
        //    `ui.open(` offers direct UI components ONLY (never legacy `.settings` role symbols).
        let role_code = "ui.openRole(roles.s";
        let role_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            role_code,
            role_code.len(),
            &project,
            &[],
            &[],
        );
        assert!(role_hits.iter().any(|s| s.label == "roles.save"));
        assert!(role_hits.iter().any(|s| s.label == "roles.settings"));
        assert!(!role_hits.iter().any(|s| s.label == ".settings"));

        let direct_open_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            "ui.open(",
            "ui.open(".len(),
            &project,
            &[],
            &[],
        );
        assert!(
            direct_open_hits.iter().any(|s| s.label == "@ui.settings.view"),
            "expected direct UI component in `ui.open(`, got {direct_open_hits:?}"
        );
        assert!(
            !direct_open_hits.iter().any(|s| s.label.starts_with('.') || s.label.starts_with("roles.")),
            "ui.open( must not suggest role symbols: {direct_open_hits:?}"
        );

        let at_code = "ui.open(@ui.s";
        let at_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            at_code,
            at_code.len(),
            &project,
            &[],
            &[],
        );
        assert!(
            at_hits
                .iter()
                .any(|s| s.label == "@ui.settings.view" && s.detail.contains("settings")),
            "expected bound role in `@ui.settings.view` detail, got {at_hits:?}"
        );

        // 4. Discovered globals (`routeTrust`, `askExitPref`) and exported project functions (`setClearFlag`) complete!
        let ident_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            "routeT",
            6,
            &project,
            &[],
            &[],
        );
        assert!(ident_hits.iter().any(|s| s.label == "routeTrust"));

        let fn_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            "setClear",
            8,
            &project,
            &[],
            &[],
        );
        assert!(
            fn_hits
                .iter()
                .any(|s| s.label == "setClearFlag" && s.insert_text == "setClearFlag()" && s.caret_back_chars == 1),
            "expected `setClearFlag()` completion, got {fn_hits:?}"
        );
    }

    #[test]
    fn r2_p2_10_ui_open_role_and_direct_open_filter_by_modal_signature() {
        let mut project = EditorProject::load_embedded_demo();
        project.documents.insert(
            "ui/dialogue.hks".into(),
            crate::model::project::ScriptDocument::from_source(
                "ui/dialogue.hks".into(),
                "global fn view() -> UiNode { box {} }\n".into(),
                false,
            ),
        );
        project.documents.insert(
            "ui/loading.hks".into(),
            crate::model::project::ScriptDocument::from_source(
                "ui/loading.hks".into(),
                "global fn view(progress: Float) -> UiNode { box {} }\n".into(),
                false,
            ),
        );
        project.documents.insert(
            "ui/confirm.hks".into(),
            crate::model::project::ScriptDocument::from_source(
                "ui/confirm.hks".into(),
                "@:context(close: Modal<String, Bool>)\nglobal fn view() -> UiNode { box {} }\n".into(),
                false,
            ),
        );
        project.sync_authoring_index();

        // 1. `ui.openRole(` must exclude non-modal roles (`dialogue`, `choice`, `loading`).
        let open_role_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            "ui.openRole(",
            "ui.openRole(".len(),
            &project,
            &[],
            &[],
        );
        assert!(open_role_hits.iter().any(|s| s.label == "roles.settings"));
        assert!(open_role_hits.iter().any(|s| s.label == "roles.history"));
        assert!(
            !open_role_hits
                .iter()
                .any(|s| matches!(s.label.as_str(), "roles.dialogue" | "roles.choice" | "roles.loading")),
            "ui.openRole( must exclude non-modal roles, got {open_role_hits:?}"
        );

        // 2. `ui.set(` still includes `roles.dialogue`, `roles.choice`, `roles.loading`.
        let set_role_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            "ui.set(",
            "ui.set(".len(),
            &project,
            &[],
            &[],
        );
        assert!(set_role_hits.iter().any(|s| s.label == "roles.dialogue"));
        assert!(set_role_hits.iter().any(|s| s.label == "roles.loading"));

        // 3. `ui.open(` direct-open suggestions include modal components and exclude non-modal screens.
        project.active_tab = Some("startup.hks".into());
        let direct_hits = compute_suggestions(
            AutocompleteContext::HksCode,
            "ui.open(",
            "ui.open(".len(),
            &project,
            &[],
            &[],
        );
        assert!(
            direct_hits.iter().any(|s| s.label == "@ui.confirm.view"),
            "modal screen should appear in `ui.open(`, got {direct_hits:?}"
        );
        assert!(
            !direct_hits
                .iter()
                .any(|s| s.label == "@ui.dialogue.view" || s.label == "@ui.loading.view"),
            "non-modal screens must be excluded from `ui.open(`, got {direct_hits:?}"
        );
    }
}
