use super::*;
use crate::theme::{EditorPalette, ThemeLockedColor, ThemePreference};

pub fn spawn_theme_picker(world: &mut World, parent: Entity) -> SectionCard {
    let card = spawn_section_card(
        world,
        parent,
        SectionCardSpec {
            title: tr("settings.theme"),
            ..default()
        },
    );
    let options = ThemePreference::ALL.map(|p| SegmentOption {
        id: p.as_str().into(),
        label: tr(match p {
            ThemePreference::Dark => "settings.theme_dark",
            ThemePreference::Bright => "settings.theme_bright",
            ThemePreference::FollowSystem => "settings.theme_system",
        }),
        ..default()
    });
    let selected = world.resource::<ThemeManager>().preference;
    let group = spawn_segmented_chips(world, card.body, selected.as_str(), &options);
    world
        .entity_mut(group)
        .insert(PreferenceGroup::Theme)
        .observe(select);
    let dark = EditorPalette::dark();
    let bright = EditorPalette::bright();
    for (chip, theme) in world
        .get::<Children>(group)
        .unwrap()
        .to_vec()
        .into_iter()
        .zip(ThemePreference::ALL)
    {
        world.get_mut::<Node>(chip).unwrap().flex_direction = FlexDirection::ColumnReverse;
        let preview = world
            .spawn((
                ChildOf(chip),
                Node {
                    width: px(92),
                    height: px(46),
                    overflow: Overflow::clip(),
                    border_radius: BorderRadius::all(px(RADIUS)),
                    ..default()
                },
                Pickable::IGNORE,
            ))
            .id();
        for p in match theme {
            ThemePreference::Dark => vec![&dark],
            ThemePreference::Bright => vec![&bright],
            ThemePreference::FollowSystem => vec![&dark, &bright],
        } {
            let half = world
                .spawn((
                    ChildOf(preview),
                    Node {
                        flex_grow: 1.,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(5)),
                        row_gap: px(4),
                        ..default()
                    },
                    BackgroundColor(p.workspace_bg),
                    ThemeLockedColor,
                    Pickable::IGNORE,
                ))
                .id();
            for (width, height, color) in [
                (100., 10., p.panel_header_bg),
                (62., 3., p.text_primary),
                (84., 4., p.row_selected_border),
                (45., 3., p.text_muted),
            ] {
                world.spawn((
                    ChildOf(half),
                    Node {
                        width: percent(width),
                        height: px(height),
                        ..default()
                    },
                    BackgroundColor(color),
                    ThemeLockedColor,
                    Pickable::IGNORE,
                ));
            }
        }
    }
    card
}
fn select(
    ev: On<SegmentSelected>,
    mut theme: ResMut<ThemeManager>,
    hub: Option<ResMut<HubState>>,
    persistence: Res<PreferencesPersistence>,
) {
    let Some(pref) = ThemePreference::ALL
        .into_iter()
        .find(|p| p.as_str() == ev.selected_id)
    else {
        return;
    };
    theme.set_preference(pref);
    if let Some(mut hub) = hub {
        hub.config.theme = pref;
        persist(&mut hub, &persistence);
    }
}
