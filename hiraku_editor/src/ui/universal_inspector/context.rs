//! Shared UI events, dynamic tooltips, catalog resolution, schema lookup, and pure-data row
//! snapshots for Layers 3 & 4 of Hiraku's Universal Inspector.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use bevy::prelude::*;
use hiraku_petals::Icon;
use hiraku_schema::{
    AssetKind, CallableKey, CatalogDomain, ConditionExpr, ConditionValue, DurationSyntax,
    EnumSchema, EnumSchemaRef, ExpressionMode, InvocationSchema, NumericLiteral,
    PluginSchemaBundle, PropertyLiteral, PropertySchema, PropertySubType, RelativePropPath,
    ScalarKind, ScopedCatalogQuery, StageElementKind, StructSchema, StructSchemaRef, ValueDomain,
    eval_condition,
};

use crate::model::EditorProject;
use crate::model::universal_inspector::{
    EditAnchor, InteractionToken, LeafWrite, OrderedListItemSnapshot, PathSegment,
    PropertyAddress, PropertySession, PropertySnapshot, ReadValue, SessionId,
};

use super::row_shell::{RowConditionState, evaluate_row_conditions};

/// Dynamic hover tooltip attached to Universal Inspector row labels, `Revert` (`↺`) buttons,
/// `fx` Driver toggle pills, and runtime-dependent condition indicators.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct UniversalTooltip(pub String);

/// Concrete user mutation or revert action emitted by a Universal Inspector row or drawer.
#[derive(Clone, Debug, PartialEq)]
pub enum UniversalPropertyAction {
    /// Applies a leaf or composite channel write (`committed == false` during 60Hz scrub preview,
    /// `committed == true` on atomic commit).
    Write(LeafWrite),
    /// Unity-style one-click Revert (`↺`) restoring implicit/default semantics.
    RevertToDefault,
    /// Cancels an active drag/color scrub (`Escape` or `PointerCancel`).
    CancelScrub,
}

/// Entity event fired on the Inspector form root whenever a property control scrubs, commits,
/// reverts, or cancels an edit.
///
/// Stamped with [`InteractionToken`] and optional [`EditAnchor`] so stale asynchronous events
/// arriving after external edits or list deletions are cleanly rejected (Astra §7.1).
#[derive(EntityEvent, Clone, Debug)]
pub struct UniversalPropertyEdited {
    #[event_target]
    pub entity: Entity,
    pub source_control: Entity,
    pub address: PropertyAddress,
    pub schema: PropertySchema,
    pub action: UniversalPropertyAction,
    pub anchor: Option<EditAnchor>,
    pub token: InteractionToken,
    pub committed: bool,
}

/// Entity event fired on the Inspector form root when the user clicks `Jump to Source` on a
/// Tier-5 safe read-only fallback widget or header badge.
#[derive(EntityEvent, Clone, Debug)]
pub struct UniversalJumpToSourceRequested {
    #[event_target]
    pub entity: Entity,
    pub address: PropertyAddress,
    pub anchor: Option<EditAnchor>,
}

/// Entity event fired on an `InvocationInspector` root when the user chooses a fluent modifier
/// from the searchable `+ Add Property` dropdown menu.
#[derive(EntityEvent, Clone, Debug)]
pub struct UniversalAddModifierRequested {
    #[event_target]
    pub entity: Entity,
    pub target_address: PropertyAddress,
    pub method_name: String,
    pub token: InteractionToken,
}

/// Entity event fired on an `InvocationInspector` root when the unified `Await` execution
/// contract switch is toggled.
#[derive(EntityEvent, Clone, Debug)]
pub struct UniversalAwaitToggled {
    #[event_target]
    pub entity: Entity,
    pub target_address: PropertyAddress,
    pub awaited: bool,
    pub anchor: Option<EditAnchor>,
    pub token: InteractionToken,
}

/// Entity event fired on an `InvocationInspector` root when the active overload signature is
/// switched on a multi-overload callable.
#[derive(EntityEvent, Clone, Debug)]
pub struct UniversalOverloadSelected {
    #[event_target]
    pub entity: Entity,
    pub target_address: PropertyAddress,
    pub signature: hiraku_schema::SignatureKey,
    pub token: InteractionToken,
}

/// Syntax-level structural action requested from a Layer-4 `StatementFrame` header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UniversalStatementAction {
    SwitchDialogueMode { colon_syntax: bool },
    AddChoiceOption,
    ToggleElseBranch,
    JumpToBody,
}

