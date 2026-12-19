//! [`PetalsSwitch`] — compact 36×20 sliding pill toggle switch with a 14×14 sliding knob.
//!
//! Spawnable declaratively in `bsn!` via `:PetalsSwitch { ... }` and reacts
//! automatically to [`Checked`], [`Hovered`], [`Pressed`], [`InteractionDisabled`],
//! and [`PetalsPalette`] updates.
//!
//! # Emitted events
//! * [`bevy::ui_widgets::ValueChange<bool>`] when toggled via click, Space, or Enter.

use bevy::{
    input_focus::tab_navigation::TabIndex,
    picking::{cursor::EntityCursor, hover::Hovered},
    prelude::*,
    ui::{Checked, InteractionDisabled, Pressed, UiSystems},
    ui_widgets::Checkbox,
    window::SystemCursorIcon,
};

use crate::theme::{PetalsPalette, PetalsThemeManaged, PetalsThemeSystems};

/// Compact desktop sliding pill toggle switch `SceneComponent`.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsSwitchProps)]
#[reflect(Component, Clone, Default)]
pub struct PetalsSwitch;

/// Properties for [`PetalsSwitch`].
pub struct PetalsSwitchProps {
    /// Optional label content rendered beside the switch track.
    pub caption: Box<dyn SceneList>,
    /// When `true`, lays out caption on the left and aligns the switch track to the right edge
    /// (`width: 100%`, `justify_content: SpaceBetween`). When `false`, renders a compact
    /// standalone switch (`width: Auto`).
    pub align_trailing: bool,
}

impl Default for PetalsSwitchProps {
    fn default() -> Self {
        Self {
            caption: Box::new(bsn_list! {}),
            align_trailing: false,
        }
    }
}

impl PetalsSwitch {
    /// Builds the declarative `Scene` for [`PetalsSwitch`].
    pub fn scene(props: PetalsSwitchProps) -> impl Scene {
        let width = if props.align_trailing {
            percent(100)
        } else {
            Val::Auto
        };
        let justify = if props.align_trailing {
            JustifyContent::SpaceBetween
        } else {
            JustifyContent::Start
        };

        bsn! {
            Node {
                width: width,
                display: Display::Flex,
                flex_direction: FlexDirection::RowReverse,
                align_items: AlignItems::Center,
                justify_content: justify,
                column_gap: px(8),
            }
            Checkbox
            PetalsSwitchFrame
            Hovered
            TabIndex(0)
            EntityCursor::System(SystemCursorIcon::Pointer)
            Children [
                Node {
                    width: px(36),
                    height: px(20),
                    flex_shrink: 0.0,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                PetalsSwitchTrack
                PetalsThemeManaged
                BackgroundColor({PetalsPalette::default().track_off})
                BorderColor::all(PetalsPalette::default().border_off)
                Pickable::IGNORE
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        top: px(2),
                        left: px(2),
                        width: px(14),
                        height: px(14),
                        border_radius: BorderRadius::all(px(7)),
                    }
                    PetalsSwitchKnob
                    PetalsThemeManaged
                    BackgroundColor({PetalsPalette::default().knob_off})
                    Pickable::IGNORE
                ]
                --
                {props.caption}
            ]
        }
    }
}

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Clone, Default)]
struct PetalsSwitchFrame;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Clone, Default)]
struct PetalsSwitchTrack;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Clone, Default)]
struct PetalsSwitchKnob;

pub(super) struct PetalsSwitchPlugin;

impl Plugin for PetalsSwitchPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            update_switch_styles
                .in_set(PetalsThemeSystems::ApplyWidgetStyles)
                .before(UiSystems::Prepare),
        );
    }
}

