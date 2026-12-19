use super::*;
use crate::model::{EditorProject, HubConfig};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditorSetting {
    LineNumbers,
    CallWires,
    ExpandBlocks,
    WordWrap,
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
    let form = schema(&hub.config);
    let generation = hub.revision;
    mount_or_reconcile_property_form(world, root, generation, form);
}
fn schema(cfg: &HubConfig) -> PropertyForm<EditorSetting> {
    use EditorSetting::*;
    let toggle = |checked| PropertyControl::BoolToggle {
        checked,
        style: BoolToggleStyle::PillSwitch,
    };
    let summary = |text| PropertyControl::ReadOnly { text, mono: true };
    let rows = [
        (
            LineNumbers,
            "Show line numbers".into(),
            toggle(cfg.show_line_numbers),
        ),
        (
            CallWires,
            "Show call wires".into(),
            toggle(cfg.show_call_wires),
        ),
        (
            ExpandBlocks,
            "Expand all if blocks".into(),
            toggle(cfg.expand_all_if_blocks),
        ),
        (
            WordWrap,
            tr("settings.word_wrap"),
            toggle(cfg.code_word_wrap),
        ),
        (
            Directory,
            tr("settings.default_projects_dir"),
            summary(cfg.default_projects_dir.display().to_string()),
        ),
        (
            Canvas,
            tr("new_project.canvas_size"),
            summary(format!(
                "{} × {}",
                cfg.default_canvas_size.0, cfg.default_canvas_size.1
            )),
        ),
    ]
    .into_iter()
    .map(|(key, label, control)| PropertyRow {
        key,
        label,
        control,
        state: default(),
        quick_picks: vec![],
        notice: None,
    })
    .collect();
    PropertyForm {
        sections: vec![PropertySection {
            id: "editor",
            title: None,
            collapsible: None,
            rows,
        }],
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
        // The script editor reads wrapping directly from HubConfig.
        WordWrap => hub.config.code_word_wrap = value,
        Directory | Canvas => return,
    }
    if let Some(mut project) = project
        && ev.key != WordWrap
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
