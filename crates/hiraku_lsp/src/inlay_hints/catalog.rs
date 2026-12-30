//! Unified declaration catalog indexing local AST declarations, explicit `.hks` stdlibs
//! (`core.hks`, `dialogue.hks`, `ui.hks`, `profile.hks`), cross-module project files,
//! and host `CompletionSymbol`s (including overloaded callables).

use std::collections::{BTreeMap, BTreeSet};

use hiraku_script::{
    CallParamSpec, CallShapeSignature, ConstValue, FunctionParameter, ParameterOmission, Stmt,
    TypeExpr, TypeExprKind, cst::SyntaxTree,
};

use crate::{
    builtins::fluent_constructor_builder_type,
    completion::{CompletionKind, CompletionSymbol},
    hover::extract_doc_comment,
    navigation::ProjectTreeProvider,
};

use super::types::{InferredType, PrimitiveTy, from_type_expr, parse_type_str, short_type_name};

#[derive(Clone, Debug)]
pub(super) struct ParamInfo {
    /// Declared parameter name (`None` when host symbol only supplied a bare type).
    pub name: Option<String>,
    pub ty: InferredType,
    pub ty_display: String,
}

#[derive(Clone, Debug)]
pub(super) struct CallableSig {
    pub qualified_name: String,
    pub short_name: String,
    pub type_params: Vec<String>,
    pub params: Vec<ParamInfo>,
    pub context_params: BTreeMap<String, InferredType>,
    pub context_types: Vec<InferredType>,
    pub return_type: InferredType,
    pub shape: CallShapeSignature,
    pub doc: Option<String>,
    pub has_real_param_names: bool,
}

#[derive(Clone, Debug)]
pub(super) struct StructDef {
    pub type_params: Vec<String>,
    pub fields: Vec<(String, InferredType)>,
}

#[derive(Clone, Debug)]
pub(super) struct EnumDef {
    pub type_params: Vec<String>,
    pub variants: Vec<(String, Vec<InferredType>)>,
}

#[derive(Default)]
pub(super) struct TypeCatalog {
    pub aliases: BTreeMap<String, (Vec<String>, InferredType)>,
    pub structs: BTreeMap<String, StructDef>,
    pub module_structs: BTreeMap<(String, String), StructDef>,
    pub enums: BTreeMap<String, EnumDef>,
    pub module_enums: BTreeMap<(String, String), EnumDef>,
    pub functions: BTreeMap<String, Vec<CallableSig>>,
    pub module_functions: BTreeMap<(String, String), Vec<CallableSig>>,
    pub methods: BTreeMap<(String, String), Vec<CallableSig>>,
    /// `(Owner, prop)` -> `(is_instance, ty)`
    pub properties: BTreeMap<(String, String), (bool, InferredType)>,
    pub globals: BTreeMap<String, InferredType>,
    pub module_globals: BTreeMap<(String, String), InferredType>,
    /// `(LhsHead, ProtocolName, Option<RhsHead>)` -> `Output`
    pub operator_outputs: BTreeMap<(String, String, Option<String>), InferredType>,
    /// Types accessible unqualified in the current document.
    pub in_scope_types: BTreeSet<String>,
    /// Known namespace/module prefixes (e.g. `"scene"`, `"stage"`, `"profile"`, `"ui"`).
    pub namespaces: BTreeSet<String>,
}

