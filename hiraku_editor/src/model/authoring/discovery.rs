use super::{
    catalog::VersionedResolvedCatalog,
    document_facts::{DocumentFacts, ProfileValueKind, SymbolOccurrence},
    functions::{FunctionIndex, GlobalVarIndex, UiScreen, UiScreenIndex, VariableBinding},
};
use crate::model::EditorProject;
use hiraku_schema::PluginSchemaBundle;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TypeResolution {
    Known(ProfileValueKind),
    Ambiguous(Vec<ProfileValueKind>),
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default)]
pub struct ProfileKeyFacts {
    pub key: String,
    pub occurrences: Vec<SymbolOccurrence>,
    pub inferred_type: TypeResolution,
    pub default_fallbacks_seen: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SaveSlotFacts {
    pub key: String,
    pub is_valid_key: bool,
    pub occurrences: Vec<SymbolOccurrence>,
}

#[derive(Default, Clone, Debug)]
pub struct AuthoringIndex {
    pub index_generation: u64,
    pub documents: BTreeMap<String, DocumentFacts>,
    pub profile_keys: BTreeMap<String, ProfileKeyFacts>,
    pub save_slots: BTreeMap<String, SaveSlotFacts>,
    pub functions: FunctionIndex,
    pub globals: GlobalVarIndex,
    pub ui_screens: UiScreenIndex,
    pub resolved_catalog: VersionedResolvedCatalog,
}

impl AuthoringIndex {
    pub fn upsert_document(&mut self, path: &str, source: &str, source_revision: u64) -> bool {
        if !self.update(path, source, source_revision) {
            return false;
        }
        self.rebuild();
        true
    }

    fn update(&mut self, path: &str, source: &str, source_revision: u64) -> bool {
        if !path.ends_with(".hks") {
            return false;
        }
        let hash = blake3::hash(source.as_bytes());
        if let Some(doc) = self.documents.get_mut(path) {
            doc.source_revision = source_revision;
            if doc.content_hash == hash {
                return false;
            }
        }
        let facts = DocumentFacts::extract(path, source, source_revision, hash);
        if facts.stale_on_parse_error
            && let Some(previous) = self.documents.get_mut(path)
        {
            // Hash the current buffer but keep the last successful AST's facts and domain.
            previous.stale_on_parse_error = true;
            previous.content_hash = hash;
        } else {
            self.documents.insert(path.to_owned(), facts);
        }
        true
    }

    pub fn remove_document(&mut self, path: &str) -> bool {
        if self.documents.remove(path).is_none() {
            return false;
        }
        self.rebuild();
        true
    }

    /// Batch all changes into one generation, recording each document's `source_generation`.
    pub fn sync_project(&mut self, project: &EditorProject) -> bool {
        let count = self.documents.len();
        self.documents
            .retain(|path, _| project.documents.contains_key(path));
        let mut changed = self.documents.len() != count;
        for (path, doc) in &project.documents {
            changed |= self.update(path, &doc.source, doc.source_generation);
        }
        if changed || self.resolved_catalog.index_generation() != self.index_generation {
            self.rebuild();
        }
        changed
    }

    fn rebuild(&mut self) {
        self.index_generation += 1;
        self.profile_keys.clear();
        self.save_slots.clear();
        self.functions = FunctionIndex::default();
        self.globals.clear();
        self.ui_screens.clear();
        let mut harvested_bundles: Vec<PluginSchemaBundle> = Vec::new();
        for doc in self.documents.values() {
            if !doc.harvested_schemas.invocations.is_empty()
                || !doc.harvested_schemas.structs.is_empty()
                || !doc.harvested_schemas.enums.is_empty()
            {
                harvested_bundles.push(doc.harvested_schemas.clone());
            }
            self.functions.add(doc);
            for global in &doc.globals {
                self.globals
                    .entry(global.name.clone())
                    .or_default()
                    .push(global.clone());
            }
            for f in doc.ui_exports() {
                let selector = format!("{}.{}", f.module_path, f.name);
                let canonical_selector = format!("@root.{selector}");
                self.ui_screens.insert(
                    canonical_selector.clone(),
                    UiScreen {
                        path: f.path.clone(),
                        name: f.name.clone(),
                        canonical_selector,
                        relative_selector: format!("@{selector}"),
                        context_params: f.context_params.clone(),
                        modal_props_type: f.modal_props_type.clone(),
                        modal_return_type: f.modal_return_type.clone(),
                        params: f.params.clone(),
                        roles: vec![],
                    },
                );
            }
        }
        self.resolved_catalog
            .rebuild_from_documents(self.index_generation, harvested_bundles);
        for doc in self.documents.values() {
            for (role, target) in &doc.ui_roles {
                if let Some(screen) = self.ui_screens.get_mut(target)
                    && !screen.roles.contains(role)
                {
                    screen.roles.push(role.clone());
                }
            }
            for access in &doc.profile_accesses {
                let entry = self
                    .profile_keys
                    .entry(access.key.clone())
                    .or_insert_with(|| ProfileKeyFacts {
                        key: access.key.clone(),
                        ..Default::default()
                    });
                let mut occurrence = access.clone();
                if let Some(name) = &access.global_hint
                    && let Some([binding]) = self.globals.get(name).map(Vec::as_slice)
                {
                    occurrence.inferred_type =
                        binding.ty.as_ref().and_then(ProfileValueKind::from_type);
                }
                entry.occurrences.push(occurrence);
            }
            for access in &doc.save_slot_accesses {
                self.save_slots
                    .entry(access.key.clone())
                    .or_insert_with(|| SaveSlotFacts {
                        key: access.key.clone(),
                        is_valid_key: access.is_valid_key,
                        occurrences: vec![],
                    })
                    .occurrences
                    .push(access.clone());
            }
        }
        for facts in self.profile_keys.values_mut() {
            let kinds = facts
                .occurrences
                .iter()
                .filter_map(|o| o.inferred_type.clone())
                .collect::<BTreeSet<_>>();
            facts.inferred_type = match kinds.len() {
                0 => TypeResolution::Unknown,
                1 => TypeResolution::Known(kinds.into_iter().next().unwrap()),
                _ => TypeResolution::Ambiguous(kinds.into_iter().collect()),
            };
            facts.default_fallbacks_seen = facts
                .occurrences
                .iter()
                .filter_map(|o| o.fallback.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
        }
    }

    /// Without a cursor, return bindings available at the end of the file.
    pub fn script_variables_at(
        &self,
        path: &str,
        before_byte_offset: Option<usize>,
    ) -> Vec<&VariableBinding> {
        let mut visible = BTreeMap::new();
        for binding in self.globals.values().flatten() {
            if binding.path == path {
                visible.insert(&binding.name, binding);
            } else {
                visible.entry(&binding.name).or_insert(binding);
            }
        }
        if let Some(doc) = self.documents.get(path) {
            for binding in &doc.locals {
                if let Some(scope) = binding.scope
                    && before_byte_offset.map_or_else(
                        || scope.end == doc.source_len + 1,
                        |offset| scope.range().contains(&offset),
                    )
                {
                    visible.insert(&binding.name, binding);
                }
            }
        }
        visible.into_values().collect()
    }
}
