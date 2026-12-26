use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{
    Attribute, DeriveInput, Expr, FnArg, ImplItem, ImplItemFn, Item, ItemEnum, ItemImpl, ItemMod,
    Lit, Meta, Pat, ReturnType, Type,
    parse::{Parse, ParseStream},
    parse_macro_input,
    punctuated::Punctuated,
    token::Comma,
};

#[proc_macro_derive(HksHandle, attributes(hks))]
pub fn derive_hks_handle(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand_hks_handle(&input) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.into_compile_error().into(),
    }
}

// Macro_rules expression/literal fragments can arrive in invisible groups.
// Only discard grouping: calls, blocks and other expressions remain invalid strings.
fn ungroup_expr(mut expression: &Expr) -> &Expr {
    loop {
        expression = match expression {
            Expr::Group(group) => &group.expr,
            Expr::Paren(paren) => &paren.expr,
            _ => return expression,
        };
    }
}

fn string_option<'a>(expression: &'a Expr, message: &str) -> syn::Result<&'a syn::LitStr> {
    match ungroup_expr(expression) {
        Expr::Lit(expression) => match &expression.lit {
            Lit::Str(value) => Ok(value),
            _ => Err(syn::Error::new_spanned(expression, message)),
        },
        expression => Err(syn::Error::new_spanned(expression, message)),
    }
}