pub(super) fn is_synthetic_param_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "_" {
        return true;
    }
    if let Some(rest) = trimmed.strip_prefix('_')
        && !rest.is_empty()
        && rest.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    for prefix in ["arg", "param"] {
        if let Some(rest) = trimmed.strip_prefix(prefix)
            && !rest.is_empty()
            && rest.chars().all(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

fn type_accepts_trailing_callable(ty: &InferredType) -> bool {
    match ty {
        InferredType::Function { .. } | InferredType::Any | InferredType::Unknown => true,
        InferredType::Named { name, .. } => matches!(name.as_str(), "Function" | "Fn"),
        InferredType::Optional(inner) => type_accepts_trailing_callable(inner),
        InferredType::Union(arms) => arms.iter().any(type_accepts_trailing_callable),
        _ => false,
    }
}

impl TypeCatalog {
    pub(super) fn build(
        current_tree: &SyntaxTree,
        current_uri: &str,
        merged_symbols: &[CompletionSymbol],
        provider: Option<&dyn ProjectTreeProvider>,
        referenced_modules: &BTreeSet<String>,
        imported_members: &BTreeMap<String, String>,
    ) -> Self {
        let mut cat = Self::default();

        // 1. Seed explicit `.hks` built-in libraries (`core.hks`, `dialogue.hks`, `ui.hks`, `profile.hks`).
        //    Skip synthesized virtual files (`"//! Read-only virtual declaration file"`) because
        //    `builtins.rs` invents fallback parameter names for nameless `host_symbols`, whereas
        //    step 4 parses `merged_symbols` directly (preserving ALL overloads and exact labels!).
        if let Some(p) = provider {
            let paths = p.builtin_paths();
            for bp in &paths {
                if let Some((cmod, btree)) = p.builtin_tree(bp) {
                    if btree
                        .source
                        .contains("//! Read-only virtual declaration file (`builtin://")
                    {
                        if let Some(ns) = cmod {
                            cat.namespaces.insert(ns.to_string());
                        }
                        continue;
                    }
                    cat.collect_type_aliases_and_nominals(btree, cmod, cmod.is_none());
                }
            }
            for bp in &paths {
                if let Some((cmod, btree)) = p.builtin_tree(bp)
                    && !btree
                        .source
                        .contains("//! Read-only virtual declaration file (`builtin://")
                {
                    cat.collect_callables_and_globals(btree, cmod, false);
                }
            }
        } else {
            let core_tree = SyntaxTree::parse(hiraku_script::CORE_STDLIB_SOURCE);
            cat.collect_type_aliases_and_nominals(&core_tree, None, true);
            cat.collect_callables_and_globals(&core_tree, None, false);
            let testing_tree = SyntaxTree::parse(hiraku_script::TESTING_STDLIB_SOURCE);
            cat.collect_callables_and_globals(&testing_tree, Some("std.testing"), false);
        }

        // 2. Index referenced cross-module project files (for full AST structs, enums, defaults, `extend`s).
        if let Some(p) = provider {
            let mut loaded_paths: BTreeSet<String> = BTreeSet::new();
            for mod_name in referenced_modules {
                if let Some(mod_path) = p.resolve_module_path(mod_name)
                    && mod_path != current_uri
                    && loaded_paths.insert(mod_path.clone())
                {
                    cat.index_project_module(p, &mod_path, Some(mod_name.as_str()));
                }
            }
            // Also scan project files that contain `extend ` or `global struct ` / `global enum `
            // so cross-file extension methods & return types resolve even when called on a value!
            for path in p.all_project_paths() {
                if path == current_uri || loaded_paths.contains(&path) {
                    continue;
                }
                if let Some((cmod, src)) = p.module_source(&path)
                    && (src.contains("extend ")
                        || src.contains("global struct ")
                        || src.contains("global enum ")
                        || src.contains("global fn "))
                {
                    loaded_paths.insert(path.clone());
                    cat.index_project_module(p, &path, cmod);
                }
            }
        }

        // 3. Index current document AST (overrides same-name prelude items in local scope).
        cat.collect_type_aliases_and_nominals(current_tree, None, true);
        cat.collect_callables_and_globals(current_tree, None, true);

        // Mark destructured imported types `let .{ MyType } = @mod` as accessible in scope!
        for (member, target_mod) in imported_members {
            if let Some(sd) = cat.module_structs.get(&(target_mod.clone(), member.clone())).cloned()
            {
                cat.structs.entry(member.clone()).or_insert(sd);
                cat.in_scope_types.insert(member.clone());
            }
            if let Some(ed) = cat.module_enums.get(&(target_mod.clone(), member.clone())).cloned() {
                cat.enums.entry(member.clone()).or_insert(ed);
                cat.in_scope_types.insert(member.clone());
            }
        }

        // 4. Index `merged_symbols` (`host_symbols` + `module_exports`), preserving overloads!
        for sym in merged_symbols {
            cat.insert_completion_symbol(sym);
        }

        cat
    }

    fn index_project_module(
        &mut self,
        provider: &dyn ProjectTreeProvider,
        path: &str,
        fallback_mod: Option<&str>,
    ) {
        if let Some((cmod, tree)) = provider.open_tree(path) {
            let eff_mod = cmod.or(fallback_mod);
            if let Some(m) = eff_mod {
                self.namespaces.insert(m.to_string());
            }
            self.collect_type_aliases_and_nominals(tree, eff_mod, false);
            self.collect_callables_and_globals(tree, eff_mod, false);
            return;
        }
        if let Some((cmod, src)) = provider.module_source(path) {
            let eff_mod = cmod.or(fallback_mod);
            if let Some(m) = eff_mod {
                self.namespaces.insert(m.to_string());
            }
            let parsed = SyntaxTree::parse(src);
            self.collect_type_aliases_and_nominals(&parsed, eff_mod, false);
            self.collect_callables_and_globals(&parsed, eff_mod, false);
        }
    }

    fn collect_type_aliases_and_nominals(
        &mut self,
        tree: &SyntaxTree,
        module: Option<&str>,
        in_current_or_global: bool,
    ) {
        let Some(ast) = &tree.ast else {
            return;
        };
        if let Some(m) = module {
            self.namespaces.insert(m.to_string());
        }
        // Pass 1a: Type aliases
        for stmt in &ast.statements {
            if let Stmt::TypeAlias {
                exported,
                name,
                type_parameters,
                ty,
                ..
            } = stmt
            {
                if module.is_some() && !*exported && !in_current_or_global {
                    continue;
                }
                let resolved = from_type_expr(ty, None, &self.aliases, 0);
                if in_current_or_global {
                    self.aliases
                        .insert(name.clone(), (type_parameters.clone(), resolved));
                    self.in_scope_types.insert(name.clone());
                }
            }
        }
        // Pass 1b: Structs and Enums
        for stmt in &ast.statements {
            match stmt {
                Stmt::Struct {
                    exported,
                    name,
                    type_parameters,
                    ty,
                    ..
                } => {
                    if module.is_some() && !*exported && !in_current_or_global {
                        continue;
                    }
                    let mut fields = Vec::new();
                    if let TypeExprKind::Record(rec_fields) = &ty.kind {
                        let self_ty = InferredType::named(
                            name.clone(),
                            type_parameters
                                .iter()
                                .map(|tp| InferredType::named(tp.clone(), Vec::new()))
                                .collect(),
                        );
                        for f in rec_fields {
                            let fty = from_type_expr(&f.ty, Some(&self_ty), &self.aliases, 0);
                            fields.push((f.name.clone(), fty));
                        }
                    }
                    let def = StructDef {
                        type_params: type_parameters.clone(),
                        fields,
                    };
                    if let Some(m) = module {
                        self.module_structs
                            .insert((m.to_string(), name.clone()), def.clone());
                        // Also allow lookup by short type name when returned from `@mod.fn()`!
                        self.structs.entry(name.clone()).or_insert(def);
                    } else {
                        self.structs.insert(name.clone(), def);
                        self.in_scope_types.insert(name.clone());
                    }
                }
                Stmt::Enum {
                    exported,
                    name,
                    type_parameters,
                    variants,
                    ..
                } => {
                    if module.is_some() && !*exported && !in_current_or_global {
                        continue;
                    }
                    let self_ty = InferredType::named(
                        name.clone(),
                        type_parameters
                            .iter()
                            .map(|tp| InferredType::named(tp.clone(), Vec::new()))
                            .collect(),
                    );
                    let mut vdefs = Vec::new();
                    for v in variants {
                        let payload: Vec<InferredType> = v
                            .fields
                            .iter()
                            .map(|ft| from_type_expr(ft, Some(&self_ty), &self.aliases, 0))
                            .collect();
                        vdefs.push((v.name.clone(), payload));
                    }
                    let def = EnumDef {
                        type_params: type_parameters.clone(),
                        variants: vdefs,
                    };
                    if let Some(m) = module {
                        self.module_enums
                            .insert((m.to_string(), name.clone()), def.clone());
                        self.enums.entry(name.clone()).or_insert(def);
                    } else {
                        self.enums.insert(name.clone(), def);
                        self.in_scope_types.insert(name.clone());
                    }
                }
                Stmt::Protocol { name, .. } if in_current_or_global => {
                    self.in_scope_types.insert(name.clone());
                }
                _ => {}
            }
        }
    }

    fn collect_callables_and_globals(
        &mut self,
        tree: &SyntaxTree,
        module: Option<&str>,
        is_current_doc: bool,
    ) {
        let Some(ast) = &tree.ast else {
            return;
        };
        let source = tree.source.as_ref();

        for stmt in &ast.statements {
            match stmt {
                Stmt::Function {
                    exported,
                    name,
                    type_parameters,
                    context_parameters,
                    parameters,
                    return_type,
                    span,
                    ..
                } => {
                    if module.is_some() && !*exported && !is_current_doc {
                        continue;
                    }
                    let doc = extract_doc_comment(source, &tree.tokens, span.start);
                    let qname = module
                        .map_or_else(|| name.clone(), |m| format!("{m}.{name}"));
                    let sig = self.build_ast_callable_sig(
                        qname,
                        name.clone(),
                        type_parameters,
                        context_parameters,
                        parameters,
                        return_type.as_ref(),
                        None,
                        doc,
                    );
                    if let Some(m) = module {
                        push_callable(
                            self.module_functions
                                .entry((m.to_string(), name.clone()))
                                .or_default(),
                            sig,
                            is_current_doc,
                        );
                    } else {
                        push_callable(
                            self.functions.entry(name.clone()).or_default(),
                            sig,
                            is_current_doc,
                        );
                    }
                }
                Stmt::Global {
                    name,
                    type_annotation,
                    ..
                } => {
                    if let Some(ty_ast) = type_annotation {
                        let ty = from_type_expr(ty_ast, None, &self.aliases, 0);
                        if let Some(m) = module {
                            self.module_globals
                                .insert((m.to_string(), name.clone()), ty);
                        } else {
                            self.globals.insert(name.clone(), ty);
                        }
                    }
                }
                Stmt::Extend {
                    target,
                    protocol,
                    methods,
                    ..
                } => {
                    let Some(target_head) = type_expr_head(target) else {
                        continue;
                    };
                    let self_ty = from_type_expr(target, None, &self.aliases, 0);

                    // Check operator protocol output `extend Lhs: Add<Rhs> { type Output = Out }`.
                    let mut assoc_output: Option<InferredType> = None;
                    for member in methods {
                        if let Stmt::TypeAlias {
                            name: alias_name,
                            ty,
                            ..
                        } = member
                            && alias_name == "Output"
                        {
                            assoc_output =
                                Some(from_type_expr(ty, Some(&self_ty), &self.aliases, 0));
                        }
                    }
                    if let (Some(proto), Some(out_ty)) = (protocol, &assoc_output) {
                        let (proto_name, rhs_head) = match &proto.kind {
                            TypeExprKind::Named(pn) => (Some(pn.clone()), None),
                            TypeExprKind::Applied {
                                name: pn,
                                arguments,
                            } => (
                                Some(pn.clone()),
                                arguments.first().and_then(type_expr_head),
                            ),
                            _ => (None, None),
                        };
                        if let Some(pn) = proto_name {
                            self.operator_outputs
                                .insert((target_head.clone(), pn, rhs_head), out_ty.clone());
                        }
                    }

                    for member in methods {
                        match member {
                            Stmt::Function {
                                exported,
                                name,
                                type_parameters,
                                context_parameters,
                                parameters,
                                return_type,
                                span,
                                ..
                            } => {
                                if module.is_some() && !*exported && !is_current_doc {
                                    continue;
                                }
                                let doc = extract_doc_comment(source, &tree.tokens, span.start);
                                let qname = format!("{target_head}.{name}");
                                let mut sig = self.build_ast_callable_sig(
                                    qname,
                                    name.clone(),
                                    type_parameters,
                                    context_parameters,
                                    parameters,
                                    return_type.as_ref(),
                                    Some(&self_ty),
                                    doc,
                                );
                                // Resolve `-> Self.Output` when `assoc_output` is present!
                                if matches!(sig.return_type, InferredType::Unknown)
                                    && let Some(ret_ast) = return_type
                                    && matches!(
                                        &ret_ast.kind,
                                        TypeExprKind::Member { name: m, .. } if m == "Output"
                                    )
                                    && let Some(out_ty) = &assoc_output
                                {
                                    sig.return_type = out_ty.clone();
                                }
                                push_callable(
                                    self.methods
                                        .entry((target_head.clone(), name.clone()))
                                        .or_default(),
                                    sig,
                                    is_current_doc,
                                );
                            }
                            Stmt::Property {
                                name,
                                ty,
                                instance,
                                ..
                            } => {
                                let pty = from_type_expr(ty, Some(&self_ty), &self.aliases, 0);
                                self.properties
                                    .insert((target_head.clone(), name.clone()), (*instance, pty));
                            }
                            Stmt::Let {
                                name,
                                type_annotation: Some(ty),
                                ..
                            } => {
                                let cty = from_type_expr(ty, Some(&self_ty), &self.aliases, 0);
                                self.properties
                                    .insert((target_head.clone(), name.clone()), (false, cty));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_ast_callable_sig(
        &self,
        qualified_name: String,
        short_name: String,
        type_parameters: &[String],
        context_parameters: &[FunctionParameter],
        parameters: &[FunctionParameter],
        return_type: Option<&TypeExpr>,
        self_type: Option<&InferredType>,
        doc: Option<String>,
    ) -> CallableSig {
        let mut params = Vec::new();
        let mut shape_params = Vec::new();
        let mut has_real_param_names = false;
        let mut context_params = BTreeMap::new();
        let mut context_types = Vec::with_capacity(context_parameters.len());

        for cp in context_parameters {
            let pty = cp
                .ty
                .as_ref()
                .map_or(InferredType::Any, |t| from_type_expr(t, self_type, &self.aliases, 0));
            context_types.push(pty.clone());
            context_params.insert(cp.name.clone(), pty);
        }

        for p in parameters {
            if p.name == "self" {
                continue;
            }
            let pty = p
                .ty
                .as_ref()
                .map_or(InferredType::Any, |t| from_type_expr(t, self_type, &self.aliases, 0));
            let ty_display = pty.display();
            let has_default = p.default.is_some();
            let is_opt = matches!(pty, InferredType::Optional(_));
            let omission = if has_default {
                ParameterOmission::DefaultConst(ConstValue::Unit)
            } else if is_opt {
                ParameterOmission::ImplicitNone
            } else {
                ParameterOmission::Required
            };
            let real_name = !is_synthetic_param_name(&p.name);
            if real_name {
                has_real_param_names = true;
            }
            shape_params.push(CallParamSpec {
                label: Some(p.name.clone()),
                omission,
                accepts_trailing_callable: type_accepts_trailing_callable(&pty),
            });
            params.push(ParamInfo {
                name: Some(p.name.clone()),
                ty: pty,
                ty_display,
            });
        }

        let ret = return_type.map_or(InferredType::Unit, |rt| {
            from_type_expr(rt, self_type, &self.aliases, 0)
        });

        CallableSig {
            qualified_name,
            short_name,
            type_params: type_parameters.to_vec(),
            params,
            context_params,
            context_types,
            return_type: ret,
            shape: CallShapeSignature {
                params: shape_params,
                is_variadic: false,
                variadic_accepts_callable: false,
                allow_labels: true,
            },
            doc,
            has_real_param_names,
        }
    }

    fn insert_completion_symbol(&mut self, sym: &CompletionSymbol) {
        let name = sym.name.trim();
        if name.is_empty()
            || name.starts_with("__")
            || name.starts_with("intrinsics")
            || name.ends_with(".__module__")
        {
            if let Some(mod_name) = name.strip_suffix(".__module__") {
                self.namespaces.insert(mod_name.to_string());
            }
            return;
        }

        match sym.kind {
            CompletionKind::Module => {
                self.namespaces.insert(name.to_string());
            }
            CompletionKind::Type => {
                if !name.contains('.') {
                    self.in_scope_types.insert(name.to_string());
                }
            }
            CompletionKind::Variable | CompletionKind::Field => {
                let Some((_, rhs)) = sym.detail.split_once(':') else {
                    return;
                };
                let rhs_clean = rhs.split('=').next().unwrap_or(rhs).trim();
                let ty = parse_type_str(rhs_clean, &self.aliases);
                if matches!(ty, InferredType::Unknown) {
                    return;
                }
                if let Some((prefix, member)) = name.rsplit_once('.') {
                    if prefix.chars().next().is_some_and(char::is_uppercase) && !prefix.contains('.')
                    {
                        self.properties
                            .entry((prefix.to_string(), member.to_string()))
                            .or_insert((true, ty));
                    } else {
                        self.namespaces.insert(prefix.to_string());
                        self.module_globals
                            .entry((prefix.to_string(), member.to_string()))
                            .or_insert(ty);
                    }
                } else {
                    self.globals.entry(name.to_string()).or_insert(ty);
                }
            }
            CompletionKind::Function => {
                let Some(sig) = parse_callable_from_detail(
                    name,
                    &sym.detail,
                    sym.documentation.clone(),
                    &self.aliases,
                ) else {
                    return;
                };
                if let Some((prefix, member)) = name.rsplit_once('.') {
                    let is_upper = prefix.chars().next().is_some_and(char::is_uppercase)
                        && !prefix.contains('.');
                    if is_upper {
                        self.in_scope_types.insert(prefix.to_string());
                        push_callable(
                            self.methods
                                .entry((prefix.to_string(), member.to_string()))
                                .or_default(),
                            sig,
                            false,
                        );
                    } else if let Some(builder_ty) = fluent_constructor_builder_type(prefix) {
                        self.in_scope_types.insert(builder_ty.to_string());
                        push_callable(
                            self.methods
                                .entry((builder_ty.to_string(), member.to_string()))
                                .or_default(),
                            sig,
                            false,
                        );
                    } else {
                        self.namespaces.insert(prefix.to_string());
                        push_callable(
                            self.module_functions
                                .entry((prefix.to_string(), member.to_string()))
                                .or_default(),
                            sig,
                            false,
                        );
                    }
                } else {
                    push_callable(
                        self.functions.entry(name.to_string()).or_default(),
                        sig,
                        false,
                    );
                }
            }
            CompletionKind::Keyword => {}
        }
    }

    /// Resolves candidate overloads for an unqualified call `name(...)`.
    pub(super) fn lookup_unqualified_callables(
        &self,
        name: &str,
        imported_members: &BTreeMap<String, String>,
        implicit_receiver: Option<&InferredType>,
    ) -> Vec<CallableSig> {
        // 0. Implicit receiver method inside trailing DSL block (`choice { option(...) }`).
        if let Some(recv) = implicit_receiver
            && let Some(head) = recv.head_name(false)
        {
            let methods = self.lookup_type_methods(head, name);
            if !methods.is_empty() {
                return methods;
            }
        }
        // 1. Imported member `let .{ foo } = @mod` (unless shadowed by local fn in `functions`).
        if let Some(cands) = self.functions.get(name)
            && !cands.is_empty()
        {
            return cands.clone();
        }
        if let Some(target_mod) = imported_members.get(name)
            && let Some(cands) = self
                .module_functions
                .get(&(target_mod.clone(), name.to_string()))
        {
            return cands.clone();
        }
        // 2. Built-in `await(x)` / fluent constructor fallback when running without host symbols.
        if let Some(builder) = fluent_constructor_builder_type(name) {
            return vec![synthetic_single_arg_ctor(name, builder)];
        }
        Vec::new()
    }

    /// Resolves candidate overloads for a module-qualified call `@mod.fn(...)` or `ns.fn(...)`.
    pub(super) fn lookup_module_callables(
        &self,
        module_name: &str,
        fn_name: &str,
    ) -> Vec<CallableSig> {
        if let Some(cands) = self
            .module_functions
            .get(&(module_name.to_string(), fn_name.to_string()))
        {
            return cands.clone();
        }
        if let Some(stripped) = module_name.strip_prefix("scripts.") {
            if let Some(cands) = self
                .module_functions
                .get(&(stripped.to_string(), fn_name.to_string()))
            {
                return cands.clone();
            }
        } else {
            let prefixed = format!("scripts.{module_name}");
            if let Some(cands) = self.module_functions.get(&(prefixed, fn_name.to_string())) {
                return cands.clone();
            }
        }
        Vec::new()
    }

    /// Resolves candidate overloads for an instance or static type method `Owner.method(...)`.
    pub(super) fn lookup_type_methods(&self, owner: &str, method: &str) -> Vec<CallableSig> {
        let short_owner = short_type_name(owner);
        let direct = self
            .methods
            .get(&(short_owner.to_string(), method.to_string()))
            .cloned()
            .unwrap_or_default();

        // Fluent `ActorBuilder` forwarding enrichment: `dialogue.hks` defines all rich parameter
        // labels and docs on `extend Actor` (`tint(red, green, blue, alpha)`, `colorGrade(...)`,
        // `oscillate(...)`, `dissolve(...)`, etc.) which forward to native `ActorBuilder`.
        // If `ActorBuilder.<method>` is missing or only has unlabeled native types, enrich from `Actor`!
        if short_owner == "ActorBuilder"
            && (direct.is_empty() || !direct.iter().any(|c| c.has_real_param_names))
            && let Some(actor_methods) = self.methods.get(&("Actor".to_string(), method.to_string()))
        {
            return actor_methods.clone();
        }

        if !direct.is_empty() {
            return direct;
        }

        // Built-in generic & engine handle intrinsic methods.
        builtin_intrinsic_methods(short_owner, method)
    }
}

fn type_expr_head(ty: &TypeExpr) -> Option<String> {
    match &ty.kind {
        TypeExprKind::Named(n) | TypeExprKind::Applied { name: n, .. } => Some(n.clone()),
        TypeExprKind::List(_) => Some("List".into()),
        TypeExprKind::Nullable(_) => Some("Optional".into()),
        _ => None,
    }
}

fn push_callable(bucket: &mut Vec<CallableSig>, candidate: CallableSig, override_same_shape: bool) {
    for existing in bucket.iter_mut() {
        let same_arity_and_types = existing.params.len() == candidate.params.len()
            && existing.shape.is_variadic == candidate.shape.is_variadic
            && existing
                .params
                .iter()
                .zip(&candidate.params)
                .all(|(a, b)| a.ty == b.ty);
        if same_arity_and_types {
            if override_same_shape
                || (!existing.has_real_param_names && candidate.has_real_param_names)
            {
                *existing = candidate;
            } else if existing.doc.is_none() && candidate.doc.is_some() {
                existing.doc = candidate.doc;
            }
            return;
        }
    }
    bucket.push(candidate);
}

fn parse_callable_from_detail(
    symbol_name: &str,
    detail: &str,
    doc: Option<String>,
    aliases: &BTreeMap<String, (Vec<String>, InferredType)>,
) -> Option<CallableSig> {
    let trimmed = detail.trim();
    let open_paren = trimmed.find('(')?;
    let close_paren = find_matching_paren(trimmed, open_paren)?;

    let header_before_paren = &trimmed[..open_paren];
    let type_params = parse_header_type_params(header_before_paren);

    let raw_params = trimmed[open_paren + 1..close_paren].trim();
    let after_paren = trimmed[close_paren + 1..].trim();
    let return_type = after_paren
        .strip_prefix("->")
        .map_or(InferredType::Unit, |ret_str| parse_type_str(ret_str.trim(), aliases));

    let mut params = Vec::new();
    let mut shape_params = Vec::new();
    let mut is_variadic = false;
    let mut variadic_accepts_callable = false;
    let mut has_real_param_names = false;

    for (idx, part) in split_top_level_commas(raw_params).into_iter().enumerate() {
        let cleaned = strip_leading_attributes(part).trim();
        if cleaned.is_empty() {
            continue;
        }
        if idx == 0 && (cleaned == "self" || cleaned.starts_with("self:")) {
            continue;
        }
        if cleaned == "..." {
            is_variadic = true;
            variadic_accepts_callable = true;
            continue;
        }
        if let Some(var_rest) = cleaned.strip_prefix("...") {
            is_variadic = true;
            let vty = parse_type_str(strip_default(var_rest).0, aliases);
            variadic_accepts_callable = type_accepts_trailing_callable(&vty);
            continue;
        }

        let (param_name, raw_ty_and_def) = match split_param_label_and_type(cleaned) {
            Some((n, rest)) => (Some(n.to_string()), rest),
            None => (None, cleaned),
        };
        if let Some(var_rest) = raw_ty_and_def.strip_prefix("...") {
            is_variadic = true;
            let vty = parse_type_str(strip_default(var_rest).0, aliases);
            variadic_accepts_callable = type_accepts_trailing_callable(&vty);
            continue;
        }

        let (ty_str, has_default) = strip_default(raw_ty_and_def);
        let pty = parse_type_str(ty_str, aliases);
        let ty_display = pty.display();
        let is_opt = matches!(pty, InferredType::Optional(_));
        let omission = if has_default {
            ParameterOmission::DefaultConst(ConstValue::Unit)
        } else if is_opt {
            ParameterOmission::ImplicitNone
        } else {
            ParameterOmission::Required
        };

        if let Some(ref pn) = param_name
            && !is_synthetic_param_name(pn)
        {
            has_real_param_names = true;
        }

        shape_params.push(CallParamSpec {
            label: param_name.clone(),
            omission,
            accepts_trailing_callable: type_accepts_trailing_callable(&pty),
        });
        params.push(ParamInfo {
            name: param_name,
            ty: pty,
            ty_display,
        });
    }

    let short_name = symbol_name.rsplit('.').next().unwrap_or(symbol_name).to_string();
    Some(CallableSig {
        qualified_name: symbol_name.to_string(),
        short_name,
        type_params,
        params,
        context_params: BTreeMap::new(),
        context_types: Vec::new(),
        return_type,
        shape: CallShapeSignature {
            params: shape_params,
            is_variadic,
            variadic_accepts_callable,
            allow_labels: true,
        },
        doc,
        has_real_param_names,
    })
}

fn parse_header_type_params(header: &str) -> Vec<String> {
    let Some(lt) = header.find('<') else {
        return Vec::new();
    };
    let Some(gt) = header.rfind('>') else {
        return Vec::new();
    };
    if gt <= lt {
        return Vec::new();
    }
    split_top_level_commas(&header[lt + 1..gt])
        .into_iter()
        .filter_map(|part| {
            let name = part.split(':').next()?.trim();
            (!name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_'))
            .then(|| name.to_string())
        })
        .collect()
}

fn split_param_label_and_type(s: &str) -> Option<(&str, &str)> {
    // Only split on a top-level `:` where the left-hand side is a simple identifier!
    // (Never split `(A: Int) -> B` or record types.)
    let colon = s.find(':')?;
    let lhs = s[..colon].trim();
    let rhs = s[colon + 1..].trim();
    if !lhs.is_empty()
        && !rhs.is_empty()
        && lhs
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        Some((lhs, rhs))
    } else {
        None
    }
}

fn strip_leading_attributes(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        let Some(after_at) = s.strip_prefix("@:") else {
            return s;
        };
        let ident_len = after_at
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after_at.len());
        if ident_len == 0 {
            return s;
        }
        let rest = &after_at[ident_len..];
        if rest.starts_with('(')
            && let Some(close) = find_matching_paren(rest, 0)
        {
            s = &rest[close + 1..];
            continue;
        }
        s = rest;
    }
}

fn strip_default(raw: &str) -> (&str, bool) {
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    let bytes = raw.as_bytes();
    for (idx, ch) in raw.char_indices() {
        match ch {
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            '<' => angle += 1,
            '>' => {
                if idx > 0 && bytes[idx - 1] == b'-' {
                    continue;
                }
                angle = angle.saturating_sub(1);
            }
            '=' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                let prev = idx.checked_sub(1).map(|p| bytes[p]);
                let next = bytes.get(idx + 1).copied();
                if matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) || next == Some(b'=') {
                    continue;
                }
                return (raw[..idx].trim(), true);
            }
            _ => {}
        }
    }
    (raw.trim(), false)
}

fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (rel, ch) in s[open_idx..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(open_idx + rel);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    let bytes = s.as_bytes();
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            '<' => angle += 1,
            '>' => {
                if idx > 0 && bytes[idx - 1] == b'-' {
                    continue;
                }
                angle = angle.saturating_sub(1);
            }
            ',' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                out.push(&s[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn synthetic_single_arg_ctor(name: &str, return_type_name: &str) -> CallableSig {
    let pty = if matches!(name, "delay" | "wait") {
        InferredType::Primitive(PrimitiveTy::Duration)
    } else {
        InferredType::Primitive(PrimitiveTy::String)
    };
    let ty_display = pty.display();
    CallableSig {
        qualified_name: name.to_string(),
        short_name: name.to_string(),
        type_params: Vec::new(),
        params: vec![ParamInfo {
            name: None,
            ty: pty,
            ty_display,
        }],
        context_params: BTreeMap::new(),
        context_types: Vec::new(),
        return_type: InferredType::named(return_type_name, Vec::new()),
        shape: CallShapeSignature {
            params: vec![CallParamSpec {
                label: None,
                omission: ParameterOmission::Required,
                accepts_trailing_callable: false,
            }],
            is_variadic: false,
            variadic_accepts_callable: false,
            allow_labels: true,
        },
        doc: None,
        has_real_param_names: false,
    }
}

fn make_intrinsic_sig(
    owner: &str,
    method: &str,
    type_params: Vec<&str>,
    params: Vec<(&str, InferredType)>,
    ret: InferredType,
) -> CallableSig {
    let mut p_infos = Vec::with_capacity(params.len());
    let mut s_params = Vec::with_capacity(params.len());
    for (pname, pty) in params {
        let ty_display = pty.display();
        s_params.push(CallParamSpec {
            label: Some(pname.to_string()),
            omission: if matches!(pty, InferredType::Optional(_)) {
                ParameterOmission::ImplicitNone
            } else {
                ParameterOmission::Required
            },
            accepts_trailing_callable: type_accepts_trailing_callable(&pty),
        });
        p_infos.push(ParamInfo {
            name: Some(pname.to_string()),
            ty: pty,
            ty_display,
        });
    }
    let has_real = !p_infos.is_empty();
    CallableSig {
        qualified_name: format!("{owner}.{method}"),
        short_name: method.to_string(),
        type_params: type_params.into_iter().map(str::to_string).collect(),
        params: p_infos,
        context_params: BTreeMap::new(),
        context_types: Vec::new(),
        return_type: ret,
        shape: CallShapeSignature {
            params: s_params,
            is_variadic: false,
            variadic_accepts_callable: false,
            allow_labels: true,
        },
        doc: None,
        has_real_param_names: has_real,
    }
}

fn builtin_intrinsic_methods(owner: &str, method: &str) -> Vec<CallableSig> {
    let t_param = || InferredType::named("T", Vec::new());
    let u_param = || InferredType::named("U", Vec::new());
    let k_param = || InferredType::named("K", Vec::new());
    let v_param = || InferredType::named("V", Vec::new());

    match (owner, method) {
        ("StageLoadBuilder" | "StageLoadOperation", "await") => vec![make_intrinsic_sig(
            owner,
            "await",
            vec![],
            vec![],
            InferredType::named("Stage", Vec::new()),
        )],
        ("StageLoadBuilder", "commit") => vec![make_intrinsic_sig(
            owner,
            "commit",
            vec![],
            vec![],
            InferredType::named("StageLoadOperation", Vec::new()),
        )],
        ("Task", "await") => vec![make_intrinsic_sig(
            "Task",
            "await",
            vec!["T"],
            vec![],
            t_param(),
        )],
        ("List", "len" | "length" | "count") => vec![make_intrinsic_sig(
            "List",
            method,
            vec!["T"],
            vec![],
            InferredType::Primitive(PrimitiveTy::Int),
        )],
        ("List", "isEmpty") => vec![make_intrinsic_sig(
            "List",
            "isEmpty",
            vec!["T"],
            vec![],
            InferredType::Primitive(PrimitiveTy::Bool),
        )],
        ("List", "get" | "at") => vec![make_intrinsic_sig(
            "List",
            method,
            vec!["T"],
            vec![("index", InferredType::Primitive(PrimitiveTy::Int))],
            t_param(),
        )],
        ("List", "first" | "last" | "pop") => vec![make_intrinsic_sig(
            "List",
            method,
            vec!["T"],
            vec![],
            InferredType::optional(t_param()),
        )],
        ("List", "push") => vec![make_intrinsic_sig(
            "List",
            "push",
            vec!["T"],
            vec![("item", t_param())],
            InferredType::Unit,
        )],
        ("List", "contains") => vec![make_intrinsic_sig(
            "List",
            "contains",
            vec!["T"],
            vec![("item", t_param())],
            InferredType::Primitive(PrimitiveTy::Bool),
        )],
        ("List", "map") => vec![make_intrinsic_sig(
            "List",
            "map",
            vec!["T", "U"],
            vec![(
                "transform",
                InferredType::Function {
                    contexts: Vec::new(),
                    receiver: None,
                    params: vec![t_param()],
                    ret: Box::new(u_param()),
                },
            )],
            InferredType::List(Box::new(u_param())),
        )],
        ("List", "filter") => vec![make_intrinsic_sig(
            "List",
            "filter",
            vec!["T"],
            vec![(
                "predicate",
                InferredType::Function {
                    contexts: Vec::new(),
                    receiver: None,
                    params: vec![t_param()],
                    ret: Box::new(InferredType::Primitive(PrimitiveTy::Bool)),
                },
            )],
            InferredType::List(Box::new(t_param())),
        )],
        ("List", "forEach" | "each") => vec![make_intrinsic_sig(
            "List",
            method,
            vec!["T"],
            vec![(
                "action",
                InferredType::Function {
                    contexts: Vec::new(),
                    receiver: None,
                    params: vec![t_param()],
                    ret: Box::new(InferredType::Unit),
                },
            )],
            InferredType::Unit,
        )],
        ("Map", "len" | "length" | "count") => vec![make_intrinsic_sig(
            "Map",
            method,
            vec!["K", "V"],
            vec![],
            InferredType::Primitive(PrimitiveTy::Int),
        )],
        ("Map", "isEmpty") => vec![make_intrinsic_sig(
            "Map",
            "isEmpty",
            vec!["K", "V"],
            vec![],
            InferredType::Primitive(PrimitiveTy::Bool),
        )],
        ("Map", "get") => vec![make_intrinsic_sig(
            "Map",
            "get",
            vec!["K", "V"],
            vec![("key", k_param())],
            InferredType::optional(v_param()),
        )],
        ("Map", "containsKey" | "contains") => vec![make_intrinsic_sig(
            "Map",
            method,
            vec!["K", "V"],
            vec![("key", k_param())],
            InferredType::Primitive(PrimitiveTy::Bool),
        )],
        ("String", "len" | "length") => vec![make_intrinsic_sig(
            "String",
            method,
            vec![],
            vec![],
            InferredType::Primitive(PrimitiveTy::Int),
        )],
        ("String", "isEmpty") => vec![make_intrinsic_sig(
            "String",
            "isEmpty",
            vec![],
            vec![],
            InferredType::Primitive(PrimitiveTy::Bool),
        )],
        ("String", "startsWith") => vec![make_intrinsic_sig(
            "String",
            "startsWith",
            vec![],
            vec![("prefix", InferredType::Primitive(PrimitiveTy::String))],
            InferredType::Primitive(PrimitiveTy::Bool),
        )],
        ("String", "endsWith") => vec![make_intrinsic_sig(
            "String",
            "endsWith",
            vec![],
            vec![("suffix", InferredType::Primitive(PrimitiveTy::String))],
            InferredType::Primitive(PrimitiveTy::Bool),
        )],
        ("String", "contains") => vec![make_intrinsic_sig(
            "String",
            "contains",
            vec![],
            vec![("needle", InferredType::Primitive(PrimitiveTy::String))],
            InferredType::Primitive(PrimitiveTy::Bool),
        )],
        ("String", "trim" | "toLowerCase" | "toUpperCase") => vec![make_intrinsic_sig(
            "String",
            method,
            vec![],
            vec![],
            InferredType::Primitive(PrimitiveTy::String),
        )],
        (_, "time") if owner.ends_with("Builder") => vec![make_intrinsic_sig(
            owner,
            "time",
            vec![],
            vec![("duration", InferredType::Primitive(PrimitiveTy::Duration))],
            InferredType::named(owner, Vec::new()),
        )],
        (_, "easing") if owner.ends_with("Builder") => vec![make_intrinsic_sig(
            owner,
            "easing",
            vec![],
            vec![("easing", InferredType::named("Easing", Vec::new()))],
            InferredType::named(owner, Vec::new()),
        )],
        _ => Vec::new(),
    }
}
