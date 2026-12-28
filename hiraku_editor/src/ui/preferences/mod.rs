//! Shared preference cards. Hosts choose which cards to mount.
pub mod editor_settings;
pub mod language;
pub mod theme_picker;
pub use editor_settings::{EditorSetting, spawn_editor_settings};
pub use language::spawn_language_picker;
pub use theme_picker::spawn_theme_picker;

use super::{start_screen::HubState, widgets::*};
use crate::{
    i18n::{LanguageState, tr},
    theme::ThemeManager,
};
use bevy::prelude::*;

#[derive(Resource, Clone, Copy, Debug)]
pub struct PreferencesPersistence {
    pub save_to_disk: bool,
}
impl Default for PreferencesPersistence {
    fn default() -> Self {
        Self {
            save_to_disk: !cfg!(test),
        }
    }
}
fn persist(hub: &mut HubState, persistence: &PreferencesPersistence) {
    hub.bump();
    if persistence.save_to_disk
        && let Err(error) = hub.config.save()
    {
        hub.set_error(error);
    }
}

#[derive(Component, Clone, Copy)]
enum PreferenceGroup {
    Theme,
    Language,
    Editor,
}
pub struct EditorPreferencesPlugin;
impl Plugin for EditorPreferencesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PreferencesPersistence>()
            .add_systems(Update, sync_cards);
    }
}
fn sync_cards(
    groups: Query<(Entity, &PreferenceGroup)>,
    theme: Option<Res<ThemeManager>>,
    lang: Option<Res<LanguageState>>,
    hub: Option<Res<HubState>>,
    mut commands: Commands,
) {
    for (entity, group) in &groups {
        let selected = match group {
            PreferenceGroup::Theme => theme
                .as_ref()
                .filter(|t| t.is_changed())
                .map(|t| t.preference.as_str()),
            PreferenceGroup::Language => lang
                .as_ref()
                .filter(|l| l.is_changed())
                .map(|l| l.current.code()),
            PreferenceGroup::Editor => {
                if hub.as_ref().is_some_and(|h| h.is_changed()) {
                    commands.queue(move |world: &mut World| {
                        if world.get_entity(entity).is_ok() {
                            editor_settings::refresh(world, entity);
                        }
                    });
                }
                None
            }
        };
        if let Some(selected) = selected {
            commands.queue(move |world: &mut World| set_segment_selection(world, entity, selected));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        i18n::EditorLanguage,
        model::{EditorProject, HubConfig},
        theme::{ThemeId, ThemePreference},
    };
    use bevy::ui_widgets::Activate;
    fn setup() -> (App, Entity) {
        let mut app = App::new();
        let mut hub = HubState::load();
        hub.config = HubConfig::default();
        app.insert_resource(PreferencesPersistence {
            save_to_disk: false,
        })
        .insert_resource(hub)
        .init_resource::<ThemeManager>()
        .add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            hiraku_petals::PetalsPlugin,
            EditorWidgetsPlugin,
            EditorPreferencesPlugin,
        ));
        let root = app.world_mut().spawn(Node::default()).id();
        (app, root)
    }
    fn click(world: &mut World, id: &str) {
        let e = world
            .query::<(Entity, &SegmentChip)>()
            .iter(world)
            .find(|(_, chip)| chip.id == id)
            .unwrap()
            .0;
        world.trigger(Activate { entity: e });
        world.flush();
    }
    #[test]
    fn theme_updates_hub_and_manager() {
        let (mut app, parent) = setup();
        let world = app.world_mut();
        spawn_theme_picker(world, parent);
        click(world, ThemePreference::Bright.as_str());
        assert_eq!(world.resource::<ThemeManager>().active_id, ThemeId::Bright);
        assert_eq!(
            world.resource::<HubState>().config.theme,
            ThemePreference::Bright
        );
    }
    #[test]
    fn language_updates_hub_and_state() {
        let (mut app, parent) = setup();
        let world = app.world_mut();
        world.init_resource::<LanguageState>();
        spawn_language_picker(world, parent);
        let before = world.resource::<HubState>().revision;
        click(world, "zh-CN");
        let selected = world.resource::<LanguageState>().current;
        world
            .resource_mut::<LanguageState>()
            .set(EditorLanguage::En);
        assert_eq!(selected, EditorLanguage::ZhCn);
        assert_eq!(world.resource::<HubState>().config.language, "zh-CN");
        assert!(world.resource::<HubState>().revision > before);
    }
    #[test]
    fn toggles_update_project_and_hub() {
        let (mut app, parent) = setup();
        let world = app.world_mut();
        world.insert_resource(EditorProject::load_embedded_demo());
        spawn_editor_settings(world, parent);
        let controls: Vec<_> = world
            .query_filtered::<Entity, (
                With<PropertyBinding<EditorSetting>>,
                With<bevy::ui_widgets::Checkbox>,
            )>()
            .iter(world)
            .collect();
        assert_eq!(controls.len(), 7);
        for entity in controls {
            world.trigger(Activate { entity });
            world.flush();
        }
        app.update();
        let project = app.world().resource::<EditorProject>();
        let cfg = &app.world().resource::<HubState>().config;
        assert!(
            !cfg.show_line_numbers
                && cfg.show_call_wires
                && cfg.expand_all_if_blocks
                && !cfg.code_word_wrap
                && !cfg.code_inlay_hints
                && !cfg.code_inlay_type_hints
                && !cfg.code_inlay_parameter_hints
        );
        assert_eq!(project.show_line_numbers, cfg.show_line_numbers);
        assert_eq!(project.show_call_wires, cfg.show_call_wires);
        assert_eq!(project.expand_all_if_blocks, cfg.expand_all_if_blocks);
    }

    #[test]
    fn inlay_hint_sub_toggles_dim_when_master_is_off_and_mutate_independently() {
        use crate::ui::widgets::form_row::FormRowState;

        let (mut app, parent) = setup();
        let card = spawn_editor_settings(app.world_mut(), parent);
        app.update();

        let find_switch = |world: &mut World, key: EditorSetting| -> Entity {
            world
                .query_filtered::<(Entity, &PropertyBinding<EditorSetting>), With<bevy::ui_widgets::Checkbox>>()
                .iter(world)
                .find(|(_, b)| b.key == key)
                .map(|(e, _)| e)
                .expect("expected switch for EditorSetting")
        };
        let row_dimmed = |world: &World, key: EditorSetting| -> bool {
            let row_entity = world
                .get::<PropertyFormState<EditorSetting>>(card.body)
                .and_then(|st| st.rows.get(&key).copied())
                .expect("expected form row for EditorSetting");
            world
                .get::<FormRowState>(row_entity)
                .expect("FormRowState on row")
                .inactive_dimmed
        };

        // Defaults: master and both sub-toggles are enabled and un-dimmed.
        {
            let cfg = &app.world().resource::<HubState>().config;
            assert!(cfg.code_inlay_hints);
            assert!(cfg.code_inlay_type_hints);
            assert!(cfg.code_inlay_parameter_hints);
            assert!(!row_dimmed(app.world(), EditorSetting::InlayHints));
            assert!(!row_dimmed(app.world(), EditorSetting::InlayTypeHints));
            assert!(!row_dimmed(app.world(), EditorSetting::InlayParameterHints));
        }

        // Turning master Inlay Hints off dims Type Hints and Parameter Hints without dimming Word Wrap or Master.
        let master_switch = find_switch(app.world_mut(), EditorSetting::InlayHints);
        app.world_mut().trigger(Activate {
            entity: master_switch,
        });
        app.world_mut().flush();
        app.update();

        assert!(!app.world().resource::<HubState>().config.code_inlay_hints);
        assert!(!row_dimmed(app.world(), EditorSetting::WordWrap));
        assert!(!row_dimmed(app.world(), EditorSetting::InlayHints));
        assert!(row_dimmed(app.world(), EditorSetting::InlayTypeHints));
        assert!(row_dimmed(app.world(), EditorSetting::InlayParameterHints));

        // Sub-toggles can still be pre-configured independently while master is off, and re-enabling master un-dims them.
        let type_switch = find_switch(app.world_mut(), EditorSetting::InlayTypeHints);
        app.world_mut().trigger(Activate {
            entity: type_switch,
        });
        app.world_mut().flush();
        app.update();

        {
            let cfg = &app.world().resource::<HubState>().config;
            assert!(!cfg.code_inlay_hints);
            assert!(!cfg.code_inlay_type_hints);
            assert!(cfg.code_inlay_parameter_hints);
        }

        let master_switch = find_switch(app.world_mut(), EditorSetting::InlayHints);
        app.world_mut().trigger(Activate {
            entity: master_switch,
        });
        app.world_mut().flush();
        app.update();

        {
            let cfg = &app.world().resource::<HubState>().config;
            assert!(cfg.code_inlay_hints);
            assert!(!cfg.code_inlay_type_hints);
            assert!(cfg.code_inlay_parameter_hints);
            assert!(!row_dimmed(app.world(), EditorSetting::InlayTypeHints));
            assert!(!row_dimmed(app.world(), EditorSetting::InlayParameterHints));
        }
    }
}