/// Entity event fired on a `StatementFrame` root when a syntax-level header control is activated.
#[derive(EntityEvent, Clone, Debug)]
pub struct UniversalStatementActionRequested {
    #[event_target]
    pub entity: Entity,
    pub action: UniversalStatementAction,
}

/// Binding component attached to interactive controls inside a Universal Inspector row so
/// observer callbacks always emit against the latest `form_generation` [`InteractionToken`].
#[derive(Component, Clone, Debug)]
pub struct UniversalControlBinding {
    pub form_root: Entity,
    pub address: PropertyAddress,
    pub schema: PropertySchema,
    pub anchor: Option<EditAnchor>,
    pub token: InteractionToken,
}

impl UniversalControlBinding {
    pub fn emit_write(
        &self,
        commands: &mut Commands,
        source_control: Entity,
        write: LeafWrite,
        committed: bool,
    ) {
        commands.trigger(UniversalPropertyEdited {
            entity: self.form_root,
            source_control,
            address: self.address.clone(),
            schema: self.schema.clone(),
            action: UniversalPropertyAction::Write(write),
            anchor: self.anchor.clone(),
            token: self.token,
            committed,
        });
    }

    pub fn emit_revert(&self, commands: &mut Commands, source_control: Entity) {
        commands.trigger(UniversalPropertyEdited {
            entity: self.form_root,
            source_control,
            address: self.address.clone(),
            schema: self.schema.clone(),
            action: UniversalPropertyAction::RevertToDefault,
            anchor: self.anchor.clone(),
            token: self.token,
            committed: true,
        });
    }

    pub fn emit_cancel(&self, commands: &mut Commands, source_control: Entity) {
        commands.trigger(UniversalPropertyEdited {
            entity: self.form_root,
            source_control,
            address: self.address.clone(),
            schema: self.schema.clone(),
            action: UniversalPropertyAction::CancelScrub,
            anchor: self.anchor.clone(),
            token: self.token,
            committed: false,
        });
    }
}

/// Read-only view over loaded [`PluginSchemaBundle`]s for resolving `StructSchemaRef`,
/// `EnumSchemaRef`, and `InvocationSchema` across built-in modules, user scripts, and plugins.
#[derive(Clone, Debug, Default)]
pub struct SchemaCatalog {
    pub bundles: Vec<PluginSchemaBundle>,
}

impl SchemaCatalog {
    pub fn new(bundles: Vec<PluginSchemaBundle>) -> Self {
        Self { bundles }
    }

    pub fn from_session(session: &PropertySession) -> Self {
        Self {
            bundles: session.schema_bundles().to_vec(),
        }
    }

    pub fn resolve_invocation(&self, key: &CallableKey) -> Option<&InvocationSchema> {
        self.bundles.iter().find_map(|b| b.invocation(key))
    }

    pub fn resolve_struct(&self, id: &StructSchemaRef) -> Option<&StructSchema> {
        self.bundles.iter().find_map(|b| b.struct_schema(id))
    }

    pub fn resolve_enum(&self, id: &EnumSchemaRef) -> Option<&EnumSchema> {
        self.bundles.iter().find_map(|b| b.enum_schema(id))
    }
}

/// One candidate option displayed by the single-row `AssetPath` / `CatalogSymbol` /
/// `ScopedCatalog` picker drawer.
#[derive(Clone, Debug, Default)]
pub struct CatalogPickerEntry {
    pub id: String,
    pub label: String,
    pub subtitle: Option<String>,
    pub group: Option<String>,
    pub badge: Option<String>,
    pub icon: Option<Icon>,
}

impl PartialEq for CatalogPickerEntry {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.label == other.label
            && self.subtitle == other.subtitle
            && self.group == other.group
            && self.badge == other.badge
            && self.icon.map(|i| i.unicode()) == other.icon.map(|i| i.unicode())
    }
}

impl Eq for CatalogPickerEntry {}

impl CatalogPickerEntry {
    pub fn simple(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            label: id.clone(),
            id,
            ..Default::default()
        }
    }

    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn with_group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    pub fn with_badge(mut self, badge: impl Into<String>) -> Self {
        self.badge = Some(badge.into());
        self
    }
}