#[allow(clippy::type_complexity)]
fn update_switch_styles(
    palette: Res<PetalsPalette>,
    q_frames: Query<
        (
            Entity,
            Has<Checked>,
            Has<Pressed>,
            Has<InteractionDisabled>,
            &Hovered,
            &Children,
        ),
        With<PetalsSwitchFrame>,
    >,
    q_changed: Query<
        Entity,
        (
            With<PetalsSwitchFrame>,
            Or<(
                Added<PetalsSwitchFrame>,
                Changed<Hovered>,
                Added<Checked>,
                Added<Pressed>,
                Added<InteractionDisabled>,
            )>,
        ),
    >,
    mut removed_checked: RemovedComponents<Checked>,
    mut removed_pressed: RemovedComponents<Pressed>,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    mut q_tracks: Query<
        (&mut BackgroundColor, &mut BorderColor, &Children),
        (With<PetalsSwitchTrack>, Without<PetalsSwitchKnob>),
    >,
    mut q_knobs: Query<
        (&mut Node, &mut BackgroundColor),
        (With<PetalsSwitchKnob>, Without<PetalsSwitchTrack>),
    >,
) {
    let palette_changed = palette.is_changed();
    let any_removed = !removed_checked.is_empty()
        || !removed_pressed.is_empty()
        || !removed_disabled.is_empty();
    let mut dirty = std::collections::HashSet::new();
    if !palette_changed {
        for e in &q_changed {
            dirty.insert(e);
        }
        if any_removed {
            for e in removed_checked.read() {
                dirty.insert(e);
            }
            for e in removed_pressed.read() {
                dirty.insert(e);
            }
            for e in removed_disabled.read() {
                dirty.insert(e);
            }
        }
        if dirty.is_empty() {
            return;
        }
    } else {
        removed_checked.clear();
        removed_pressed.clear();
        removed_disabled.clear();
    }

    for (entity, checked, pressed, disabled, hovered, children) in &q_frames {
        if !palette_changed && !dirty.contains(&entity) {
            continue;
        }
        let alpha = if disabled { 0.45 } else { 1.0 };
        let (track_bg, track_border, knob_bg) = if checked {
            let fill = if pressed {
                palette.accent_pressed
            } else if hovered.0 {
                palette.accent_hover
            } else {
                palette.accent
            };
            (
                fill.with_alpha(fill.alpha() * alpha),
                fill.with_alpha(fill.alpha() * alpha),
                palette.knob_on.with_alpha(palette.knob_on.alpha() * alpha),
            )
        } else {
            let fill = if hovered.0 && !disabled {
                palette.track_off_hover
            } else {
                palette.track_off
            };
            let bdr = if hovered.0 && !disabled {
                palette.border_off_hover
            } else {
                palette.border_off
            };
            (
                fill.with_alpha(fill.alpha() * alpha),
                bdr.with_alpha(bdr.alpha() * alpha),
                palette.knob_off.with_alpha(palette.knob_off.alpha() * alpha),
            )
        };
        let knob_left = px(if checked { 18.0 } else { 2.0 });

        for child in children.iter() {
            if let Ok((mut bg, mut border, track_children)) = q_tracks.get_mut(child) {
                if bg.0 != track_bg {
                    bg.0 = track_bg;
                }
                let next_border = BorderColor::all(track_border);
                if *border != next_border {
                    *border = next_border;
                }
                for knob_ent in track_children.iter() {
                    if let Ok((mut knob_node, mut knob_color)) = q_knobs.get_mut(knob_ent) {
                        if knob_node.left != knob_left {
                            knob_node.left = knob_left;
                        }
                        if knob_color.0 != knob_bg {
                            knob_color.0 = knob_bg;
                        }
                    }
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PetalsPlugin;

    #[test]
    fn petals_switch_slides_knob_and_updates_track_on_checked() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PetalsPlugin,
        ));
        let ent = app
            .world_mut()
            .spawn_scene(bsn! {
                @PetalsSwitch {
                    @align_trailing: true,
                    @caption: bsn! { Text("Soft Word Wrap") },
                }
            })
            .expect("spawn PetalsSwitch")
            .id();
        app.update();

        let track_ent = app.world().get::<Children>(ent).unwrap()[0];
        let knob_ent = app.world().get::<Children>(track_ent).unwrap()[0];
        assert_eq!(app.world().get::<Node>(knob_ent).unwrap().left, px(2.0));

        app.world_mut().entity_mut(ent).insert(Checked);
        app.update();
        let palette = *app.world().resource::<PetalsPalette>();
        assert_eq!(app.world().get::<Node>(knob_ent).unwrap().left, px(18.0));
        assert_eq!(app.world().get::<BackgroundColor>(track_ent).unwrap().0, palette.accent);

        app.world_mut().entity_mut(ent).remove::<Checked>();
        app.update();
        assert_eq!(app.world().get::<Node>(knob_ent).unwrap().left, px(2.0));
    }
}
