//! Build-only source control flow for bounded, side-effect-free lookahead.
use super::*;
use hiraku_hdp::dependencies::{ResourceGraph, ResourceNode};

type Resources = (BTreeSet<String>, BTreeSet<String>);
pub(super) fn build(
    statements: &[Stmt],
    module_name: Option<&str>,
    is_ui_file: bool,
    mut resources: impl FnMut(&Stmt) -> Result<Resources, ToolError>,
) -> Result<ResourceGraph, ToolError> {
    let mut graph = ResourceGraph::default();
    graph.entry = sequence(statements, None, module_name, &mut graph, &mut resources)?;
    if graph.entry.is_none() {
        for statement in statements {
            if let Stmt::Function { name, .. } = statement
                && super::is_ui_function(statement, is_ui_file)
            {
                graph.entry = graph.functions.get(name).copied();
                break;
            }
        }
    }
    Ok(graph)
}

fn sequence(
    statements: &[Stmt],
    next: Option<usize>,
    module_name: Option<&str>,
    graph: &mut ResourceGraph,
    resources: &mut impl FnMut(&Stmt) -> Result<Resources, ToolError>,
) -> Result<Option<usize>, ToolError> {
    let mut next = next;
    for stmt in statements.iter().rev() {
        if let Stmt::Function {
            name,
            exported,
            body,
            ..
        } = stmt
        {
            if let Some(entry) = sequence(&body.statements, None, None, graph, resources)? {
                graph.functions.insert(name.clone(), entry);
                if *exported
                    && let Some(module) = module_name
                {
                    graph.functions.insert(format!("{module}::{name}"), entry);
                }
            }
            continue;
        }
        if matches!(
            stmt,
            Stmt::TypeAlias { .. }
                | Stmt::Struct { .. }
                | Stmt::Enum { .. }
                | Stmt::Extend { .. }
                | Stmt::Protocol { .. }
                | Stmt::Property { .. }
        ) {
            continue;
        }
        let id = graph.nodes.len();
        let span = hiraku_script::cst::statement_span(stmt);
        let span = [span.start, span.end];
        graph.nodes.push(ResourceNode {
            span,
            images: BTreeSet::new(),
            next: next.into_iter().collect(),
            calls: BTreeSet::new(),
        });
        let mut shallow = stmt.clone();
        let mut flow = Flow::default();
        match &mut shallow {
            Stmt::While {
                condition, body, ..
            } => {
                let enter = sequence(&body.statements, Some(id), None, graph, resources)?;
                graph.nodes[id].next = enter.into_iter().chain(next).collect();
                body.statements.clear();
                prune(condition, &mut flow);
            }
            Stmt::WhileLet { clauses, body, .. } => {
                let enter = sequence(&body.statements, Some(id), None, graph, resources)?;
                graph.nodes[id].next = enter.into_iter().chain(next).collect();
                body.statements.clear();
                for clause in clauses {
                    match clause {
                        IfLetClause::Let { value, .. } | IfLetClause::Condition(value) => {
                            prune(value, &mut flow);
                        }
                    }
                }
            }
            Stmt::Return { value, .. } => {
                graph.nodes[id].next.clear();
                if let Some(value) = value {
                    prune(value, &mut flow);
                }
            }
            Stmt::Global { value, .. } => {
                if let Some(value) = value {
                    prune(value, &mut flow);
                }
            }
            Stmt::Expr(value) | Stmt::Let { value, .. } | Stmt::LetDestructure { value, .. } => prune(value, &mut flow),
            Stmt::Assign { target, value, .. } => {
                prune(target, &mut flow);
                prune(value, &mut flow);
            }
            _ => (),
        }
        let (images, calls) = resources(&shallow)?;
        graph.nodes[id].images = images;
        graph.nodes[id].calls = calls;
        // Unlike a callback, an if always selects exactly one path. Join
        // its arms at the next operand (or the statement continuation).
        for branch in flow.branches.into_iter().rev() {
            let successors = std::mem::take(&mut graph.nodes[id].next);
            let join = match successors.as_slice() {
                [] => None,
                [only] => Some(*only),
                _ => {
                    let join = graph.nodes.len();
                    graph.nodes.push(ResourceNode {
                        span: branch.span,
                        images: BTreeSet::new(),
                        next: successors,
                        calls: BTreeSet::new(),
                    });
                    Some(join)
                }
            };
            let yes = sequence(&branch.then_stmts, join, None, graph, resources)?;
            let no = sequence(&branch.else_stmts, join, None, graph, resources)?;
            graph.nodes[id].next = yes.into_iter().chain(no).collect();
        }
        // Closures are possible execution paths, not eagerly evaluated values.
        // Parent continuation is retained as another possible path.
        for closure in flow.closures {
            if let Some(entry) = sequence(&closure.statements, None, None, graph, resources)? {
                graph.nodes[id].next.push(entry);
            }
        }
        next = Some(id);
    }
    Ok(next)
}

#[derive(Default)]
struct Flow {
    branches: Vec<Branch>,
    closures: Vec<Block>,
}

struct Branch {
    span: [usize; 2],
    then_stmts: Vec<Stmt>,
    else_stmts: Vec<Stmt>,
}