/// Pure-data catalog resource resolving `AssetPath`, `CatalogSymbol`, and sibling-dependent
/// `ScopedCatalogQuery` options without function-pointer `poll` callbacks (Astra §2.1.1).
#[derive(Resource, Clone, Debug, Default)]
pub struct UniversalCatalogResolver {
    pub assets: HashMap<AssetKind, Vec<CatalogPickerEntry>>,
    pub symbols: HashMap<CatalogDomain, Vec<CatalogPickerEntry>>,
    pub character_poses: BTreeMap<String, Vec<CatalogPickerEntry>>,
    pub character_motions: BTreeMap<String, Vec<CatalogPickerEntry>>,
    pub stage_elements: HashMap<(String, StageElementKind), Vec<CatalogPickerEntry>>,
}

impl UniversalCatalogResolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Populates catalog entries from a live [`EditorProject`]'s `AssetCatalogIndex` and
    /// `AuthoringIndex`.
    pub fn from_editor_project(project: &EditorProject) -> Self {
        let mut out = Self::new();
        let eng = &project.assets.engine_catalog;

        out.assets.insert(
            AssetKind::Texture,
            eng.textures
                .iter()
                .map(|e| CatalogPickerEntry {
                    id: e.id.clone(),
                    label: e.id.clone(),
                    subtitle: Some(e.source_path.clone()),
                    group: Some("Textures".into()),
                    badge: None,
                    icon: Some(Icon::Image),
                })
                .collect(),
        );
        out.assets.insert(
            AssetKind::Character,
            eng.characters
                .iter()
                .map(|c| CatalogPickerEntry {
                    id: c.id.clone(),
                    label: c.id.clone(),
                    subtitle: c
                        .model_path
                        .clone()
                        .or_else(|| (!c.display_name.is_empty()).then(|| c.display_name.clone())),
                    group: Some("Characters".into()),
                    badge: (!c.poses.is_empty()).then(|| format!("{} poses", c.poses.len())),
                    icon: Some(Icon::User),
                })
                .collect(),
        );
        out.assets.insert(
            AssetKind::Music,
            eng.music
                .iter()
                .map(|e| CatalogPickerEntry {
                    id: e.id.clone(),
                    label: e.id.clone(),
                    subtitle: Some(e.source_path.clone()),
                    group: Some("Music".into()),
                    badge: None,
                    icon: Some(Icon::Music),
                })
                .collect(),
        );
        out.assets.insert(
            AssetKind::Sfx,
            eng.sfx
                .iter()
                .map(|e| CatalogPickerEntry {
                    id: e.id.clone(),
                    label: e.id.clone(),
                    subtitle: Some(e.source_path.clone()),
                    group: Some("SFX".into()),
                    badge: None,
                    icon: Some(Icon::Volume2),
                })
                .collect(),
        );
        out.assets.insert(
            AssetKind::Voice,
            eng.voices
                .iter()
                .map(|e| CatalogPickerEntry {
                    id: e.id.clone(),
                    label: e.id.clone(),
                    subtitle: Some(e.source_path.clone()),
                    group: Some("Voice".into()),
                    badge: None,
                    icon: Some(Icon::Mic),
                })
                .collect(),
        );
        out.assets.insert(
            AssetKind::Movie,
            eng.movies
                .iter()
                .map(|e| CatalogPickerEntry {
                    id: e.id.clone(),
                    label: e.id.clone(),
                    subtitle: Some(e.source_path.clone()),
                    group: Some("Movies".into()),
                    badge: None,
                    icon: Some(Icon::Film),
                })
                .collect(),
        );
        out.assets.insert(
            AssetKind::Font,
            project
                .assets
                .fonts
                .iter()
                .map(|f| CatalogPickerEntry::simple(f.clone()))
                .collect(),
        );
        out.assets.insert(
            AssetKind::Script,
            project
                .documents
                .keys()
                .map(|p| CatalogPickerEntry::simple(p.clone()))
                .collect(),
        );

        let char_symbols = eng
            .characters
            .iter()
            .map(|c| CatalogPickerEntry::simple(c.id.clone()))
            .collect();
        out.symbols
            .insert(CatalogDomain::CharacterId, char_symbols);

        let mut ui_screens = Vec::new();
        for screen in project.authoring_index.ui_screens.values() {
            ui_screens.push(
                CatalogPickerEntry::simple(screen.canonical_selector.clone())
                    .with_subtitle(screen.path.clone()),
            );
        }
        out.symbols
            .insert(CatalogDomain::UiComponent, ui_screens);

        for c in &eng.characters {
            let key = c.id.to_ascii_lowercase();
            out.character_poses.insert(
                key.clone(),
                c.poses
                    .iter()
                    .map(|p| CatalogPickerEntry::simple(p.clone()).with_group(c.id.clone()))
                    .collect(),
            );
            out.character_motions.insert(
                key,
                c.motions
                    .iter()
                    .map(|m| CatalogPickerEntry::simple(m.clone()).with_group(c.id.clone()))
                    .collect(),
            );
        }

        out
    }

    pub fn insert_asset_entries(&mut self, kind: AssetKind, entries: Vec<CatalogPickerEntry>) {
        self.assets.insert(kind, entries);
    }

    pub fn insert_symbol_entries(
        &mut self,
        domain: CatalogDomain,
        entries: Vec<CatalogPickerEntry>,
    ) {
        self.symbols.insert(domain, entries);
    }

    pub fn insert_character_poses(
        &mut self,
        actor_id: impl Into<String>,
        poses: Vec<CatalogPickerEntry>,
    ) {
        self.character_poses
            .insert(actor_id.into().to_ascii_lowercase(), poses);
    }

    pub fn insert_character_motions(
        &mut self,
        actor_id: impl Into<String>,
        motions: Vec<CatalogPickerEntry>,
    ) {
        self.character_motions
            .insert(actor_id.into().to_ascii_lowercase(), motions);
    }

    pub fn insert_stage_elements(
        &mut self,
        stage_id: impl Into<String>,
        kind: StageElementKind,
        elements: Vec<CatalogPickerEntry>,
    ) {
        self.stage_elements
            .insert((stage_id.into().to_ascii_lowercase(), kind), elements);
    }

    /// Resolves options for `AssetPath`, `CatalogSymbol`, or `ScopedCatalog` using sibling values.
    pub fn resolve_options(
        &self,
        subtype: &PropertySubType,
        sibling_values: &BTreeMap<RelativePropPath, PropertyLiteral>,
    ) -> Vec<CatalogPickerEntry> {
        match subtype {
            PropertySubType::AssetPath(kind) => {
                self.assets.get(kind).cloned().unwrap_or_default()
            }
            PropertySubType::CatalogSymbol(domain) => {
                self.symbols.get(domain).cloned().unwrap_or_default()
            }
            PropertySubType::ScopedCatalog(query) => match query {
                ScopedCatalogQuery::CharacterPose { actor_source } => {
                    if let Some(actor) = extract_string_sibling(sibling_values, actor_source) {
                        self.character_poses
                            .get(&actor.to_ascii_lowercase())
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        flatten_unique(self.character_poses.values())
                    }
                }
                ScopedCatalogQuery::CharacterMotion { actor_source } => {
                    if let Some(actor) = extract_string_sibling(sibling_values, actor_source) {
                        self.character_motions
                            .get(&actor.to_ascii_lowercase())
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        flatten_unique(self.character_motions.values())
                    }
                }
                ScopedCatalogQuery::StageElement {
                    stage_source,
                    element_kind,
                } => {
                    if let Some(stage) = extract_string_sibling(sibling_values, stage_source) {
                        self.stage_elements
                            .get(&(stage.to_ascii_lowercase(), *element_kind))
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        let matching: Vec<&Vec<CatalogPickerEntry>> = self
                            .stage_elements
                            .iter()
                            .filter_map(|((_, k), v)| (*k == *element_kind).then_some(v))
                            .collect();
                        flatten_unique(matching)
                    }
                }
            },
            _ => Vec::new(),
        }
    }
}

