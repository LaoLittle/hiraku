//! Layer 4B `StructInspector` — schema-driven categorized inspector for any `StructSchema`
//! (`settings.hson`, `*.char.hson`, standalone `.{ ... }` record literals, or external plugin
//! configuration documents; Astra Architecture Review §2.4, §5.6, §9.1).

use bevy::prelude::*;
use hiraku_petals::{
    BorderToken, PetalsPalette, PillBadgeSpec, PillTone, RADIUS, SMALL_SIZE, SurfaceToken,
    TextToken, WidgetStyle,
    controls::helpers::{column, horizontal, label, visible, widget_font},
    paint_widget_styles, spawn_pill_badge,
};
use hiraku_schema::{StructFieldSchema, StructSchema};

use crate::model::EditorProject;
use crate::model::universal_inspector::{PathSegment, PropertyAddress, PropertySession};

use super::context::{SchemaCatalog, UniversalRowSpec};
use super::reconcile::{
    UniversalFormSpec, UniversalSectionSpec, mount_or_reconcile_universal_form_with_target,
};

/// Pure-data specification for mounting or reconciling a `StructInspector`.
#[derive(Clone, Debug)]
pub struct StructInspectorSpec {
    pub root_address: PropertyAddress,
    pub struct_schema: StructSchema,
    pub show_header: bool,
    pub form: UniversalFormSpec,
}

#[derive(Component, Clone, Copy, Debug)]
struct MountedStructInspector {
    header_card: Entity,
    title_text: Entity,
    schema_badge: Entity,
    doc_text: Entity,
    form_root: Entity,
}

/// Builds a categorized [`StructInspectorSpec`] from a live [`PropertySession`] and
/// [`EditorProject`], grouping fields by `UiMeta::section` (default `"General"`), sorting by
/// `UiMeta::order`, and evaluating Kleene 3-valued sibling `ConditionExpr`s.
pub fn build_struct_inspector_spec(
    project: &EditorProject,
    session: &mut PropertySession,
    root_address: PropertyAddress,
    struct_schema: &StructSchema,
    show_header: bool,
) -> StructInspectorSpec {
    let schemas = SchemaCatalog::from_session(session);
    let mut section_groups: Vec<(String, Vec<&StructFieldSchema>)> = Vec::new();
    for field in &struct_schema.fields {
        let section_title = field
            .property
            .meta
            .section
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "General".to_string());
        if let Some((_, list)) = section_groups
            .iter_mut()
            .find(|(title, _)| title == &section_title)
        {
            list.push(field);
        } else {
            section_groups.push((section_title, vec![field]));
        }
    }

    let mut sections = Vec::with_capacity(section_groups.len());
    for (section_title, mut fields) in section_groups {
        fields.sort_by(|a, b| {
            a.property
                .meta
                .order
                .cmp(&b.property.meta.order)
                .then_with(|| a.name.cmp(&b.name))
        });
        let rows: Vec<UniversalRowSpec> = fields
            .into_iter()
            .map(|field| {
                let addr = root_address.child(PathSegment::Field(field.name.clone()));
                UniversalRowSpec::from_session(project, session, addr, field.property.clone())
            })
            .collect();
        let section_id = format!(
            "struct_{}_{}",
            struct_schema.id.as_str(),
            section_title.to_ascii_lowercase().replace(' ', "_")
        );
        sections.push(UniversalSectionSpec::collapsible(
            section_id,
            section_title,
            true,
            rows,
        ));
    }

    StructInspectorSpec {
        root_address,
        struct_schema: struct_schema.clone(),
        show_header,
        form: UniversalFormSpec {
            form_generation: session.form_generation(),
            sections,
            schemas,
        },
    }
}

/// Convenience helper building and mounting a `StructInspector` directly from a
/// [`PropertySession`] and [`EditorProject`].
pub fn mount_or_reconcile_struct_inspector_from_session(
    world: &mut World,
    inspector_root: Entity,
    project: &EditorProject,
    session: &mut PropertySession,
    root_address: PropertyAddress,
    struct_schema: &StructSchema,
    show_header: bool,
) {
    let spec = build_struct_inspector_spec(
        project,
        session,
        root_address,
        struct_schema,
        show_header,
    );
    mount_or_reconcile_struct_inspector(world, inspector_root, spec);
}

/// Incrementally mounts or reconciles `spec` onto `inspector_root`, preserving collapsible
/// section states, active text focus/IME, scalar drag scrubs, and open popovers.
pub fn mount_or_reconcile_struct_inspector(
    world: &mut World,
    inspector_root: Entity,
    spec: StructInspectorSpec,
) {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let mounted = if let Some(existing) = world
        .get::<MountedStructInspector>(inspector_root)
        .copied()
        && world.get_entity(existing.form_root).is_ok()
    {
        existing
    } else {
        super::row_shell::clear_children(world, inspector_root);

        let header_card = world
            .spawn((
                ChildOf(inspector_root),
                Node {
                    width: percent(100.0),
                    padding: UiRect::all(px(8.0)),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(RADIUS)),
                    ..column()
                },
                WidgetStyle::frame(SurfaceToken::Card, BorderToken::Card),
            ))
            .id();
        let top = world
            .spawn((
                ChildOf(header_card),
                Node {
                    width: percent(100.0),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    ..horizontal()
                },
            ))
            .id();
        let title_text = label(world, top, &spec.struct_schema.public_name, TextToken::Primary);
        let schema_badge = spawn_pill_badge(
            world,
            top,
            PillBadgeSpec {
                label: spec.struct_schema.id.0.clone(),
                icon: None,
                tone: PillTone::Neutral,
                mono: true,
            },
        );
        let doc_text = label(
            world,
            header_card,
            spec.struct_schema.doc.as_deref().unwrap_or(""),
            TextToken::Muted,
        );
        let doc_font = widget_font(world, false, SMALL_SIZE);
        world.entity_mut(doc_text).insert(doc_font);

        let form_root = world
            .spawn((
                ChildOf(inspector_root),
                Node {
                    width: percent(100.0),
                    ..column()
                },
            ))
            .id();

        let parts = MountedStructInspector {
            header_card,
            title_text,
            schema_badge,
            doc_text,
            form_root,
        };
        world.entity_mut(inspector_root).insert(parts);
        parts
    };

    if let Some(mut header_node) = world.get_mut::<Node>(mounted.header_card) {
        header_node.display = visible(spec.show_header);
    }
    if let Some(mut t) = world.get_mut::<Text>(mounted.title_text) {
        t.0.clone_from(&spec.struct_schema.public_name);
    }
    if let Some(children) = world.get::<Children>(mounted.schema_badge).map(|c| c.to_vec()) {
        for ch in children {
            if let Some(mut t) = world.get_mut::<Text>(ch) {
                t.0.clone_from(&spec.struct_schema.id.0);
            }
        }
    }
    let doc_str = spec.struct_schema.doc.as_deref().unwrap_or("");
    if let Some(mut t) = world.get_mut::<Text>(mounted.doc_text) {
        t.0 = doc_str.to_owned();
    }
    if let Some(mut n) = world.get_mut::<Node>(mounted.doc_text) {
        n.display = visible(!doc_str.trim().is_empty());
    }

    mount_or_reconcile_universal_form_with_target(
        world,
        mounted.form_root,
        inspector_root,
        spec.form,
    );
    paint_widget_styles(world, inspector_root, &palette);
}