fn prune(expr: &mut Expr, flow: &mut Flow) {
    match &mut expr.kind {
        ExprKind::If { condition, then_block, else_block } => {
            prune(condition, flow);
            flow.branches.push(Branch {
                span: [expr.span.start, expr.span.end],
                then_stmts: std::mem::take(&mut then_block.statements),
                else_stmts: else_block.take().map_or_else(Vec::new, |block| block.statements),
            });
        }
        ExprKind::IfLet { clauses, then_block, else_block } => {
            for clause in clauses {
                match clause {
                    IfLetClause::Let { value, .. } | IfLetClause::Condition(value) => {
                        prune(value, flow);
                    }
                }
            }
            flow.branches.push(Branch {
                span: [expr.span.start, expr.span.end],
                then_stmts: std::mem::take(&mut then_block.statements),
                else_stmts: else_block.take().map_or_else(Vec::new, |block| block.statements),
            });
        }
        ExprKind::When { value, arms } => {
            prune(value, flow);
            for arm in arms {
                if let Some(guard) = &mut arm.guard {
                    prune(guard, flow);
                }
                flow.closures.push(arm.body.clone());
                arm.body.statements.clear();
            }
        }
        ExprKind::Lambda { body, .. } | ExprKind::Block(body) => {
            flow.closures.push(body.clone());
            body.statements.clear();
        }
        ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } => {
            prune(callee, flow);
            for arg in arguments {
                prune(&mut arg.value, flow);
            }
            if let Some(body) = trailing_block.take() {
                flow.closures.push(body);
            }
        }
        ExprKind::Member { object, .. }
        | ExprKind::SafeMember { object, .. }
        | ExprKind::UnaryMinus(object)
        | ExprKind::Not(object)
        | ExprKind::NonNull(object)
        | ExprKind::Cast { value: object, .. } => prune(object, flow),
        ExprKind::Binary { left, right, .. }
        | ExprKind::Elvis {
            value: left,
            fallback: right,
        } => {
            prune(left, flow);
            prune(right, flow);
        }
        ExprKind::String { interpolations: values, .. }
        | ExprKind::Tuple(values) | ExprKind::List(values) => {
            for value in values {
                prune(value, flow);
            }
        }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
            for field in fields {
                prune(&mut field.value, flow);
            }
        }
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_branches_join_the_next_statement_and_do_not_fall_through_return() {
        let script = r#"
            fn choose(flag: Bool) -> String {
                return if flag { bg("alice"); "a" } else { bg("bob"); "b" }
                bg("unreachable")
            }
            let label = show(if ready() { bg("alice"); 1 } else { bg("bob"); 2 })
            bg("end")
        "#;
        let mut docs = BTreeMap::from([("entry.hks".into(), script.into())]);
        for id in ["alice", "bob", "end", "unreachable"] {
            docs.insert(format!("{id}.texture.hson"), format!(".{{ name: \"{id}\", image: \"{id}.png\" }}"));
        }
        let manifest = analyze(&docs).unwrap();
        let graph = &manifest.windows["entry.hks"];
        for (entry, is_return) in [(graph.entry.unwrap(), false), (graph.functions["choose"], true)] {
            let split = &graph.nodes[entry];
            assert!(split.images.is_empty());
            assert_eq!(split.next.len(), 2);
            for (id, image) in split.next.iter().zip(["alice.png", "bob.png"]) {
                let arm = &graph.nodes[*id];
                assert_eq!(arm.images, BTreeSet::from([image.into()]));
                let tail = &graph.nodes[arm.next[0]];
                if is_return {
                    assert!(tail.next.is_empty());
                } else {
                    assert_eq!(graph.nodes[tail.next[0]].images, BTreeSet::from(["end.png".into()]));
                }
            }
        }
    }

    #[test]
    fn branches_closures_and_function_bodies_have_independent_resource_nodes() {
        let script = r#"
global fn helper() { bg("bob") }
global let alice = char("alice")
if true { bg("alice") } else { bg("bob") }
while false { helper() }
choice { option("A") { bg("alice") }; option("B") { bg("bob") } }
"#;
        let docs = BTreeMap::from([
            ("entry.hks".into(), script.into()),
            (
                "alice.texture.hson".into(),
                ".{name: \"alice\", image: \"alice.png\"}".into(),
            ),
            (
                "bob.texture.hson".into(),
                ".{name: \"bob\", image: \"bob.png\"}".into(),
            ),
        ]);
        let manifest = analyze(&docs).expect("analyze synthetic control flow");
        let graph = &manifest.windows["entry.hks"];
        assert_eq!(manifest.exports["helper"], "entry.hks");
        let helper = graph.functions["helper"];
        assert_eq!(
            graph.nodes[helper].images,
            BTreeSet::from(["bob.png".into()])
        );
        let conditional = graph
            .nodes
            .iter()
            .find(|n| script[n.span[0]..n.span[1]].starts_with("if "))
            .expect("if node");
        assert!(
            conditional.images.is_empty(),
            "branches are not collapsed into their parent"
        );
        assert_eq!(conditional.next.len(), 2);
        let branch_images: BTreeSet<_> = conditional
            .next
            .iter()
            .flat_map(|id| graph.nodes[*id].images.iter().cloned())
            .collect();
        assert_eq!(
            branch_images,
            BTreeSet::from(["alice.png".into(), "bob.png".into()])
        );
        let choice = graph
            .nodes
            .iter()
            .find(|n| script[n.span[0]..n.span[1]].starts_with("choice "))
            .expect("choice node");
        assert!(
            choice.images.is_empty(),
            "choice branches are distinct future paths"
        );
        assert!(!choice.next.is_empty());
        let call = graph
            .nodes
            .iter()
            .find(|n| script[n.span[0]..n.span[1]] == *"helper()")
            .expect("call node");
        assert!(
            call.images.is_empty(),
            "function calls follow graph edges instead of collapsing the body"
        );
        assert!(call.calls.contains("helper"));
        assert_ne!(
            graph.entry,
            Some(helper),
            "defining a function does not execute it"
        );
    }
}