fn extract_string_sibling(
    sibling_values: &BTreeMap<RelativePropPath, PropertyLiteral>,
    path: &RelativePropPath,
) -> Option<String> {
    match sibling_values.get(path)? {
        PropertyLiteral::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        PropertyLiteral::Enum { variant, .. } if !variant.trim().is_empty() => {
            Some(variant.trim_start_matches('.').to_owned())
        }
        _ => None,
    }
}

fn flatten_unique<'a, I>(lists: I) -> Vec<CatalogPickerEntry>
where
    I: IntoIterator<Item = &'a Vec<CatalogPickerEntry>>,
{
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for list in lists {
        for entry in list {
            if seen.insert(entry.id.clone()) {
                out.push(entry.clone());
            }
        }
    }
    out
}

/// Complete, cloneable, self-contained row specification ready for `PropertyRowShell` and
/// `PropertyDrawerRegistry` reconciliation (safe to store inside deferred blur/scrub retries).
#[derive(Clone, Debug)]
pub struct UniversalRowSpec {
    pub address: PropertyAddress,
    pub schema: PropertySchema,
    pub snapshot: PropertySnapshot,
    pub conditions: RowConditionState,
    pub sibling_values: BTreeMap<RelativePropPath, PropertyLiteral>,
    pub child_rows: Vec<UniversalRowSpec>,
    pub ordered_list_items: Vec<OrderedListItemSnapshot>,
    pub cached_pre_driver: Option<PropertyLiteral>,
    pub cached_channel_pre_drivers: [Option<PropertyLiteral>; 4],
    pub cached_variant_payloads: BTreeMap<String, Vec<PropertyLiteral>>,
    pub token: InteractionToken,
}

