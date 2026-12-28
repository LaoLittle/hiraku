use super::*;
use crate::model::{EditorProject, HubConfig};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditorSetting {
    LineNumbers,
    CallWires,
    ExpandBlocks,
    WordWrap,
    InlayHints,
    InlayTypeHints,
    InlayParameterHints,
    Directory,
    Canvas,
}

pub fn spawn_editor_settings(world: &mut World, parent: Entity) -> SectionCard {
    let card = spawn_section_card(
        world,
        parent,
        SectionCardSpec {
            title: tr("settings.editor_section"),
            ..default()
        },
    );
    world
        .entity_mut(card.body)
        .insert(PreferenceGroup::Editor)
        .observe(edit);
    refresh(world, card.body);
    card
}
pub(super) fn refresh(world: &mut World, root: Entity) {
    let hub = world.resource::<HubState>();
    let inlay_master_on = hub.config.code_inlay_hints;
    let form = schema(&hub.config);
    let generation = hub.revision;
    mount_or_reconcile_property_form(world, root, generation, form);
    let sub_rows: Vec<Entity> = world
        .get::<PropertyFormState<EditorSetting>>(root)
        .map(|state| {
            [
                EditorSetting::InlayTypeHints,
                EditorSetting::InlayParameterHints,
            ]
            .into_iter()
            .filter_map(|key| state.rows.get(&key).copied())
            .collect()
        })
        .unwrap_or_default();
    for row_entity in sub_rows {
        if let Some(mut node) = world.get_mut::<Node>(row_entity) {
            node.margin.left = px(14.0);
        }
        crate::ui::widgets::form_row::set_inactive_dimmed(world, row_entity, !inlay_master_on);
    }
}
fn schema(cfg: &HubConfig) -> PropertyForm<EditorSetting> {
    use EditorSetting::*;
    let toggle = |checked| PropertyControl::BoolToggle {
        checked,
        style: BoolToggleStyle::PillSwitch,
    };
    let summary = |text| PropertyControl::ReadOnly { text, mono: true };
    let row = |key, label: String, control, help_text: Option<String>| PropertyRow {
        key,
        label,
        control,
        state: PropertyState {
            help_text,
            ..default()
        },
        quick_picks: vec![],
        notice: None,
    };
    let general_rows = vec![
        row(
            LineNumbers,
            "Show line numbers".into(),
            toggle(cfg.show_line_numbers),
            None,
        ),
        row(
            CallWires,
            "Show call wires".into(),
            toggle(cfg.show_call_wires),
            None,
        ),
        row(
            ExpandBlocks,
            "Expand all if blocks".into(),
            toggle(cfg.expand_all_if_blocks),
            None,
        ),
        row(
            Directory,
            tr("settings.default_projects_dir"),
            summary(cfg.default_projects_dir.display().to_string()),
            None,
        ),
        row(
            Canvas,
            tr("new_project.canvas_size"),
            summary(format!(
                "{} × {}",
                cfg.default_canvas_size.0, cfg.default_canvas_size.1
            )),
            None,
        ),
    ];
    let code_editor_rows = vec![
        row(
            WordWrap,
            tr("settings.word_wrap"),
            toggle(cfg.code_word_wrap),
            Some(tr("settings.word_wrap_desc")),
        ),
        row(
            InlayHints,
            "Inlay Hints".into(),
            toggle(cfg.code_inlay_hints),
            Some("Show inline type and parameter hints in the script editor".into()),
        ),
        row(
            InlayTypeHints,
            "Type Hints".into(),
            toggle(cfg.code_inlay_type_hints),
            Some("Show inferred binding types (e.g. let actor: Actor = ...)".into()),
        ),
        row(
            InlayParameterHints,
            "Parameter Hints".into(),
            toggle(cfg.code_inlay_parameter_hints),
            Some("Show call parameter names (e.g. .tint(red: 255, ...))".into()),
        ),
    ];
    PropertyForm {
        sections: vec![
            PropertySection {
                id: "editor",
                title: None,
                collapsible: None,
                rows: general_rows,
            },
            PropertySection {
                id: "code_editor",
                title: Some(tr("settings.code_editor")),
                collapsible: None,
                rows: code_editor_rows,
            },
        ],
    }
}
fn edit(
    ev: On<PropertyEdited<EditorSetting>>,
    mut hub: ResMut<HubState>,
    project: Option<ResMut<EditorProject>>,
    persistence: Res<PreferencesPersistence>,
) {
    use EditorSetting::*;
    let PropertyEdit::Bool(value) = ev.edit else {
        return;
    };
    match ev.key {
        LineNumbers => hub.config.show_line_numbers = value,
        CallWires => hub.config.show_call_wires = value,
        ExpandBlocks => hub.config.expand_all_if_blocks = value,
        // The script editor reads wrapping and inlay hint preferences directly from HubConfig.
        WordWrap => hub.config.code_word_wrap = value,
        InlayHints => hub.config.code_inlay_hints = value,
        InlayTypeHints => hub.config.code_inlay_type_hints = value,
        InlayParameterHints => hub.config.code_inlay_parameter_hints = value,
        Directory | Canvas => return,
    }
    if let Some(mut project) = project
        && matches!(ev.key, LineNumbers | CallWires | ExpandBlocks)
    {
        match ev.key {
            LineNumbers => project.show_line_numbers = value,
            CallWires => project.show_call_wires = value,
            ExpandBlocks => project.expand_all_if_blocks = value,
            _ => return,
        }
        project.session_dirty = true;
        project.bump_graph();
    }
    persist(&mut hub, &persistence);
}
