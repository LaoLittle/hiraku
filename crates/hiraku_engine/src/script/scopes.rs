//! Host state overlays follow lexical invocation ownership, not completion order.
use std::{collections::BTreeMap, sync::Arc};
use serde::{Deserialize, Serialize};
use crate::input::policy::{InputMode, InputPatch};
use super::{capabilities::ui_roles::UiRole, execution_runtime::ExecutionId};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Override {
    Input(InputPatch),
    Role { role: UiRole, component: Arc<String> },
    ClickSkip { first_operation: u64, skipped: bool },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Layer { token: u64, owner: ExecutionId, value: Override }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct AuthorScopes {
    next: u64,
    input_base: InputMode,
    role_base: BTreeMap<UiRole, Arc<String>>,
    layers: Vec<Layer>,
    #[serde(skip)]
    input_current: InputMode,
    #[serde(skip)]
    observed_input: InputMode,
}

impl Default for AuthorScopes {
    fn default() -> Self {
        Self { next: 1, input_base: InputMode::default(), role_base: BTreeMap::new(),
            layers: Vec::new(), input_current: InputMode::default(), observed_input: InputMode::default() }
    }
}

pub(super) struct RoleUpdate {
    pub role: UiRole,
    pub component: Option<Arc<String>>,
}

#[derive(Default)]
pub(super) struct Changes {
    pub input: Option<InputMode>,
    pub role: Option<RoleUpdate>,
}

impl AuthorScopes {
    pub(super) fn has_active_layers(&self) -> bool {
        !self.layers.is_empty()
    }

    pub(super) fn role(&self, role: UiRole) -> Option<&Arc<String>> {
        self.layers.iter().rev().find_map(|layer| match &layer.value {
            Override::Role { role: candidate, component } if *candidate == role => Some(component),
            _ => None,
        }).or_else(|| self.role_base.get(&role))
    }

    pub(super) fn initialize_roles(&mut self, registry: &BTreeMap<String, String>) {
        self.role_base = UiRole::ALL.iter().filter_map(|&role| {
            registry.get(role.as_key()).map(|component| (role, Arc::new(component.clone())))
        }).collect();
    }

    pub(super) fn reserve(&mut self) -> Result<u64, &'static str> {
        let token = self.next;
        self.next = token.checked_add(1).ok_or("author scope identifiers exhausted")?;
        Ok(token)
    }

    fn recompute_input(&mut self) -> Option<InputMode> {
        let mut current = self.input_base.clone();
        for layer in &self.layers {
            if let Override::Input(patch) = &layer.value { current = patch.apply(&current); }
        }
        if current == self.input_current { return None; }
        self.input_current = current.clone();
        Some(current)
    }

    pub(super) fn set_input(&mut self, owner: ExecutionId, patch: &InputPatch) -> Changes {
        if let Some(existing) = self.layers.iter_mut().rev().find_map(|layer| {
            if layer.owner == owner && let Override::Input(value) = &mut layer.value { Some(value) }
            else { None }
        }) {
            existing.merge(patch);
        } else { self.input_base = patch.apply(&self.input_base); }
        Changes { input: self.recompute_input(), role: None }
    }

    pub(super) fn acknowledge_input(&mut self, input: &InputMode) {
        self.observed_input = input.clone();
    }

    /// Only accepted scene/user changes alter a live overlay. Author effects
    /// acknowledge their projection separately, so queued effects cannot look
    /// like a user cancellation of an as-yet-unapplied command.
    pub(super) fn observe_input(&mut self, input: &InputMode) {
        if input == &self.observed_input { return; }
        self.observed_input = input.clone();
        if input == &self.input_current { return; }
        if input.enabled != self.input_current.enabled || input.permissions != self.input_current.permissions { return; }
        let patch = InputPatch::playback(input.fast_forward, input.auto);
        if let Some(existing) = self.layers.iter_mut().rev().find_map(|layer| match &mut layer.value {
            Override::Input(value) => Some(value), _ => None,
        }) { existing.merge(&patch); }
        else { self.input_base = patch.apply(&self.input_base); }
        self.recompute_input();
    }

    /// Install the scene's accepted mode before starting a new execution/session.
    /// Live overlays are preserved; user playback updates use set_input instead.
    pub(super) fn initialize_input(&mut self, mut input: InputMode) -> Changes {
        input.clamp_playback();
        self.observed_input = input.clone();
        self.input_base = input;
        Changes { input: self.recompute_input(), role: None }
    }

    pub(super) fn push_input(&mut self, token: u64, owner: ExecutionId, patch: InputPatch) -> Changes {
        self.layers.push(Layer { token, owner, value: Override::Input(patch) });
        Changes { input: self.recompute_input(), role: None }
    }

    pub(super) fn push_click_skip(&mut self, token: u64, owner: ExecutionId, first_operation: u64) -> Changes {
        let skipped = self.click_scope(owner).is_some_and(|(_, skipped)| skipped);
        self.layers.push(Layer { token, owner, value: Override::ClickSkip { first_operation, skipped } });
        Changes::default()
    }

    pub(super) fn click_scope(&self, owner: ExecutionId) -> Option<(u64, bool)> {
        self.layers.iter().rev().find_map(|layer| match layer.value {
            Override::ClickSkip { skipped, .. } if layer.owner == owner => Some((layer.token, skipped)),
            _ => None,
        })
    }

    pub(super) fn click_scope_state(&self, token: u64) -> Option<bool> {
        self.layers.iter().find_map(|layer| match layer.value {
            Override::ClickSkip { skipped, .. } if layer.token == token => Some(skipped),
            _ => None,
        })
    }

    pub(super) fn skip_click_scope(&mut self, token: u64) -> Option<u64> {
        self.layers.iter_mut().find_map(|layer| match &mut layer.value {
            Override::ClickSkip { first_operation, skipped } if layer.token == token => {
                *skipped = true;
                Some(*first_operation)
            }
            _ => None,
        })
    }

    pub(super) fn set_role(&mut self, owner: ExecutionId, role: UiRole, component: Arc<String>) -> Changes {
        let previous = self.role(role).cloned();
        if let Some(existing) = self.layers.iter_mut().rev().find_map(|layer| {
            if layer.owner == owner && let Override::Role { role: candidate, component } = &mut layer.value
                && *candidate == role { Some(component) } else { None }
        }) { *existing = component; }
        else { self.role_base.insert(role, component); }
        self.changed_role(role, previous)
    }

    pub(super) fn push_role(&mut self, token: u64, owner: ExecutionId, role: UiRole, component: Arc<String>) -> Changes {
        let previous = self.role(role).cloned();
        self.layers.push(Layer { token, owner, value: Override::Role { role, component } });
        self.changed_role(role, previous)
    }

    fn changed_role(&self, role: UiRole, previous: Option<Arc<String>>) -> Changes {
        let current = self.role(role);
        Changes { input: None, role: (current != previous.as_ref()).then(|| RoleUpdate {
            role, component: current.cloned(),
        }) }
    }

    pub(super) fn leave(&mut self, token: u64) -> Result<Changes, &'static str> {
        let index = self.layers.iter().position(|layer| layer.token == token)
            .ok_or("unknown author scope token")?;
        let role = match &self.layers[index].value {
            Override::Role { role, .. } => Some((*role, self.role(*role).cloned())),
            Override::Input(_) | Override::ClickSkip { .. } => None,
        };
        self.layers.remove(index);
        Ok(match role {
            Some((role, previous)) => self.changed_role(role, previous),
            None => Changes { input: self.recompute_input(), role: None },
        })
    }

    pub(super) fn cancel(&mut self, owner: Option<ExecutionId>, mut emit: impl FnMut(Changes)) {
        let mut previous = BTreeMap::new();
        for layer in &self.layers {
            if owner.is_none_or(|owner| owner == layer.owner)
                && let Override::Role { role, .. } = &layer.value
            {
                previous.entry(*role).or_insert_with(|| self.role(*role).cloned());
            }
        }
        self.layers.retain(|layer| owner.is_some_and(|owner| owner != layer.owner));
        if let Some(input) = self.recompute_input() { emit(Changes { input: Some(input), role: None }); }
        for (role, old) in previous {
            let changed = self.changed_role(role, old);
            if changed.role.is_some() { emit(changed); }
        }
    }

    pub(super) fn validate(&mut self, expected: impl Iterator<Item = (ExecutionId, u64)>) -> Result<(), &'static str> {
        let mut tokens = BTreeMap::new();
        for layer in &self.layers {
            if layer.token == 0 || layer.token >= self.next || tokens.insert(layer.token, layer.owner).is_some() {
                return Err("invalid author scope ownership or allocation boundary");
            }
        }
        for (owner, token) in expected {
            if tokens.remove(&token) != Some(owner) { return Err("author scope does not match its invocation"); }
        }
        if !tokens.is_empty() || self.next == 0 { return Err("author scope has no invocation"); }
        let mut normalized = self.input_base.clone();
        normalized.clamp_playback();
        if normalized != self.input_base { return Err("invalid base input mode"); }
        self.recompute_input();
        self.observed_input = self.input_current.clone();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