impl UniversalRowSpec {
    /// Creates a standalone row spec for direct headless tests or custom callers.
    pub fn new(
        address: PropertyAddress,
        schema: PropertySchema,
        snapshot: PropertySnapshot,
    ) -> Self {
        Self {
            address,
            schema,
            snapshot,
            conditions: RowConditionState::default(),
            sibling_values: BTreeMap::new(),
            child_rows: Vec::new(),
            ordered_list_items: Vec::new(),
            cached_pre_driver: None,
            cached_channel_pre_drivers: [None, None, None, None],
            cached_variant_payloads: BTreeMap::new(),
            token: InteractionToken {
                session_id: SessionId::new(1),
                form_generation: 1,
                interaction_id: 1,
            },
        }
    }

    pub fn with_conditions(mut self, conditions: RowConditionState) -> Self {
        self.conditions = conditions;
        self
    }

    pub fn with_sibling_value(
        mut self,
        rel_path: impl Into<RelativePropPath>,
        literal: PropertyLiteral,
    ) -> Self {
        self.sibling_values.insert(rel_path.into(), literal);
        self
    }

    pub fn with_cached_pre_driver(mut self, literal: Option<PropertyLiteral>) -> Self {
        self.cached_pre_driver = literal;
        self
    }

    pub fn with_token(mut self, token: InteractionToken) -> Self {
        self.token = token;
        self
    }

    /// Evaluates `schema.meta` conditions against a custom [`ConditionValue`] closure.
    pub fn evaluate_conditions_with<F>(mut self, resolve: F) -> Self
    where
        F: Fn(&RelativePropPath) -> ConditionValue,
    {
        self.conditions = evaluate_row_conditions(&self.schema.meta, &|expr| {
            eval_condition(expr, &resolve)
        });
        self
    }

    /// Builds a complete recursive [`UniversalRowSpec`] from a live [`PropertySession`] and
    /// [`EditorProject`], resolving sibling conditions, scoped catalog dependencies, cached
    /// drafts, and structural children.
    pub fn from_session(
        project: &EditorProject,
        session: &mut PropertySession,
        address: PropertyAddress,
        schema: PropertySchema,
    ) -> Self {
        Self::from_session_bounded(project, session, address, schema, 0)
    }

