use super::*;
use crate::i18n::EditorLanguage;

pub fn spawn_language_picker(world: &mut World, parent: Entity) -> SectionCard {
    let card = spawn_section_card(
        world,
        parent,
        SectionCardSpec {
            title: tr("settings.language"),
            ..default()
        },
    );
    let options = EditorLanguage::ALL.map(|lang| SegmentOption {
        id: lang.code().into(),
        label: lang.native_name().into(),
        ..default()
    });
    let selected = world.resource::<LanguageState>().current;
    let group = spawn_segmented_chips(world, card.body, selected.code(), &options);
    world
        .entity_mut(group)
        .insert(PreferenceGroup::Language)
        .observe(select);
    card
}
fn select(
    ev: On<SegmentSelected>,
    mut language: ResMut<LanguageState>,
    hub: Option<ResMut<HubState>>,
    persistence: Res<PreferencesPersistence>,
) {
    let Some(lang) = EditorLanguage::ALL
        .into_iter()
        .find(|lang| lang.code() == ev.selected_id)
    else {
        return;
    };
    language.set(lang);
    if let Some(mut hub) = hub {
        hub.config.language = lang.code().into();
        persist(&mut hub, &persistence);
    }
}
