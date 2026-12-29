use super::{
    document_facts::DocumentFacts,
    types::{ExecutionContract, TypeRef},
};
use hiraku_schema::InvocationSchema;
use hiraku_script::{
    Span,
    ast::{Expr, ExprKind, ModuleAnchor},
    project::canonical_module_name,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthoringParamSig {
    pub name: String,
    pub ty: TypeRef,
}

#[derive(Clone, Debug)]
pub struct AuthoringFunctionSig {
    pub path: String,
    pub module_path: String,
    pub name: String,
    pub exported: bool,
    pub type_parameters: Vec<String>,
    pub context_params: Vec<AuthoringParamSig>,
    pub modal_props_type: Option<String>,
    pub modal_return_type: Option<String>,
    pub params: Vec<AuthoringParamSig>,
    pub return_type: TypeRef,
    pub is_ui_component: bool,
    pub line: usize,
    pub span: Span,
    pub doc: Option<String>,
    pub schema: InvocationSchema,
    pub execution: ExecutionContract,
}

#[derive(Clone, Debug)]
pub struct VariableBinding {
    pub name: String,
    pub mutable: bool,
    pub ty: Option<TypeRef>,
    pub path: String,
    pub line: usize,
    pub span: Span,
    /// None for globals. Local intervals begin after initialization.
    pub scope: Option<Span>,
}

pub type GlobalVarIndex = BTreeMap<String, Vec<VariableBinding>>;

#[derive(Clone, Debug)]
pub struct UiScreen {
    pub path: String,
    pub name: String,
    pub canonical_selector: String,
    pub relative_selector: String,
    pub context_params: Vec<AuthoringParamSig>,
    pub modal_props_type: Option<String>,
    pub modal_return_type: Option<String>,
    pub params: Vec<AuthoringParamSig>,
    pub roles: Vec<String>,
}

impl UiScreen {
    /// Returns `true` when this exported UI component satisfies the 0.5.0 modal contract:
    /// exactly one `@:context(...: Modal<P, R>)` context parameter and zero ordinary parameters.
    pub fn is_modal(&self) -> bool {
        self.params.is_empty()
            && self.context_params.len() == 1
            && self.modal_props_type.is_some()
            && self.modal_return_type.is_some()
    }

    /// Returns `true` when this modal component takes `Unit` props (`Modal<Unit, R>`).
    pub fn modal_props_is_unit(&self) -> bool {
        self.is_modal()
            && matches!(
                self.modal_props_type.as_deref().map(str::trim),
                Some("Unit" | "()")
            )
    }
}

/// Keyed by the fully qualified selector including the root anchor.
pub type UiScreenIndex = BTreeMap<String, UiScreen>;

pub(super) fn module_path(path: &str) -> String {
    canonical_module_name(path).unwrap_or_else(|_| path.trim_end_matches(".hks").replace('/', "."))
}

/// Resolve @ references relative to the directory of the importing script.
pub(super) fn resolve_reference(path: &str, selector: &str) -> Option<String> {
    let selector = selector.strip_prefix('@')?;
    let module = module_path(path);
    let mut parts: Vec<_> = module.split('.').collect();
    parts.pop();
    for (i, segment) in selector.split('.').enumerate() {
        match segment {
            "root" if i == 0 => parts.clear(),
            "super" => {
                parts.pop()?;
            }
            "" | "root" => return None,
            _ => parts.push(segment),
        }
    }
    Some(parts.join("."))
}

pub(super) fn module_reference(path: &str, expr: &Expr) -> Option<String> {
    fn selector(expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::ModuleRef { anchor, name } => Some(format!(
                "@{}",
                match anchor {
                    ModuleAnchor::Local => name.as_deref()?,
                    ModuleAnchor::Root => "root",
                    ModuleAnchor::Super => "super",
                }
            )),
            ExprKind::Member { object, name } => Some(format!("{}.{name}", selector(object)?)),
            _ => None,
        }
    }
    resolve_reference(path, &selector(expr)?)
}

#[derive(Default, Clone, Debug)]
pub struct FunctionIndex {
    pub declarations: Vec<AuthoringFunctionSig>,
    by_path: BTreeMap<String, BTreeMap<String, usize>>,
    exports: BTreeMap<String, usize>,
    imports: BTreeMap<String, BTreeMap<String, String>>,
}

impl FunctionIndex {
    pub(super) fn add(&mut self, doc: &DocumentFacts) {
        let mut imports = doc.module_aliases.clone();
        imports.extend(doc.destructured_imports.clone());
        self.imports.insert(doc.path.clone(), imports);
        let locals = self.by_path.entry(doc.path.clone()).or_default();
        for function in &doc.functions {
            let index = self.declarations.len();
            locals.insert(function.name.clone(), index);
            if function.exported {
                self.exports
                    .insert(format!("{}.{}", function.module_path, function.name), index);
            }
            self.declarations.push(function.clone());
        }
    }

    pub fn imports_for(&self, active_script: &str) -> Option<&BTreeMap<String, String>> {
        self.imports.get(active_script)
    }

    pub fn resolve_project_call(
        &self,
        active_script: &str,
        callee: &str,
    ) -> Option<&AuthoringFunctionSig> {
        if let Some(index) = self
            .by_path
            .get(active_script)
            .and_then(|locals| locals.get(callee))
        {
            return self.declarations.get(*index);
        }
        let target = if callee.starts_with('@') {
            resolve_reference(active_script, callee)?
        } else {
            let imports = self.imports.get(active_script)?;
            if let Some((alias, member)) = callee.split_once('.') {
                format!("{}.{member}", imports.get(alias)?)
            } else {
                imports.get(callee)?.clone()
            }
        };
        self.declarations.get(*self.exports.get(&target)?)
    }

    /// Fallback lookup for an exported `global fn` by qualified `<module>.<fn>` path or by a
    /// unique bare function name across project modules.
    pub fn resolve_global_export(&self, callee: &str) -> Option<&AuthoringFunctionSig> {
        if let Some(&idx) = self.exports.get(callee) {
            return self.declarations.get(idx);
        }
        if !callee.contains('.') && !callee.starts_with('@') {
            let mut matched: Option<&AuthoringFunctionSig> = None;
            for decl in &self.declarations {
                if decl.exported && !decl.is_ui_component && decl.name == callee {
                    if matched.is_some() {
                        return None;
                    }
                    matched = Some(decl);
                }
            }
            return matched;
        }
        None
    }

    /// Each definition appears once, even if several imports refer to it.
    pub fn callable_functions_for<'a>(
        &'a self,
        active_script: &'a str,
    ) -> impl Iterator<Item = &'a AuthoringFunctionSig> {
        self.declarations
            .iter()
            .filter(move |f| f.path == active_script || f.exported)
    }
}