    fn from_session_bounded(
        project: &EditorProject,
        session: &mut PropertySession,
        address: PropertyAddress,
        schema: PropertySchema,
        depth: usize,
    ) -> Self {
        let snapshot = session.read(project, &address, &schema);
        let conditions = evaluate_row_conditions(&schema.meta, &|expr: &ConditionExpr| {
            session.eval_condition_at(project, &address, expr)
        });

        let mut sibling_values = BTreeMap::new();
        if let PropertySubType::ScopedCatalog(query) = &schema.subtype {
            let rel = match query {
                ScopedCatalogQuery::CharacterPose { actor_source }
                | ScopedCatalogQuery::CharacterMotion { actor_source } => actor_source,
                ScopedCatalogQuery::StageElement { stage_source, .. } => stage_source,
            };
            if let Some(sibling_path) = address.path.resolve_relative(rel) {
                let probe_schema = PropertySchema::new("__sibling_probe", ValueDomain::String);
                let sibling_snap =
                    session.read(project, &address.with_path(sibling_path), &probe_schema);
                if let Some(lit) = sibling_snap.value.effective_literal().cloned() {
                    sibling_values.insert(rel.clone(), lit);
                }
            }
        }

        let cached_pre_driver = session
            .draft_cache()
            .pre_driver_literal(&address, None)
            .cloned();
        let cached_channel_pre_drivers = std::array::from_fn(|i| {
            session
                .draft_cache()
                .pre_driver_literal(&address, Some(i as u8))
                .cloned()
        });

        let mut cached_variant_payloads = BTreeMap::new();
        let mut child_rows = Vec::new();
        if depth < 8 {
            match &schema.domain {
                ValueDomain::Struct(struct_ref) => {
                    if let Some(struct_schema) = session.resolve_struct_schema(struct_ref).cloned()
                    {
                        for field in &struct_schema.fields {
                            let child_addr = address.child(PathSegment::Field(field.name.clone()));
                            child_rows.push(Self::from_session_bounded(
                                project,
                                session,
                                child_addr,
                                field.property.clone(),
                                depth + 1,
                            ));
                        }
                    }
                }
                ValueDomain::Optional(inner) => {
                    let is_non_null = !matches!(
                        snapshot.value.effective_literal(),
                        None | Some(PropertyLiteral::Null)
                    );
                    if is_non_null {
                        child_rows.push(Self::from_session_bounded(
                            project,
                            session,
                            address.clone(),
                            (**inner).clone(),
                            depth + 1,
                        ));
                    }
                }
                ValueDomain::List { item, .. } => {
                    if let Some(PropertyLiteral::List(items)) = snapshot.value.effective_literal() {
                        for idx in 0..items.len() {
                            let child_addr = address.child(PathSegment::ListIndex(idx));
                            child_rows.push(Self::from_session_bounded(
                                project,
                                session,
                                child_addr,
                                (**item).clone(),
                                depth + 1,
                            ));
                        }
                    }
                }
                ValueDomain::Map { value, .. } => {
                    if let Some(PropertyLiteral::Record(entries)) =
                        snapshot.value.effective_literal()
                    {
                        for key in entries.keys() {
                            let mut entry_schema = (**value).clone();
                            entry_schema.meta.label = key.clone();
                            let child_addr = address.child(PathSegment::MapKey(key.clone()));
                            child_rows.push(Self::from_session_bounded(
                                project,
                                session,
                                child_addr,
                                entry_schema,
                                depth + 1,
                            ));
                        }
                    }
                }
                ValueDomain::Enum(enum_ref) => {
                    if let Some(enum_schema) = session.resolve_enum_schema(enum_ref).cloned() {
                        for v in &enum_schema.variants {
                            if let Some(cached) =
                                session.draft_cache().variant_payload(&address, &v.name)
                            {
                                cached_variant_payloads.insert(v.name.clone(), cached.to_vec());
                            }
                        }
                        if let Some(PropertyLiteral::Enum {
                            variant, payload, ..
                        }) = snapshot.value.effective_literal().cloned()
                            && let Some(var_schema) = enum_schema.variant(&variant)
                        {
                            for (idx, payload_prop) in var_schema.payload.iter().enumerate() {
                                let child_addr = address.child(PathSegment::VariantPayload {
                                    variant: var_schema.name.clone(),
                                    prop: payload_prop.id.clone(),
                                });
                                let mut child_spec = Self::from_session_bounded(
                                    project,
                                    session,
                                    child_addr,
                                    payload_prop.clone(),
                                    depth + 1,
                                );
                                if matches!(child_spec.snapshot.value, ReadValue::Invalid { .. } | ReadValue::Omitted { .. })
                                    && let Some(lit) = payload.get(idx)
                                {
                                    child_spec.snapshot.value = ReadValue::Literal {
                                        value: lit.clone(),
                                        raw_spelling: None,
                                    };
                                }
                                child_rows.push(child_spec);
                            }
                        }
                    }
                }
                ValueDomain::Union { members } => {
                    for m in members {
                        if let Some(cached) = session
                            .draft_cache()
                            .variant_payload(&address, &m.member_id)
                        {
                            cached_variant_payloads
                                .insert(m.member_id.clone(), cached.to_vec());
                        }
                    }
                    let active_member = select_active_union_member(members, &snapshot.value);
                    if let Some(member) = active_member {
                        let child_addr = address.child(PathSegment::VariantPayload {
                            variant: member.member_id.clone(),
                            prop: member.schema.id.clone(),
                        });
                        child_rows.push(Self::from_session_bounded(
                            project,
                            session,
                            child_addr,
                            member.schema.clone(),
                            depth + 1,
                        ));
                    }
                }
                _ => {}
            }
        }

        let token = session.mint_interaction_token();
        Self {
            address,
            schema,
            snapshot,
            conditions,
            sibling_values,
            child_rows,
            ordered_list_items: Vec::new(),
            cached_pre_driver,
            cached_channel_pre_drivers,
            cached_variant_payloads,
            token,
        }
    }
}