fn expand_hks_handle(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;
    let syn::Data::Struct(item) = &input.data else {
        return Err(syn::Error::new_spanned(
            input,
            "HksHandle requires a tuple struct",
        ));
    };
    let syn::Fields::Unnamed(fields) = &item.fields else {
        return Err(syn::Error::new_spanned(
            &item.fields,
            "HksHandle requires a tuple struct",
        ));
    };
    if fields.unnamed.len() != 1 {
        return Err(syn::Error::new_spanned(
            &item.fields,
            "HksHandle requires one u64 field",
        ));
    }
    let Type::Path(field_type) = &fields.unnamed[0].ty else {
        return Err(syn::Error::new_spanned(
            &fields.unnamed[0].ty,
            "HksHandle field must be u64",
        ));
    };
    if !field_type.path.is_ident("u64") {
        return Err(syn::Error::new_spanned(
            &fields.unnamed[0].ty,
            "HksHandle field must be u64",
        ));
    }
    let mut public_name = name.to_string();
    let mut handle_type = None::<Expr>;
    for attribute in &input.attrs {
        if !attribute.path().is_ident("hks") {
            continue;
        }
        for meta in attribute.parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)? {
            let Meta::NameValue(value) = meta else {
                return Err(syn::Error::new_spanned(meta, "invalid HksHandle option"));
            };
            if value.path.is_ident("name") {
                public_name = string_option(&value.value, "name requires a string")?.value();
            } else if value.path.is_ident("handle_type") {
                handle_type = Some(ungroup_expr(&value.value).clone());
            } else {
                return Err(syn::Error::new_spanned(
                    value.path,
                    "unknown HksHandle option",
                ));
            }
        }
    }
    let handle_type = handle_type.ok_or_else(|| {
        syn::Error::new_spanned(input, "HksHandle requires #[hks(handle_type = ...)]")
    })?;
    Ok(quote! {
        impl ::hiraku_script::native::FromHksValue for #name {
            fn from_hks_value(
                value: &::hiraku_script::Value,
            ) -> Result<Self, ::hiraku_script::native::NativeError> {
                match value {
                    ::hiraku_script::Value::Handle { type_id, id }
                        if *type_id == (#handle_type) as u32 => Ok(Self(*id)),
                    _ => Err(::hiraku_script::native::NativeError::TypeMismatch(#public_name)),
                }
            }
        }

        impl ::hiraku_script::native::IntoHksValue for #name {
            fn into_hks_value(self) -> ::hiraku_script::Value {
                ::hiraku_script::Value::Handle {
                    type_id: (#handle_type) as u32,
                    id: self.0,
                }
            }
        }

        impl ::hiraku_script::native::HksScriptType for #name {
            fn hks_script_type<C>(
                registry: &mut ::hiraku_script::native::NativeRegistry<C>,
            ) -> ::hiraku_script::ScriptType {
                ::hiraku_script::ScriptType::Named(registry.define_type(#public_name))
            }
        }
    })
}

/// Exposes marked functions with mandatory effect declarations. A module default
/// (`#[hks_module("namespace", effect = query)]`) may be overridden by
/// `#[hks(effect = pure)]`; `#[hks(replay = skip)]` opts into replay suppression.
/// `#[hks(statement_commit, receiver)]` marks a typed receiver commit after its
/// signature is registered; omit `receiver` for a single-input free function.
#[proc_macro_attribute]
pub fn hks_module(attribute: TokenStream, item: TokenStream) -> TokenStream {
    let options = parse_macro_input!(attribute as ModuleOptions);
    let mut module = parse_macro_input!(item as ItemMod);
    match expand_module(&mut module, &options) {
        Ok(registration) => {
            let (_, items) = module
                .content
                .as_mut()
                .expect("hks_module validates inline modules");
            items.push(syn::parse_quote!(#registration));
            quote!(#module).into()
        }
        Err(error) => error.into_compile_error().into(),
    }
}

#[derive(Default)]
struct ModuleOptions {
    namespace: Option<String>,
    effect: Option<syn::Ident>,
}

impl Parse for ModuleOptions {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut options = Self::default();
        if !input.is_empty() && !input.peek(syn::Ident) {
            options.namespace = Some(string_option(&input.parse::<Expr>()?, "namespace requires a string")?.value());
            if input.is_empty() {
                return Ok(options);
            }
            input.parse::<Comma>()?;
        }
        if !input.is_empty() {
            let key: syn::Ident = input.parse()?;
            if key != "effect" {
                return Err(syn::Error::new_spanned(key, "expected effect = ..."));
            }
            input.parse::<syn::Token![=]>()?;
            options.effect = Some(parse_behavior(&input.parse::<Expr>()?, false)?);
            if !input.is_empty() {
                input.parse::<Comma>()?;
            }
        }
        if !input.is_empty() {
            return Err(input.error("unexpected HKS module option"));
        }
        Ok(options)
    }
}

fn parse_behavior(value: &Expr, replay: bool) -> syn::Result<syn::Ident> {
    let Expr::Path(path) = value else {
        return Err(syn::Error::new_spanned(value, "HKS effect/replay requires an identifier"));
    };
    let Some(ident) = path.path.get_ident() else {
        return Err(syn::Error::new_spanned(value, "HKS effect/replay requires an identifier"));
    };
    let variant = match (replay, ident.to_string().as_str()) {
        (false, "pure") => "Pure",
        (false, "query") => "Query",
        (false, "effect") => "Effect",
        (false, "control") => "Control",
        (false, "event_handler") => "EventHandler",
        (true, "execute") => "Execute",
        (true, "record_result") => "RecordResult",
        (true, "skip") => "Skip",
        _ => return Err(syn::Error::new_spanned(value, if replay {
            "expected replay = execute, record_result, or skip"
        } else {
            "expected effect = pure, query, effect, control, or event_handler"
        })),
    };
    Ok(syn::Ident::new(variant, ident.span()))
}

fn declared_effect<'a>(
    options: &'a FunctionOptions,
    default: Option<&'a syn::Ident>,
    declaration: &impl quote::ToTokens,
) -> syn::Result<&'a syn::Ident> {
    options.effect.as_ref().or(default).ok_or_else(|| syn::Error::new_spanned(
        declaration,
        "missing HKS effect declaration: use #[hks(effect = ...)] or an enclosing effect default",
    ))
}

fn replay_override(options: &FunctionOptions) -> proc_macro2::TokenStream {
    options.replay.as_ref().map(|policy| quote! {
        registry.set_replay_policy(builtin, ::hiraku_script::NativeReplayPolicy::#policy)?;
    }).unwrap_or_default()
}

#[derive(Clone, Default)]
struct FluentOptions {
    group: Option<String>,
    repeatable: bool,
    order: Option<i32>,
}

#[derive(Clone)]
struct RangeOptions {
    min: f64,
    max: f64,
    step: Option<f64>,
    soft_min: Option<f64>,
    soft_max: Option<f64>,
    unit: Option<String>,
    decimals: Option<u8>,
}

#[derive(Clone)]
enum ConstLit {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
}

impl ConstLit {
    fn to_tokens(&self) -> proc_macro2::TokenStream {
        match self {
            Self::Bool(v) => quote!(::hiraku_script::ConstValue::Bool(#v)),
            Self::Int(v) => quote!(::hiraku_script::ConstValue::Int(#v)),
            Self::UInt(v) => quote!(::hiraku_script::ConstValue::UInt(#v)),
            Self::Float(v) => quote!(
                ::hiraku_script::ConstValue::Float(::hiraku_script::AuthoringFloat(#v))
            ),
            Self::String(v) => quote!(::hiraku_script::ConstValue::String(#v.to_string())),
        }
    }
}

#[derive(Clone, Default)]
struct ParamAuthoringOptions {
    external_label: Option<String>,
    display_label: Option<String>,
    doc: Option<String>,
    group: Option<String>,
    placeholder: Option<String>,
    subtype: Option<String>,
    asset_kind: Option<String>,
    role: Option<String>,
    default_value: Option<ConstLit>,
    suggested_seed: Option<ConstLit>,
    range: Option<RangeOptions>,
}

#[derive(Default)]
struct FunctionOptions {
    name: Option<String>,
    receiver: Option<String>,
    result: Option<String>,
    selector: Option<String>,
    operator: Option<String>,
    raw: bool,
    statement_commit: bool,
    effect: Option<syn::Ident>,
    replay: Option<syn::Ident>,
    display_label: Option<String>,
    category: Option<String>,
    icon: Option<String>,
    role: Option<String>,
    preview: Option<String>,
    fluent: Option<FluentOptions>,
    raw_params: Vec<String>,
}

impl FunctionOptions {
    fn has_authoring_options(&self) -> bool {
        self.display_label.is_some()
            || self.category.is_some()
            || self.icon.is_some()
            || self.role.is_some()
            || self.preview.is_some()
            || self.fluent.is_some()
            || !self.raw_params.is_empty()
    }
}

fn extract_doc_comment(attrs: &[Attribute]) -> Option<String> {
    let mut lines = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let Meta::NameValue(nv) = &attr.meta
            && let Expr::Lit(expr_lit) = ungroup_expr(&nv.value)
            && let Lit::Str(lit) = &expr_lit.lit
        {
            let value = lit.value();
            for line in value.split('\n') {
                let trimmed = line.strip_prefix(' ').unwrap_or(line).trim_end();
                lines.push(trimmed.to_string());
            }
        }
    }
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn parse_number_option(expression: &Expr, message: &str) -> syn::Result<f64> {
    let (neg, inner) = match ungroup_expr(expression) {
        Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Neg(_)) => {
            (true, ungroup_expr(&unary.expr))
        }
        other => (false, other),
    };
    let val = match inner {
        Expr::Lit(expr_lit) => match &expr_lit.lit {
            Lit::Float(lit) => lit.base10_parse::<f64>()?,
            Lit::Int(lit) => lit.base10_parse::<f64>()?,
            _ => return Err(syn::Error::new_spanned(expression, message)),
        },
        _ => return Err(syn::Error::new_spanned(expression, message)),
    };
    let signed = if neg { -val } else { val };
    if !signed.is_finite() {
        return Err(syn::Error::new_spanned(
            expression,
            "numeric metadata option must be finite",
        ));
    }
    Ok(signed)
}

fn parse_i32_option(expression: &Expr, message: &str) -> syn::Result<i32> {
    let (neg, inner) = match ungroup_expr(expression) {
        Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Neg(_)) => {
            (true, ungroup_expr(&unary.expr))
        }
        other => (false, other),
    };
    match inner {
        Expr::Lit(expr_lit) => match &expr_lit.lit {
            Lit::Int(lit) => {
                let raw = lit.base10_parse::<i64>()?;
                let signed = if neg { -raw } else { raw };
                i32::try_from(signed).map_err(|_| syn::Error::new_spanned(expression, message))
            }
            _ => Err(syn::Error::new_spanned(expression, message)),
        },
        _ => Err(syn::Error::new_spanned(expression, message)),
    }
}

fn parse_const_lit(expression: &Expr, message: &str) -> syn::Result<ConstLit> {
    match ungroup_expr(expression) {
        Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Neg(_)) => {
            match ungroup_expr(&unary.expr) {
                Expr::Lit(expr_lit) => match &expr_lit.lit {
                    Lit::Int(lit) => {
                        let raw = lit.base10_parse::<i128>()?;
                        let neg = -raw;
                        let val = i64::try_from(neg)
                            .map_err(|_| syn::Error::new_spanned(expression, message))?;
                        Ok(ConstLit::Int(val))
                    }
                    Lit::Float(lit) => {
                        let val = -lit.base10_parse::<f64>()?;
                        if !val.is_finite() {
                            return Err(syn::Error::new_spanned(expression, message));
                        }
                        Ok(ConstLit::Float(val))
                    }
                    _ => Err(syn::Error::new_spanned(expression, message)),
                },
                _ => Err(syn::Error::new_spanned(expression, message)),
            }
        }
        Expr::Lit(expr_lit) => match &expr_lit.lit {
            Lit::Bool(lit) => Ok(ConstLit::Bool(lit.value)),
            Lit::Int(lit) => match lit.base10_parse::<i64>() {
                Ok(v) => Ok(ConstLit::Int(v)),
                Err(_) => Ok(ConstLit::UInt(lit.base10_parse::<u64>()?)),
            },
            Lit::Float(lit) => {
                let val = lit.base10_parse::<f64>()?;
                if !val.is_finite() {
                    return Err(syn::Error::new_spanned(expression, message));
                }
                Ok(ConstLit::Float(val))
            }
            Lit::Str(lit) => Ok(ConstLit::String(lit.value())),
            _ => Err(syn::Error::new_spanned(expression, message)),
        },
        _ => Err(syn::Error::new_spanned(expression, message)),
    }
}

fn parse_fluent_list(list: &syn::MetaList) -> syn::Result<FluentOptions> {
    let metas = list.parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)?;
    let mut fluent = FluentOptions::default();
    for meta in metas {
        match meta {
            Meta::Path(path) if path.is_ident("repeatable") => fluent.repeatable = true,
            Meta::NameValue(nv) if nv.path.is_ident("repeatable") => {
                let Expr::Lit(expr_lit) = ungroup_expr(&nv.value) else {
                    return Err(syn::Error::new_spanned(nv.value, "repeatable requires a bool"));
                };
                let Lit::Bool(b) = &expr_lit.lit else {
                    return Err(syn::Error::new_spanned(nv.value, "repeatable requires a bool"));
                };
                fluent.repeatable = b.value;
            }
            Meta::NameValue(nv) if nv.path.is_ident("group") => {
                fluent.group =
                    Some(string_option(&nv.value, "fluent group requires a string")?.value());
            }
            Meta::NameValue(nv) if nv.path.is_ident("order") => {
                fluent.order = Some(parse_i32_option(
                    &nv.value,
                    "fluent order requires an integer",
                )?);
            }
            other => {
                return Err(syn::Error::new_spanned(
                    other,
                    "unknown fluent(...) option; expected group, repeatable, or order",
                ));
            }
        }
    }
    Ok(fluent)
}

fn parse_range_list(list: &syn::MetaList) -> syn::Result<RangeOptions> {
    let args = list.parse_args_with(Punctuated::<Expr, Comma>::parse_terminated)?;
    let mut min_opt = None::<f64>;
    let mut max_opt = None::<f64>;
    let mut step = None::<f64>;
    let mut soft_min = None::<f64>;
    let mut soft_max = None::<f64>;
    let mut unit = None::<String>;
    let mut decimals = None::<u8>;
    let mut saw_named = false;

    for (idx, expr) in args.iter().enumerate() {
        if let Expr::Assign(assign) = expr {
            saw_named = true;
            let Expr::Path(key_path) = assign.left.as_ref() else {
                return Err(syn::Error::new_spanned(&assign.left, "expected range option name"));
            };
            let Some(ident) = key_path.path.get_ident() else {
                return Err(syn::Error::new_spanned(&assign.left, "expected range option name"));
            };
            match ident.to_string().as_str() {
                "min" => min_opt = Some(parse_number_option(&assign.right, "min requires a number")?),
                "max" => max_opt = Some(parse_number_option(&assign.right, "max requires a number")?),
                "step" => step = Some(parse_number_option(&assign.right, "step requires a number")?),
                "soft_min" => {
                    soft_min = Some(parse_number_option(
                        &assign.right,
                        "soft_min requires a number",
                    )?)
                }
                "soft_max" => {
                    soft_max = Some(parse_number_option(
                        &assign.right,
                        "soft_max requires a number",
                    )?)
                }
                "unit" => {
                    unit = Some(string_option(&assign.right, "unit requires a string")?.value())
                }
                "decimals" => {
                    let raw = parse_i32_option(&assign.right, "decimals requires a u8 integer")?;
                    decimals = Some(u8::try_from(raw).map_err(|_| {
                        syn::Error::new_spanned(&assign.right, "decimals must be in 0..=255")
                    })?);
                }
                _ => {
                    return Err(syn::Error::new_spanned(
                        ident,
                        "unknown range(...) option; expected min, max, step, soft_min, soft_max, unit, or decimals",
                    ));
                }
            }
        } else {
            if saw_named {
                return Err(syn::Error::new_spanned(
                    expr,
                    "positional range bounds must precede named range options",
                ));
            }
            let val = parse_number_option(expr, "range bound requires a number")?;
            match idx {
                0 => min_opt = Some(val),
                1 => max_opt = Some(val),
                _ => {
                    return Err(syn::Error::new_spanned(
                        expr,
                        "range(...) accepts at most 2 positional bounds (min, max)",
                    ));
                }
            }
        }
    }

    let (Some(min), Some(max)) = (min_opt, max_opt) else {
        return Err(syn::Error::new_spanned(
            list,
            "range(...) requires both min and max bounds",
        ));
    };
    if min > max {
        return Err(syn::Error::new_spanned(
            list,
            "range(...) requires min <= max",
        ));
    }
    if let Some(s) = step
        && s <= 0.0
    {
        return Err(syn::Error::new_spanned(
            list,
            "range(...) requires step > 0",
        ));
    }
    if let (Some(smin), Some(smax)) = (soft_min, soft_max)
        && smin > smax
    {
        return Err(syn::Error::new_spanned(
            list,
            "range(...) requires soft_min <= soft_max",
        ));
    }
    if let Some(smin) = soft_min
        && (smin < min || smin > max)
    {
        return Err(syn::Error::new_spanned(
            list,
            "range(...) requires soft_min within [min, max]",
        ));
    }
    if let Some(smax) = soft_max
        && (smax < min || smax > max)
    {
        return Err(syn::Error::new_spanned(
            list,
            "range(...) requires soft_max within [min, max]",
        ));
    }
    Ok(RangeOptions {
        min,
        max,
        step,
        soft_min,
        soft_max,
        unit,
        decimals,
    })
}

fn take_param_authoring_options(attrs: &mut Vec<Attribute>) -> syn::Result<ParamAuthoringOptions> {
    let mut out = ParamAuthoringOptions::default();
    for attr in attrs.iter().filter(|a| a.path().is_ident("hks")) {
        let metas = attr.parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)?;
        for meta in metas {
            match meta {
                Meta::List(list) if list.path.is_ident("range") => {
                    out.range = Some(parse_range_list(&list)?);
                }
                Meta::NameValue(nv) => {
                    let Some(key) = nv.path.get_ident().map(ToString::to_string) else {
                        return Err(syn::Error::new_spanned(nv.path, "invalid HKS parameter option"));
                    };
                    match key.as_str() {
                        "default" => {
                            out.default_value = Some(parse_const_lit(
                                &nv.value,
                                "parameter default requires a constant literal",
                            )?);
                        }
                        "seed" => {
                            out.suggested_seed = Some(parse_const_lit(
                                &nv.value,
                                "parameter seed requires a constant literal",
                            )?);
                        }
                        "name" | "external_label" => {
                            out.external_label = Some(
                                string_option(&nv.value, "external_label requires a string")?
                                    .value(),
                            );
                        }
                        "label" => {
                            out.display_label =
                                Some(string_option(&nv.value, "label requires a string")?.value());
                        }
                        "doc" => {
                            out.doc =
                                Some(string_option(&nv.value, "doc requires a string")?.value());
                        }
                        "group" => {
                            out.group =
                                Some(string_option(&nv.value, "group requires a string")?.value());
                        }
                        "placeholder" => {
                            out.placeholder = Some(
                                string_option(&nv.value, "placeholder requires a string")?.value(),
                            );
                        }
                        "subtype" => {
                            out.subtype = Some(
                                string_option(&nv.value, "subtype requires a string")?.value(),
                            );
                        }
                        "asset" => {
                            out.asset_kind =
                                Some(string_option(&nv.value, "asset requires a string")?.value());
                        }
                        "role" => {
                            out.role =
                                Some(string_option(&nv.value, "role requires a string")?.value());
                        }
                        _ => {
                            return Err(syn::Error::new_spanned(
                                nv.path,
                                "unknown HKS parameter option",
                            ));
                        }
                    }
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        other,
                        "invalid HKS parameter option",
                    ));
                }
            }
        }
    }
    attrs.retain(|a| !a.path().is_ident("hks"));
    Ok(out)
}

fn is_option_type(ty: &Type) -> bool {
    let Type::Path(type_path) = ty else {
        return false;
    };
    type_path
        .path
        .segments
        .last()
        .is_some_and(|seg| {
            seg.ident == "Option"
                && matches!(seg.arguments, syn::PathArguments::AngleBracketed(_))
        })
}

fn extract_param_rust_ident(pat: &Pat, fallback_index: usize) -> String {
    match pat {
        Pat::Ident(pat_ident) => {
            let raw = pat_ident.ident.to_string();
            raw.strip_prefix("r#").unwrap_or(&raw).to_string()
        }
        _ => format!("arg_{fallback_index}"),
    }
}

fn emit_opt_string(value: &Option<String>) -> proc_macro2::TokenStream {
    match value {
        Some(v) => quote!(Some(#v.to_string())),
        None => quote!(None),
    }
}

fn emit_opt_float(value: Option<f64>) -> proc_macro2::TokenStream {
    match value {
        Some(v) => quote!(Some(::hiraku_script::AuthoringFloat(#v))),
        None => quote!(None),
    }
}

fn emit_param_authoring_meta(
    rust_ident: &str,
    is_option: bool,
    opts: &ParamAuthoringOptions,
) -> proc_macro2::TokenStream {
    let mut expr = quote!(
        ::hiraku_script::NativeParamAuthoringMeta::from_rust_ident(#rust_ident)
            .with_is_option(#is_option)
    );
    if let Some(ext) = &opts.external_label {
        expr = quote!(#expr.with_external_label(#ext));
    }
    if let Some(disp) = &opts.display_label {
        expr = quote!(#expr.with_display_label(#disp));
    }
    if let Some(def) = &opts.default_value {
        let tok = def.to_tokens();
        expr = quote!(#expr.with_default(#tok));
    }
    if let Some(seed) = &opts.suggested_seed {
        let tok = seed.to_tokens();
        expr = quote!(#expr.with_seed(#tok));
    }
    if let Some(doc) = &opts.doc {
        expr = quote!(#expr.with_doc(#doc));
    }
    if let Some(group) = &opts.group {
        expr = quote!(#expr.with_group(#group));
    }
    if let Some(ph) = &opts.placeholder {
        expr = quote!(#expr.with_placeholder(#ph));
    }
    if let Some(sub) = &opts.subtype {
        expr = quote!(#expr.with_subtype(#sub));
    }
    if let Some(asset) = &opts.asset_kind {
        expr = quote!(#expr.with_asset_kind(#asset));
    }
    if let Some(role) = &opts.role {
        expr = quote!(#expr.with_role(#role));
    }
    if let Some(range) = &opts.range {
        let min = range.min;
        let max = range.max;
        let step = emit_opt_float(range.step);
        let soft_min = emit_opt_float(range.soft_min);
        let soft_max = emit_opt_float(range.soft_max);
        let unit = emit_opt_string(&range.unit);
        let decimals = match range.decimals {
            Some(d) => quote!(Some(#d)),
            None => quote!(None),
        };
        expr = quote!(
            #expr.with_range(::hiraku_script::NativeRangeMeta {
                min: ::hiraku_script::AuthoringFloat(#min),
                max: ::hiraku_script::AuthoringFloat(#max),
                step: #step,
                soft_min: #soft_min,
                soft_max: #soft_max,
                unit: #unit,
                decimals: #decimals,
            })
        );
    }
    expr
}

fn emit_native_authoring_meta(
    doc: &Option<String>,
    options: &FunctionOptions,
    fallback_category: Option<&str>,
    param_tokens: &[proc_macro2::TokenStream],
) -> proc_macro2::TokenStream {
    let doc_tok = emit_opt_string(doc);
    let label_tok = emit_opt_string(&options.display_label);
    let cat_owned = options
        .category
        .clone()
        .or_else(|| fallback_category.map(str::to_owned));
    let cat_tok = emit_opt_string(&cat_owned);
    let icon_tok = emit_opt_string(&options.icon);
    let role_tok = emit_opt_string(&options.role);
    let preview_tok = emit_opt_string(&options.preview);
    let fluent_tok = match &options.fluent {
        Some(f) => {
            let group = emit_opt_string(&f.group);
            let repeatable = f.repeatable;
            let order = match f.order {
                Some(o) => quote!(Some(#o)),
                None => quote!(None),
            };
            quote!(Some(::hiraku_script::NativeFluentMeta {
                group: #group,
                repeatable: #repeatable,
                order: #order,
            }))
        }
        None => quote!(None),
    };
    quote!(::hiraku_script::NativeAuthoringMeta {
        doc: #doc_tok,
        display_label: #label_tok,
        category: #cat_tok,
        icon: #icon_tok,
        role: #role_tok,
        preview: #preview_tok,
        fluent: #fluent_tok,
        parameters: vec![ #( #param_tokens ),* ],
        overload_parameters: Vec::new(),
    })
}

fn expand_module(
    module: &mut ItemMod,
    module_options: &ModuleOptions,
) -> syn::Result<proc_macro2::TokenStream> {
    let Some((_, items)) = module.content.as_mut() else {
        return Err(syn::Error::new_spanned(
            module,
            "#[hks_module] requires an inline module",
        ));
    };
    let mut context_type = None::<Type>;
    let mut registrations = Vec::new();
    for item in items.iter_mut() {
        let Item::Fn(function) = item else { continue };
        let Some(attribute_index) = function
            .attrs
            .iter()
            .position(|attribute| attribute.path().is_ident("hks"))
        else {
            continue;
        };
        let attribute = function.attrs.remove(attribute_index);
        let options = parse_function_options(&attribute)?;
        let context = function_context_type(&function.sig)?;
        if let Some(expected) = &context_type {
            if quote!(#expected).to_string() != quote!(#context).to_string() {
                return Err(syn::Error::new_spanned(
                    &function.sig,
                    "all functions in an HKS module must use the same context type",
                ));
            }
        } else {
            context_type = Some(context.clone());
        }
        let effect = declared_effect(&options, module_options.effect.as_ref(), &function.sig)?;
        registrations.push(register_module_function(
            function, &options, module_options.namespace.as_deref(), effect,
        )?);
    }
    let context = context_type.ok_or_else(|| {
        syn::Error::new_spanned(module, "#[hks_module] contains no #[hks] functions")
    })?;
    Ok(quote! {
        pub(super) fn register_hks(
            registry: &mut ::hiraku_script::native::NativeRegistry<#context>,
        ) -> Result<(), ::hiraku_script::native::RegistrationError> {
            #( #registrations )*
            Ok(())
        }
    })
}

fn parse_function_options(attribute: &Attribute) -> syn::Result<FunctionOptions> {
    if matches!(attribute.meta, Meta::Path(_)) {
        return Ok(FunctionOptions::default());
    }
    let metas = attribute.parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)?;
    let mut options = FunctionOptions::default();
    for meta in metas {
        match meta {
            Meta::Path(path) if path.is_ident("raw") => options.raw = true,
            Meta::Path(path) if path.is_ident("statement_commit") => {
                if options.statement_commit {
                    return Err(syn::Error::new_spanned(path, "duplicate statement_commit option"));
                }
                options.statement_commit = true;
            }
            Meta::Path(path) if path.is_ident("receiver") => options.receiver = Some(String::new()),
            Meta::Path(path) if path.is_ident("fluent") => {
                options.fluent = Some(FluentOptions::default());
            }
            Meta::List(list) if list.path.is_ident("fluent") => {
                options.fluent = Some(parse_fluent_list(&list)?);
            }
            Meta::List(list) if list.path.is_ident("params") => {
                let exprs = list.parse_args_with(Punctuated::<Expr, Comma>::parse_terminated)?;
                for expr in exprs {
                    options
                        .raw_params
                        .push(string_option(&expr, "params(...) requires string literals")?.value());
                }
            }
            Meta::NameValue(value) => {
                let Some(key) = value.path.get_ident().map(ToString::to_string) else {
                    return Err(syn::Error::new_spanned(value.path, "invalid HKS option"));
                };
                if key == "effect" || key == "replay" {
                    let target = if key == "effect" { &mut options.effect } else { &mut options.replay };
                    if target.is_some() {
                        return Err(syn::Error::new_spanned(value, "duplicate HKS effect/replay option"));
                    }
                    *target = Some(parse_behavior(&value.value, key == "replay")?);
                    continue;
                }
                let value = string_option(&value.value, "HKS options require strings")?;
                match key.as_str() {
                    "name" => options.name = Some(value.value()),
                    "receiver" => options.receiver = Some(value.value()),
                    "result" => options.result = Some(value.value()),
                    "selector" => options.selector = Some(value.value()),
                    "operator" => options.operator = Some(value.value()),
                    "label" => options.display_label = Some(value.value()),
                    "category" | "group" => options.category = Some(value.value()),
                    "icon" => options.icon = Some(value.value()),
                    "role" => options.role = Some(value.value()),
                    "preview" => options.preview = Some(value.value()),
                    _ => return Err(syn::Error::new_spanned(value, "unknown HKS option")),
                }
            }
            meta => return Err(syn::Error::new_spanned(meta, "invalid HKS function option")),
        }
    }
    if options.operator.is_some() && options.selector.is_some() {
        return Err(syn::Error::new_spanned(
            attribute,
            "an HKS function cannot be both an operator and selector",
        ));
    }
    if options.raw && options.statement_commit {
        return Err(syn::Error::new_spanned(attribute, "statement_commit requires a typed function"));
    }
    Ok(options)
}

fn function_context_type(signature: &syn::Signature) -> syn::Result<Type> {
    let Some(FnArg::Typed(argument)) = signature.inputs.first() else {
        return Err(syn::Error::new_spanned(
            signature,
            "HKS native functions require `&mut Context` as their first parameter",
        ));
    };
    let Type::Reference(reference) = argument.ty.as_ref() else {
        return Err(syn::Error::new_spanned(
            &argument.ty,
            "expected `&mut Context`",
        ));
    };
    if reference.mutability.is_none() {
        return Err(syn::Error::new_spanned(
            &argument.ty,
            "HKS context must be mutable",
        ));
    }
    Ok(reference.elem.as_ref().clone())
}

fn register_module_function(
    function: &mut syn::ItemFn,
    options: &FunctionOptions,
    namespace: Option<&str>,
    effect: &syn::Ident,
) -> syn::Result<proc_macro2::TokenStream> {
    let doc = extract_doc_comment(&function.attrs);
    let rust_name = &function.sig.ident;
    let rust_name_string = rust_name.to_string();
    let public_name = options.name.clone().unwrap_or_else(|| {
        camel_case(
            rust_name_string
                .strip_prefix("native_")
                .unwrap_or(&rust_name_string),
        )
    });
    let effect = quote!(::hiraku_script::NativeEffect::#effect);
    let replay = replay_override(options);
    if options.raw {
        for input in &mut function.sig.inputs {
            if let FnArg::Typed(pat_type) = input {
                let _ = take_param_authoring_options(&mut pat_type.attrs)?;
            }
        }
        let registration = if let Some(operator) = &options.operator {
            quote!(registry.register_operator_raw_fn(#operator, #effect, #rust_name)?)
        } else if let Some(selector) = options.selector.as_deref().or_else(|| {
            if options.receiver.is_none() {
                namespace
            } else {
                None
            }
        }) {
            quote!(registry.register_selector_raw_fn(#selector, #public_name, #effect, #rust_name)?)
        } else {
            quote!(registry.register_raw_fn(#public_name, #effect, #rust_name)?)
        };
        let authoring = if doc.is_some() || options.has_authoring_options() {
            let raw_param_tokens = options
                .raw_params
                .iter()
                .map(|ident| {
                    emit_param_authoring_meta(ident, false, &ParamAuthoringOptions::default())
                })
                .collect::<Vec<_>>();
            let meta_expr = emit_native_authoring_meta(&doc, options, namespace, &raw_param_tokens);
            quote!(registry.set_authoring_metadata(builtin, #meta_expr)?;)
        } else {
            proc_macro2::TokenStream::new()
        };
        return Ok(quote! {
            let builtin = #registration;
            #authoring
            #replay
        });
    }

    let receiver_count = usize::from(options.receiver.is_some());
    if function.sig.inputs.len().saturating_sub(1) < receiver_count {
        return Err(syn::Error::new_spanned(
            &function.sig,
            "missing HKS receiver parameter",
        ));
    }
    if let Some(FnArg::Typed(ctx_arg)) = function.sig.inputs.first_mut() {
        let _ = take_param_authoring_options(&mut ctx_arg.attrs)?;
    }
    if receiver_count == 1
        && let Some(FnArg::Typed(recv_arg)) = function.sig.inputs.iter_mut().nth(1)
    {
        let _ = take_param_authoring_options(&mut recv_arg.attrs)?;
    }

    let mut parameters = Vec::new();
    let mut param_authoring_tokens = Vec::new();
    for (param_idx, argument) in function
        .sig
        .inputs
        .iter_mut()
        .skip(1 + receiver_count)
        .enumerate()
    {
        match argument {
            FnArg::Typed(argument) => {
                let param_opts = take_param_authoring_options(&mut argument.attrs)?;
                let rust_ident = extract_param_rust_ident(&argument.pat, param_idx);
                let is_opt = is_option_type(&argument.ty);
                parameters.push(module_script_type(&argument.ty, None)?);
                param_authoring_tokens.push(emit_param_authoring_meta(
                    &rust_ident,
                    is_opt,
                    &param_opts,
                ));
            }
            FnArg::Receiver(receiver) => {
                return Err(syn::Error::new_spanned(receiver, "self is unsupported"));
            }
        }
    }
    let receiver = if let Some(name) = &options.receiver {
        let receiver = if name.is_empty() {
            let Some(FnArg::Typed(argument)) = function.sig.inputs.iter().nth(1) else {
                unreachable!();
            };
            module_script_type(&argument.ty, None)?
        } else {
            named_script_type(name)
        };
        quote!(Some(#receiver))
    } else {
        quote!(None)
    };
    let result_type = return_ok_type(&function.sig.output)?;
    let result = module_script_type(result_type, options.result.as_deref())?;
    let registration = if let Some(operator) = &options.operator {
        quote!(registry.register_operator_fn(#operator, #effect, #rust_name)?)
    } else if let Some(selector) = options.selector.as_deref().or_else(|| {
        if options.receiver.is_none() {
            namespace
        } else {
            None
        }
    }) {
        quote!(registry.register_selector_fn(#selector, #public_name, #effect, #rust_name)?)
    } else {
        quote!(registry.register_fn(#public_name, #effect, #rust_name)?)
    };
    let commit = options.statement_commit.then(|| quote! {
        registry.set_statement_commit(builtin)?;
    });
    let meta_expr = emit_native_authoring_meta(&doc, options, namespace, &param_authoring_tokens);
    Ok(quote! {
        let builtin = #registration;
        let signature = ::hiraku_script::FunctionSignature {
            receiver: #receiver,
            parameters: vec![ #( #parameters ),* ],
            variadic: None,
            result: #result,
            auto_bounds: Vec::new(),
        };
        registry.set_signature(builtin, signature)?;
        registry.set_authoring_metadata(builtin, #meta_expr)?;
        #replay
        #commit
    })
}

fn return_ok_type(output: &ReturnType) -> syn::Result<&Type> {
    let ReturnType::Type(_, ty) = output else {
        return Err(syn::Error::new_spanned(
            output,
            "HKS functions must return Result<T, NativeError>",
        ));
    };
    let Type::Path(path) = ty.as_ref() else {
        return Err(syn::Error::new_spanned(ty, "unsupported HKS return type"));
    };
    let segment = path
        .path
        .segments
        .last()
        .expect("return path has a segment");
    if segment.ident != "Result" {
        return Err(syn::Error::new_spanned(
            ty,
            "HKS functions must return Result<T, NativeError>",
        ));
    }
    let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments else {
        return Err(syn::Error::new_spanned(
            ty,
            "Result requires type arguments",
        ));
    };
    match arguments.args.first() {
        Some(syn::GenericArgument::Type(ty)) => Ok(ty),
        _ => Err(syn::Error::new_spanned(ty, "Result requires an ok type")),
    }
}

fn module_script_type(
    ty: &Type,
    override_name: Option<&str>,
) -> syn::Result<proc_macro2::TokenStream> {
    if let Some(name) = override_name {
        return Ok(named_script_type(name));
    }
    Ok(quote!(
        <#ty as ::hiraku_script::native::HksScriptType>::hks_script_type(registry)
    ))
}

fn named_script_type(name: &str) -> proc_macro2::TokenStream {
    quote!(::hiraku_script::ScriptType::Named(registry.define_type(#name)))
}

fn camel_case(name: &str) -> String {
    let mut result = String::new();
    let mut uppercase = false;
    for character in name.chars() {
        if character == '_' {
            uppercase = true;
        } else if uppercase {
            result.extend(character.to_uppercase());
            uppercase = false;
        } else {
            result.push(character);
        }
    }
    result
}

struct NativeTypeDefinition {
    item: ItemEnum,
    implementation: ItemImpl,
}

impl Parse for NativeTypeDefinition {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let item = input.parse()?;
        let implementation = input.parse()?;
        if !input.is_empty() {
            return Err(input.error("hks_define! accepts one enum followed by one impl block"));
        }
        Ok(Self {
            item,
            implementation,
        })
    }
}

/// Exposes enum constructors, getters, and static methods. Declare a default
/// using `#[hks(effect = pure)]` on the enum or annotate every method explicitly.
#[proc_macro]
pub fn hks_define(input: TokenStream) -> TokenStream {
    let NativeTypeDefinition {
        item,
        mut implementation,
    } = parse_macro_input!(input as NativeTypeDefinition);
    match expand(item, &mut implementation) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.into_compile_error().into(),
    }
}

fn expand(mut item: ItemEnum, implementation: &mut ItemImpl) -> syn::Result<proc_macro2::TokenStream> {
    let defaults = take_effect_options(&mut item.attrs, false)?;
    if defaults.replay.is_some() {
        return Err(syn::Error::new_spanned(
            &item.ident, "declare replay overrides on individual methods, not the enum",
        ));
    }
    let type_name = &item.ident;
    let Type::Path(impl_type) = implementation.self_ty.as_ref() else {
        return Err(syn::Error::new_spanned(
            &implementation.self_ty,
            "HKS impl target must be a named type",
        ));
    };
    if impl_type.path.segments.last().map(|segment| &segment.ident) != Some(type_name) {
        return Err(syn::Error::new_spanned(
            &implementation.self_ty,
            "impl target must match the enum declared by hks_define!",
        ));
    }

    let encode_arms = item
        .variants
        .iter()
        .map(|variant| encode_variant(type_name, variant))
        .collect::<syn::Result<Vec<_>>>()?;
    let decode_arms = item
        .variants
        .iter()
        .map(|variant| decode_variant(type_name, variant))
        .collect::<syn::Result<Vec<_>>>()?;

    let mut registrations = Vec::new();
    for impl_item in &mut implementation.items {
        let ImplItem::Fn(method) = impl_item else {
            continue;
        };
        let getter = take_marker(&mut method.attrs, "getter");
        let options = take_effect_options(&mut method.attrs, true)?;
        let effect = declared_effect(&options, defaults.effect.as_ref(), &method.sig)?;
        registrations.push(register_method(
            type_name,
            method,
            getter,
            effect,
            &options,
            defaults.category.as_deref(),
        )?);
    }

    Ok(quote! {
        #item
        #implementation

        impl ::hiraku_script::native::HksNativeType for #type_name {
            const HKS_TYPE_NAME: &'static str = stringify!(#type_name);

            fn encode_hks_payload(self) -> ::hiraku_script::Value {
                match self {
                    #( #encode_arms ),*
                }
            }

            fn decode_hks_payload(
                value: &::hiraku_script::Value,
            ) -> Result<Self, ::hiraku_script::native::NativeError> {
                let ::hiraku_script::Value::Tuple(fields) = value else {
                    return Err(::hiraku_script::native::NativeError::TypeMismatch(
                        stringify!(#type_name),
                    ));
                };
                let Some(::hiraku_script::Value::Symbol(variant)) = fields.first() else {
                    return Err(::hiraku_script::native::NativeError::TypeMismatch(
                        stringify!(#type_name),
                    ));
                };
                match variant.as_str() {
                    #( #decode_arms ),*,
                    _ => Err(::hiraku_script::native::NativeError::message(format!(
                        "unknown {} variant `{variant}`",
                        stringify!(#type_name),
                    ))),
                }
            }
        }

        impl ::hiraku_script::native::FromHksValue for #type_name {
            fn from_hks_value(
                value: &::hiraku_script::Value,
            ) -> Result<Self, ::hiraku_script::native::NativeError> {
                let ::hiraku_script::Value::Typed { value, .. } = value else {
                    return Err(::hiraku_script::native::NativeError::TypeMismatch(
                        stringify!(#type_name),
                    ));
                };
                <Self as ::hiraku_script::native::HksNativeType>::decode_hks_payload(value)
            }
        }

        impl ::hiraku_script::native::HksScriptType for #type_name {
            fn hks_script_type<C>(
                registry: &mut ::hiraku_script::native::NativeRegistry<C>,
            ) -> ::hiraku_script::ScriptType {
                ::hiraku_script::ScriptType::Named(
                    registry.define_type(stringify!(#type_name)),
                )
            }
        }

        impl #type_name {
            pub fn register_hks<C: 'static>(
                registry: &mut ::hiraku_script::native::NativeRegistry<C>,
            ) -> Result<::hiraku_script::SymbolId, ::hiraku_script::native::RegistrationError> {
                let type_id = registry.define_type(stringify!(#type_name));
                #( #registrations )*
                Ok(type_id)
            }
        }
    })
}

fn take_marker(attributes: &mut Vec<Attribute>, name: &str) -> bool {
    let found = attributes
        .iter()
        .any(|attribute| attribute.path().is_ident(name));
    attributes.retain(|attribute| !attribute.path().is_ident(name));
    found
}

fn take_effect_options(
    attributes: &mut Vec<Attribute>,
    allow_method_authoring: bool,
) -> syn::Result<FunctionOptions> {
    let mut options = None;
    for attribute in attributes.iter().filter(|attribute| attribute.path().is_ident("hks")) {
        if options.is_some() {
            return Err(syn::Error::new_spanned(attribute, "duplicate #[hks] declaration"));
        }
        let parsed = parse_function_options(attribute)?;
        let has_disallowed_routing = parsed.name.is_some()
            || parsed.receiver.is_some()
            || parsed.result.is_some()
            || parsed.selector.is_some()
            || parsed.operator.is_some()
            || parsed.raw
            || parsed.statement_commit
            || !parsed.raw_params.is_empty();
        let has_disallowed_enum_meta = !allow_method_authoring
            && (parsed.display_label.is_some()
                || parsed.icon.is_some()
                || parsed.role.is_some()
                || parsed.preview.is_some()
                || parsed.fluent.is_some());
        if has_disallowed_routing || has_disallowed_enum_meta {
            return Err(syn::Error::new_spanned(attribute, "expected effect or replay option"));
        }
        options = Some(parsed);
    }
    attributes.retain(|attribute| !attribute.path().is_ident("hks"));
    Ok(options.unwrap_or_default())
}

fn register_method(
    type_name: &syn::Ident,
    method: &mut ImplItemFn,
    getter: bool,
    effect: &syn::Ident,
    options: &FunctionOptions,
    default_category: Option<&str>,
) -> syn::Result<proc_macro2::TokenStream> {
    if method.sig.receiver().is_some() {
        return Err(syn::Error::new_spanned(
            &method.sig,
            "the first hks_define! version supports static methods only",
        ));
    }
    let ReturnType::Type(_, result) = &method.sig.output else {
        return Err(syn::Error::new_spanned(
            &method.sig,
            "registered methods must return the declared HKS type",
        ));
    };
    let fallible = registered_return_is_fallible(type_name, result)?;
    let doc = extract_doc_comment(&method.attrs);

    let method_name = &method.sig.ident;
    let public_name = method_name.to_string();
    let mut parameter_types = Vec::new();
    let mut param_authoring_tokens = Vec::new();
    let mut conversions = Vec::new();
    let mut arguments = Vec::new();
    for (index, argument) in method.sig.inputs.iter_mut().enumerate() {
        let FnArg::Typed(argument) = argument else {
            unreachable!();
        };
        let param_opts = take_param_authoring_options(&mut argument.attrs)?;
        let Pat::Ident(pattern) = argument.pat.as_ref() else {
            return Err(syn::Error::new_spanned(
                &argument.pat,
                "HKS parameters must be identifiers",
            ));
        };
        let name = &pattern.ident;
        let rust_ident = extract_param_rust_ident(&argument.pat, index);
        let is_opt = is_option_type(&argument.ty);
        let value = format_ident!("value_{index}");
        let ty = &argument.ty;
        parameter_types.push(module_script_type(ty, None)?);
        param_authoring_tokens.push(emit_param_authoring_meta(&rust_ident, is_opt, &param_opts));
        conversions.push(quote! {
            let #value = call.arguments.get(#index).ok_or(
                ::hiraku_script::native::NativeError::Arity {
                    expected: expected_arity,
                    actual: call.arguments.len(),
                },
            )?;
            let #name = <#ty as ::hiraku_script::native::FromHksValue>::from_hks_value(
                &#value.value,
            )?;
        });
        arguments.push(name.clone());
    }
    if getter && !parameter_types.is_empty() {
        return Err(syn::Error::new_spanned(
            &method.sig,
            "#[getter] methods cannot have parameters",
        ));
    }
    let expected_arity = parameter_types.len();
    let kind = if getter {
        quote!(::hiraku_script::StaticMemberKind::Getter)
    } else {
        quote!(::hiraku_script::StaticMemberKind::Method)
    };

    let invoke = if fallible {
        quote!(let result = #type_name::#method_name( #( #arguments ),* )?;)
    } else {
        quote!(let result = #type_name::#method_name( #( #arguments ),* );)
    };

    let replay = replay_override(options);
    let fallback_cat = default_category.or(Some(&public_name)).and(default_category);
    let meta_expr = emit_native_authoring_meta(&doc, options, fallback_cat, &param_authoring_tokens);
    Ok(quote! {
        let signature = ::hiraku_script::FunctionSignature {
            receiver: None,
            parameters: vec![ #( #parameter_types ),* ],
            variadic: None,
            result: ::hiraku_script::ScriptType::Named(type_id),
            auto_bounds: Vec::new(),
        };
        let builtin = registry.register_static_raw_fn(
            type_id,
            #public_name,
            signature,
            #kind,
            ::hiraku_script::NativeEffect::#effect,
            move |_context, call| {
                let expected_arity = #expected_arity;
                if call.arguments.len() != expected_arity {
                    return Err(::hiraku_script::native::NativeError::Arity {
                        expected: expected_arity,
                        actual: call.arguments.len(),
                    });
                }
                #( #conversions )*
                #invoke
                Ok(::hiraku_script::native::HksNativeType::into_hks_typed(
                    result,
                    type_id,
                ))
            },
        )?;
        registry.set_authoring_metadata(builtin, #meta_expr)?;
        #replay
    })
}

fn registered_return_is_fallible(type_name: &syn::Ident, ty: &Type) -> syn::Result<bool> {
    let Type::Path(path) = ty else {
        return Err(syn::Error::new_spanned(ty, "unsupported return type"));
    };
    let segment = path.path.segments.last().expect("type path has a segment");
    if segment.ident == *type_name || segment.ident == "Self" {
        return Ok(false);
    }
    if segment.ident == "Result"
        && let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments
        && let Some(syn::GenericArgument::Type(Type::Path(ok_type))) = arguments.args.first()
        && ok_type
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == *type_name || segment.ident == "Self")
    {
        return Ok(true);
    }
    Err(syn::Error::new_spanned(
        ty,
        "registered methods must return the declared HKS type or Result<that type, NativeError>",
    ))
}

fn encode_variant(
    type_name: &syn::Ident,
    variant: &syn::Variant,
) -> syn::Result<proc_macro2::TokenStream> {
    let variant_name = &variant.ident;
    let public_name = variant_name.to_string();
    match &variant.fields {
        syn::Fields::Unit => Ok(quote! {
            #type_name::#variant_name => ::hiraku_script::Value::Tuple(vec![
                ::hiraku_script::Value::Symbol(#public_name.to_string()),
            ])
        }),
        syn::Fields::Unnamed(fields) => {
            let bindings = (0..fields.unnamed.len())
                .map(|index| format_ident!("field_{index}"))
                .collect::<Vec<_>>();
            Ok(quote! {
                #type_name::#variant_name( #( #bindings ),* ) =>
                    ::hiraku_script::Value::Tuple(vec![
                        ::hiraku_script::Value::Symbol(#public_name.to_string()),
                        #( ::hiraku_script::native::IntoHksValue::into_hks_value(#bindings) ),*
                    ])
            })
        }
        syn::Fields::Named(_) => Err(syn::Error::new_spanned(
            &variant.fields,
            "the first hks_define! version supports unit and tuple enum variants",
        )),
    }
}

fn decode_variant(
    type_name: &syn::Ident,
    variant: &syn::Variant,
) -> syn::Result<proc_macro2::TokenStream> {
    let variant_name = &variant.ident;
    let public_name = variant_name.to_string();
    match &variant.fields {
        syn::Fields::Unit => Ok(quote! {
            #public_name if fields.len() == 1 => Ok(#type_name::#variant_name)
        }),
        syn::Fields::Unnamed(fields) => {
            let conversions = fields
                .unnamed
                .iter()
                .enumerate()
                .map(|(index, field)| {
                    let index = index + 1;
                    let ty = &field.ty;
                    quote! {
                        <#ty as ::hiraku_script::native::FromHksValue>::from_hks_value(
                            fields.get(#index).ok_or(
                                ::hiraku_script::native::NativeError::TypeMismatch(
                                    stringify!(#type_name),
                                ),
                            )?,
                        )?
                    }
                })
                .collect::<Vec<_>>();
            let length = fields.unnamed.len() + 1;
            Ok(quote! {
                #public_name if fields.len() == #length =>
                    Ok(#type_name::#variant_name( #( #conversions ),* ))
            })
        }
        syn::Fields::Named(_) => Err(syn::Error::new_spanned(
            &variant.fields,
            "the first hks_define! version supports unit and tuple enum variants",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouped_literal_options_preserve_validation() {
        for expression in [quote!("literal"), quote!((("literal")))] {
            let grouped = proc_macro2::Group::new(proc_macro2::Delimiter::None, expression);
            let expression = proc_macro2::TokenStream::from(proc_macro2::TokenTree::Group(grouped));
            let attribute: Attribute = syn::parse_quote! {
                #[hks(name = #expression, receiver = #expression, result = #expression,
                    selector = #expression)]
            };
            let options = parse_function_options(&attribute).unwrap();
            assert_eq!(options.name.as_deref(), Some("literal"));
            assert_eq!(options.receiver.as_deref(), Some("literal"));
            assert_eq!(options.result.as_deref(), Some("literal"));
            assert_eq!(options.selector.as_deref(), Some("literal"));
            let operator: Attribute = syn::parse_quote!(#[hks(operator = #expression)]);
            assert_eq!(parse_function_options(&operator).unwrap().operator.as_deref(), Some("literal"));
            let namespace: ModuleOptions = syn::parse2(quote!(#expression, effect = pure)).unwrap();
            assert_eq!(namespace.namespace.as_deref(), Some("literal"));
        }
        for expression in [quote!(concat!("a", "b")), quote!({ "literal" }), quote!(NAME), quote!(1)] {
            let attribute: Attribute = syn::parse_quote!(#[hks(name = (#expression))]);
            assert!(parse_function_options(&attribute).is_err());
        }
    }

    #[test]
    fn statement_commit_options_require_typed_functions() {
        for attribute in [
            syn::parse_quote!(#[hks(statement_commit, receiver)]),
            syn::parse_quote!(#[hks(statement_commit)]),
        ] {
            assert!(parse_function_options(&attribute).unwrap().statement_commit);
        }
        for attribute in [
            syn::parse_quote!(#[hks(statement_commit, statement_commit)]),
            syn::parse_quote!(#[hks(statement_commit, raw)]),
        ] {
            assert!(parse_function_options(&attribute).is_err());
        }
        for receiver in [quote!(receiver,), quote!()] {
            let mut module: ItemMod = syn::parse2(quote! {
                mod api {
                    #[hks(statement_commit, #receiver effect = effect)]
                    fn commit(_: &mut (), input: i64) -> Result<String, NativeError> {
                        Ok(input.to_string())
                    }
                }
            }).unwrap();
            let registration = expand_module(&mut module, &ModuleOptions::default()).unwrap();
            syn::parse2::<syn::ItemFn>(registration).expect("valid generated registration function");
        }
    }


    #[test]
    fn module_effect_declarations_are_required_and_validated() {
        let function = quote! {
            mod api {
                #[hks]
                fn value(_: &mut ()) -> Result<u32, NativeError> { Ok(1) }
            }
        };
        let mut missing: ItemMod = syn::parse2(function.clone()).unwrap();
        assert!(expand_module(&mut missing, &ModuleOptions::default())
            .unwrap_err().to_string().contains("missing HKS effect declaration"));
        for declaration in [
            quote!(effect = pure),
            quote!("api", effect = query,),
            quote!(effect = effect),
            quote!(effect = control),
            quote!(effect = event_handler),
        ] {
            let options: ModuleOptions = syn::parse2(declaration).unwrap();
            let mut module = syn::parse2(function.clone()).unwrap();
            expand_module(&mut module, &options).unwrap();
        }
        let mut explicit: ItemMod = syn::parse_quote! {
            mod api {
                #[hks(effect = pure, replay = execute)]
                fn value(_: &mut ()) -> Result<u32, NativeError> { Ok(1) }
            }
        };
        expand_module(&mut explicit, &ModuleOptions::default()).unwrap();
        assert!(syn::parse2::<ModuleOptions>(quote!(effect = unknown)).is_err());
        for attribute in [
            syn::parse_quote!(#[hks(effect = unknown)]),
            syn::parse_quote!(#[hks(effect = "pure")]),
            syn::parse_quote!(#[hks(replay = unknown)]),
            syn::parse_quote!(#[hks(effect = pure, effect = query)]),
        ] {
            assert!(parse_function_options(&attribute).is_err());
        }
    }

    #[test]
    fn enum_methods_require_effects_and_strip_internal_attributes() {
        let item: ItemEnum = syn::parse_quote!(enum Choice { One });
        let implementation: ItemImpl = syn::parse_quote! {
            impl Choice { fn one() -> Self { Self::One } }
        };
        assert!(expand(item.clone(), &mut implementation.clone())
            .unwrap_err().to_string().contains("missing HKS effect declaration"));
        let mut explicit: ItemImpl = syn::parse_quote! {
            impl Choice {
                #[hks(effect = pure, replay = record_result)]
                fn one() -> Self { Self::One }
            }
        };
        expand(item, &mut explicit).unwrap();
        let item: ItemEnum = syn::parse_quote! {
            #[hks(effect = pure)]
            enum Choice { One }
        };
        let tokens = expand(item, &mut implementation.clone()).unwrap();
        let output: syn::File = syn::parse2(tokens).unwrap();
        let Item::Enum(item) = &output.items[0] else { panic!("enum output") };
        assert!(item.attrs.iter().all(|attribute| !attribute.path().is_ident("hks")));
        let ImplItem::Fn(method) = &explicit.items[0] else { panic!("method output") };
        assert!(method.attrs.iter().all(|attribute| !attribute.path().is_ident("hks")));
    }
}
