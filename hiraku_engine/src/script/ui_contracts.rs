//! Authenticated UI declarations specialize calls without linking UI executable code.
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};
use hiraku_script::{BuiltinManifest, CompileError, Expr, ExprKind, FunctionSignature, ProjectError, ScriptSource, ScriptType, Span, Stmt};
use hiraku_script::contract::FunctionContract;
use super::capabilities::ui_roles::{UiRole, UiRoleCodec, UiTarget};
mod runtime;
pub(super) use runtime::RuntimeUiContracts;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CallKind { Open, Mount, Set, WithRole }

#[derive(Default)]
pub(super) struct UiContracts {
    components: BTreeMap<String, Arc<FunctionContract>>,
    implicit_inputs: BTreeSet<String>,
    roles: BTreeMap<UiRole, Arc<BTreeMap<String, RoleBinding>>>,
    calls: BTreeMap<String, Arc<SourceCalls>>,
}

#[derive(Clone)]
struct RoleBinding {
    caller: String,
    span: Span,
}

#[derive(Clone, Default)]
struct SourceCalls {
    targets: BTreeSet<(CallKind, UiTarget)>,
    bound_roles: BTreeSet<UiRole>,
}

fn error(path: &str, message: impl Into<String>, span: Option<Span>) -> ProjectError {
    ProjectError { path: path.into(), error: CompileError { message: message.into(), span } }
}

/// Match presentation path resolution, including package-rooted `ui/...` paths.
pub(super) fn component_path(origin: &str, component: &str) -> String {
    if component.starts_with("hdp://") {
        return crate::vfs::normalize_virtual_asset_path(component);
    }
    let uri = |scheme: &str, path: &std::path::Path| {
        let normalized = crate::vfs::normalize_relative_path(path);
        let normalized = normalized.to_string_lossy();
        let mut result = String::with_capacity(scheme.len() + 3 + normalized.len());
        result.push_str(scheme);
        result.push_str("://");
        result.extend(normalized.chars().map(|character| if character == '\\' { '/' } else { character }));
        result
    };
    if let Some((scheme, path)) = component.split_once("://") {
        return uri(scheme, std::path::Path::new(path));
    }
    if component.starts_with("ui/") {
        if let Some((archive, _)) = crate::vfs::split_hdp_asset_path(origin) {
            return crate::vfs::join_virtual_root(&format!("hdp://{archive}/"), component);
        }
        return crate::vfs::normalize_virtual_asset_path(component);
    }
    if let Some((scheme, path)) = origin.split_once("://") && scheme != "hdp" {
        let parent = std::path::Path::new(path).parent().unwrap_or_else(|| std::path::Path::new(""));
        return uri(scheme, &parent.join(component));
    }
    let parent = origin.rsplit_once('/').map_or("", |(parent, _)| parent);
    crate::vfs::join_virtual_root(parent, component)
}

impl UiContracts {
    /// Offline authoring validates all entries and role replacements, including
    /// declarations that no current story opens.
    pub(super) fn prepare(sources: &[ScriptSource]) -> Result<Self, Vec<ProjectError>> {
        RuntimeUiContracts::prepare_full(sources)
    }

    fn collect_call(&mut self, caller: &str, expression: &Expr) {
        let ExprKind::Call { callee, arguments, .. } = &expression.kind else { return };
        let ExprKind::Member { object, name } = &callee.kind else { return };
        if !matches!(&object.kind, ExprKind::Ident(owner) if owner == "ui") { return; }
        let (kind, index) = match name.as_str() {
            "open" => (CallKind::Open, 0), "mount" => (CallKind::Mount, 0),
            "set" => (CallKind::Set, 1), "withRole" => (CallKind::WithRole, 1), _ => return,
        };
        let Some(argument) = arguments.get(index) else { return };
        let target = match &argument.value.kind {
            ExprKind::String { value: path, .. } => UiTarget::Component(Arc::new(path.clone())),
            ExprKind::Symbol(role) => {
                let Some(role) = UiRole::from_key(role) else { return };
                UiTarget::Role(role)
            }
            _ => return,
        };
        let calls = Arc::make_mut(self.calls.entry(caller.into()).or_default());
        if matches!(kind, CallKind::Set | CallKind::WithRole) {
            let Some(role) = arguments.first() else { return };
            let ExprKind::Symbol(role) = &role.value.kind else { return };
            let Some(role) = UiRole::from_key(role) else { return };
            let UiTarget::Component(component) = &target else { return };
            let path = component_path(caller, component);
            calls.bound_roles.insert(role);
            Arc::make_mut(self.roles.entry(role).or_default()).entry(path)
                .or_insert_with(|| RoleBinding { caller: caller.into(), span: expression.span });
        }
        calls.targets.insert((kind, target));
    }