pub(crate) fn select_active_union_member<'a>(
    members: &'a [hiraku_schema::UnionMemberSchema],
    read_value: &ReadValue,
) -> Option<&'a hiraku_schema::UnionMemberSchema> {
    if let Some(lit) = read_value.effective_literal() {
        for m in members {
            if literal_matches_domain(lit, &m.schema.domain) {
                return Some(m);
            }
        }
    }
    members.first()
}

pub(crate) fn literal_matches_domain(lit: &PropertyLiteral, domain: &ValueDomain) -> bool {
    match (lit, domain) {
        (PropertyLiteral::Bool(_), ValueDomain::Bool) => true,
        (
            PropertyLiteral::Number(NumericLiteral::Int(_) | NumericLiteral::UInt(_)),
            ValueDomain::Int,
        ) => true,
        (PropertyLiteral::Number(_), ValueDomain::Float) => true,
        (PropertyLiteral::String(_), ValueDomain::String) => true,
        (PropertyLiteral::Enum { .. }, ValueDomain::Enum(_)) => true,
        (PropertyLiteral::Vector(_), ValueDomain::VecN { .. } | ValueDomain::Color) => true,
        (PropertyLiteral::List(_), ValueDomain::List { .. }) => true,
        (PropertyLiteral::Dimension(_), ValueDomain::Dimension) => true,
        (lit, ValueDomain::Dimension) => {
            hiraku_schema::DimensionValue::from_property_literal(lit).is_some()
        }
        (PropertyLiteral::Record(_), ValueDomain::Struct(_) | ValueDomain::Map { .. }) => true,
        (PropertyLiteral::Null, ValueDomain::Optional(_)) => true,
        _ => false,
    }
}

/// Synthesizes a clean non-semantic fallback literal when inserting a new property, list item,
/// or clearing a driver without a prior cached draft.
pub fn default_literal_for_schema(
    schema: &PropertySchema,
    schemas: &SchemaCatalog,
) -> PropertyLiteral {
    if let Some(seed) = &schema.meta.suggested_value {
        return seed.clone();
    }
    match (&schema.domain, &schema.subtype) {
        (_, PropertySubType::DurationSec { literal_syntax }) => match literal_syntax {
            DurationSyntax::HksSuffixed | DurationSyntax::PlainMilliseconds => {
                PropertyLiteral::duration_ms(300.0)
            }
            DurationSyntax::PlainSeconds => PropertyLiteral::float(0.3),
        },
        (ValueDomain::Bool, _) => PropertyLiteral::Bool(false),
        (ValueDomain::Int, _) => {
            let lo = schema
                .numeric
                .and_then(|n| n.authoring.soft_min.or(n.authoring.hard_min))
                .unwrap_or(0.0);
            PropertyLiteral::int(lo.round() as i64)
        }
        (ValueDomain::Float, _) => {
            let base = schema
                .numeric
                .map(|n| {
                    let lo = n.authoring.soft_min.or(n.authoring.hard_min).unwrap_or(0.0);
                    let hi = n
                        .authoring
                        .soft_max
                        .or(n.authoring.hard_max)
                        .unwrap_or(1.0);
                    0.0_f64.clamp(lo, hi.max(lo))
                })
                .unwrap_or(0.0);
            PropertyLiteral::float(base)
        }
        (ValueDomain::String, PropertySubType::ColorSrgb { alpha, .. })
        | (ValueDomain::String, PropertySubType::ColorLinear { alpha, .. }) => {
            if *alpha {
                PropertyLiteral::string("#FFFFFFFF")
            } else {
                PropertyLiteral::string("#FFFFFF")
            }
        }
        (ValueDomain::String, _) => PropertyLiteral::string(""),
        (ValueDomain::Color, PropertySubType::ColorSrgb { alpha, encoding })
        | (ValueDomain::Color, PropertySubType::ColorLinear { alpha, encoding, .. }) => {
            let count = if *alpha { 4 } else { 3 };
            let unit = match encoding {
                hiraku_schema::ColorEncoding::Byte255 | hiraku_schema::ColorEncoding::HexString => {
                    NumericLiteral::Int(255)
                }
                hiraku_schema::ColorEncoding::Float01 => NumericLiteral::Float(1.0),
            };
            PropertyLiteral::Vector(vec![unit; count])
        }
        (ValueDomain::Color, _) => PropertyLiteral::Vector(vec![NumericLiteral::Float(1.0); 4]),
        (ValueDomain::VecN { dim, scalar }, _) => {
            let zero = match scalar {
                ScalarKind::Int => NumericLiteral::Int(0),
                ScalarKind::UInt => NumericLiteral::UInt(0),
                ScalarKind::Float => NumericLiteral::Float(0.0),
            };
            PropertyLiteral::Vector(vec![zero; usize::from(*dim)])
        }
        (ValueDomain::Enum(enum_ref), _) => {
            if let Some(es) = schemas.resolve_enum(enum_ref)
                && let Some(first) = es.variants.first()
            {
                let payload = first
                    .payload
                    .iter()
                    .map(|p| default_literal_for_schema(p, schemas))
                    .collect();
                return PropertyLiteral::Enum {
                    type_name: Some(es.public_name.clone()),
                    variant: first.name.clone(),
                    payload,
                };
            }
            PropertyLiteral::unit_enum("default")
        }
        (ValueDomain::Optional(_), _) => PropertyLiteral::Null,
        (ValueDomain::List { .. }, _) => PropertyLiteral::List(Vec::new()),
        (ValueDomain::Map { .. } | ValueDomain::Struct(_), _) => {
            PropertyLiteral::Record(Default::default())
        }
        (ValueDomain::Dimension, _) => PropertyLiteral::dim_px(0.0),
        (ValueDomain::Union { members }, _) => members
            .first()
            .map(|m| default_literal_for_schema(&m.schema, schemas))
            .unwrap_or(PropertyLiteral::Null),
    }
}

/// Formats a [`PropertyLiteral`] into a concise HKS-compatible expression string for seeding
/// `fx` Driver overlays (`ExpressionMode::{Immediate, ReactiveGetter, ReactiveBinding}`).
pub fn format_literal_for_display(lit: &PropertyLiteral, mode: ExpressionMode) -> String {
    let raw = match lit {
        PropertyLiteral::Null => "null".to_string(),
        PropertyLiteral::Bool(b) => b.to_string(),
        PropertyLiteral::Dimension(dim) => dim.to_hks_canonical(),
        PropertyLiteral::Number(NumericLiteral::Int(v)) => v.to_string(),
        PropertyLiteral::Number(NumericLiteral::UInt(v)) => v.to_string(),
        PropertyLiteral::Number(NumericLiteral::Float(v)) => {
            hiraku_petals::format_scalar_value(*v, true, 0, 6)
        }
        PropertyLiteral::Number(NumericLiteral::DurationMs(ms)) => format!("{ms}ms"),
        PropertyLiteral::String(s) => format!("{s:?}"),
        PropertyLiteral::Enum {
            variant, payload, ..
        } => {
            let v = variant.trim_start_matches('.');
            if payload.is_empty() {
                format!(".{v}")
            } else {
                let args: Vec<String> = payload
                    .iter()
                    .map(|p| format_literal_for_display(p, ExpressionMode::Immediate))
                    .collect();
                format!(".{v}({})", args.join(", "))
            }
        }
        PropertyLiteral::Vector(nums) => {
            let parts: Vec<String> = nums
                .iter()
                .map(|n| {
                    format_literal_for_display(
                        &PropertyLiteral::Number(*n),
                        ExpressionMode::Immediate,
                    )
                })
                .collect();
            format!("({})", parts.join(", "))
        }
        PropertyLiteral::List(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|i| format_literal_for_display(i, ExpressionMode::Immediate))
                .collect();
            format!("[{}]", parts.join(", "))
        }
        PropertyLiteral::Record(map) => {
            if map.is_empty() {
                ".{}".to_string()
            } else {
                let fields: Vec<String> = map
                    .iter()
                    .map(|(k, v)| {
                        format!(
                            "{k}: {}",
                            format_literal_for_display(v, ExpressionMode::Immediate)
                        )
                    })
                    .collect();
                format!(".{{ {} }}", fields.join(", "))
            }
        }
    };
    match mode {
        ExpressionMode::ReactiveGetter
            if !raw.trim_start().starts_with('{') =>
        {
            format!("{{ {raw} }}")
        }
        _ => raw,
    }
}