    fn validate_role_contracts(&self) -> Result<(), Vec<ProjectError>> {
        let mut errors = Vec::new();
        for (role, targets) in &self.roles {
            let mut expected = None;
            for (target, binding) in targets.iter() {
                let Some(contract) = self.components.get(target) else {
                    // Only the resolved native call may reject an unmatched AST candidate.
                    continue;
                };
                let signature = contract.signature();
                let host_input = match role {
                    UiRole::Dialogue | UiRole::Choice => self.implicit_inputs.contains(target)
                        || matches!(signature.parameters.as_slice(), [ScriptType::Record(fields)] if fields.is_empty()),
                    UiRole::Loading => matches!(signature.parameters.as_slice(), [ScriptType::Record(fields)]
                        if fields.len() == 1 && fields.get("fraction") == Some(&ScriptType::Float)),
                    _ => true,
                };
                if matches!(role, UiRole::Dialogue | UiRole::Choice | UiRole::Loading)
                    && (!host_input || signature.result != ScriptType::Unit)
                {
                    errors.push(error(&binding.caller, format!("automatic UI role `{}` has an incompatible host input or Result", role.as_key()), Some(binding.span)));
                }
                if expected.is_some_and(|expected| expected != contract) {
                    errors.push(error(&binding.caller, format!("replacement for UI role `{}` changes its input or result contract", role.as_key()), Some(binding.span)));
                } else { expected = Some(contract); }
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    pub(super) fn manifest(&self, mut manifest: BuiltinManifest, domain: crate::authoring::ScriptDomain) -> Result<BuiltinManifest, Vec<ProjectError>> {
        let lookup = |name: &str| {
            let builtin = hiraku_script::native::stable_builtin_id(name);
            manifest.signature(builtin).map(|_| builtin)
        };
        let open = lookup("ui.open");
        let mount = lookup("ui.mount");
        let set = lookup("ui.set");
        let with_role = lookup("ui.withRole");
        for (builtin, argument) in [(open, 0), (mount, 0), (set, 1), (with_role, 1)] {
            if let Some(builtin) = builtin { manifest.require_literal_contract(builtin, argument); }
        }
        for builtin in [set, with_role].into_iter().flatten() { manifest.require_literal_argument(builtin, 0); }
        let role_type = UiRoleCodec::from_manifest(&manifest).map_err(|failure| vec![error("project", failure.to_string(), None)])?.script_type();
        let open_receipt = open.and_then(|id| manifest.signature(id)).map(|signature| signature.result.clone());
        let mount_receipt = mount.and_then(|id| manifest.signature(id)).map(|signature| signature.result.clone());
        let set_signature = set.and_then(|id| manifest.signature(id)).map(|signature| Arc::new(signature.clone()));
        let scope_signature = with_role.and_then(|id| manifest.signature(id)).map(|signature| Arc::new(signature.clone()));
        let mut imported = BTreeMap::new();
        for (path, contract) in &self.components {
            let mut signature = manifest.import_contract(contract);
            if self.implicit_inputs.contains(path) { signature.parameters.push(ScriptType::Record(BTreeMap::new())); }
            signature.parameters.insert(0, ScriptType::String);
            imported.insert(path.as_str(), Arc::new(signature));
        }
        let mut modified = BTreeMap::new();
        let mut registrations = Vec::new();
        for (caller, calls) in &self.calls {
            if crate::authoring::script_domain(caller) != Some(domain) { continue; }
            for (kind, target) in &calls.targets {
                let builtin = match kind {
                    CallKind::Open => open, CallKind::Mount => mount, CallKind::Set => set, CallKind::WithRole => with_role,
                };
                let Some(builtin) = builtin else { continue };
                let path = match target {
                    UiTarget::Component(path) => component_path(caller, path),
                    UiTarget::Role(role) => {
                        let Some(path) = self.roles.get(role).and_then(|targets| targets.keys().find(|path| self.components.contains_key(*path))) else { continue };
                        path.clone()
                    }
                };
                let Some((&path, component)) = imported.get_key_value(path.as_str()) else {
                    // A shadowed `ui` value is not a native call. Genuine native
                    // calls fail closed in HIR when their literal contract is absent.
                    continue;
                };
                let is_role = matches!(target, UiTarget::Role(_));
                let signature = match kind {
                    CallKind::Set => set_signature.as_ref().expect("role binding signature").clone(),
                    CallKind::WithRole => scope_signature.as_ref().expect("role scope signature").clone(),
                    CallKind::Open if domain == crate::authoring::ScriptDomain::Story && !is_role => component.clone(),
                    _ => modified.entry((*kind, path, is_role)).or_insert_with(|| {
                        let mut signature = component.as_ref().clone();
                        if is_role { signature.parameters[0] = role_type.clone(); }
                        if *kind == CallKind::Mount { signature.result = mount_receipt.clone().expect("mount builder"); }
                        else if domain == crate::authoring::ScriptDomain::Ui { signature.result = open_receipt.clone().expect("queued open receipt"); }
                        Arc::new(signature)
                    }).clone(),
                };
                registrations.push((caller.clone(), builtin, target.literal().to_owned(), signature));
            }
        }
        manifest.add_literal_contracts(registrations);
        Ok(manifest)
    }

    pub(super) fn entry_manifest(&self, mut manifest: BuiltinManifest, path: &str) -> BuiltinManifest {
        let Some(contract) = self.components.get(path) else { return manifest };
        let result = manifest.import_contract(contract).result;
        let mut overrides = Vec::new();
        for name in ["ui.close", "ui.complete"] {
            let builtin = hiraku_script::native::stable_builtin_id(name);
            if manifest.signature(builtin).is_some() {
                let receipt = manifest.signature(builtin).expect("UI result primitive signature").result.clone();
                overrides.push((builtin, FunctionSignature {
                    receiver: None, parameters: vec![result.clone()], variadic: None, result: receipt,
                    auto_bounds: Vec::new(),
                }));
            }
        }
        manifest = manifest.with_signatures(overrides);
        manifest
    }
}

fn walk_statements(statements: &[Stmt], visit: &mut impl FnMut(&Expr)) {
    for statement in statements {
        match statement {
            Stmt::Return { value, .. } | Stmt::Global { value, .. } => { if let Some(value) = value { walk_expression(value, visit); } }
            Stmt::Let { value, .. } | Stmt::Expr(value) => walk_expression(value, visit),
            Stmt::Assign { target, value, .. } => { walk_expression(target, visit); walk_expression(value, visit); }
            Stmt::Function { body, .. } | Stmt::While { body, .. } => {
                if let Stmt::While { condition, .. } = statement { walk_expression(condition, visit); }
                walk_statements(&body.statements, visit);
            }
            Stmt::If { condition, then_block, else_block, .. } => {
                walk_expression(condition, visit); walk_statements(&then_block.statements, visit);
                if let Some(block) = else_block { walk_statements(&block.statements, visit); }
            }
            Stmt::Property { getter, setter, .. } => {
                walk_statements(&getter.statements, visit);
                if let Some((_, block)) = setter { walk_statements(&block.statements, visit); }
            }
            Stmt::Extend { methods, .. } | Stmt::Protocol { methods, .. } => walk_statements(methods, visit),
            Stmt::Import { .. } | Stmt::Enum { .. } | Stmt::Struct { .. } | Stmt::TypeAlias { .. } => {}
        }
    }
}

fn walk_expression(expression: &Expr, visit: &mut impl FnMut(&Expr)) {
    visit(expression);
    match &expression.kind {
        ExprKind::Call { callee, arguments, trailing_block, .. } => {
            walk_expression(callee, visit);
            for argument in arguments { walk_expression(&argument.value, visit); }
            if let Some(block) = trailing_block { walk_statements(&block.statements, visit); }
        }
        ExprKind::When { value, arms } => {
            walk_expression(value, visit);
            for arm in arms { walk_statements(&arm.body.statements, visit); }
        }
        ExprKind::Binding(value) | ExprKind::UnaryMinus(value) | ExprKind::Not(value) | ExprKind::NonNull(value)
        | ExprKind::Member { object: value, .. } | ExprKind::SafeMember { object: value, .. } | ExprKind::Cast { value, .. } => walk_expression(value, visit),
        ExprKind::Elvis { value: left, fallback: right } | ExprKind::Binary { left, right, .. } => { walk_expression(left, visit); walk_expression(right, visit); }
        ExprKind::Tuple(values) | ExprKind::List(values) => { for value in values { walk_expression(value, visit); } }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => { for field in fields { walk_expression(&field.value, visit); } }
        ExprKind::Lambda { body, .. } | ExprKind::Block(body) => walk_statements(&body.statements, visit),
        ExprKind::Unit | ExprKind::Null | ExprKind::Ellipsis | ExprKind::Ident(_) | ExprKind::Symbol(_) | ExprKind::Bool(_)
        | ExprKind::Integer(_) | ExprKind::Duration(_) | ExprKind::Number { .. } | ExprKind::String { .. } => {}
    }
}

#[cfg(test)]
mod tests ;

#[cfg(test)]
mod role_tests ;
