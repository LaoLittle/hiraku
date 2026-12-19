//! [`PetalsCheckbox`] — compact 16×16 rounded checkbox with a Lucide check glyph.
//!
//! Spawnable declaratively in `bsn!` via `:PetalsCheckbox { ... }` and reacts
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

use crate::{
    icons::{Icon, petals_icon},
    theme::{PetalsPalette, PetalsThemeManaged, PetalsThemeSystems},
};

/// Compact desktop checkbox `SceneComponent`.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsCheckboxProps)]
#[reflect(Component, Clone, Default)]
pub struct PetalsCheckbox;

/// Properties for [`PetalsCheckbox`].
pub struct PetalsCheckboxProps {
    /// Optional label content rendered beside the checkbox.
    pub caption: Box<dyn SceneList>,
    /// When `true`, renders the caption on the left and aligns the checkbox to the right edge
    /// (`width: 100%`, `justify_content: SpaceBetween`).
    pub align_trailing: bool,
}

impl Default for PetalsCheckboxProps {
    fn default() -> Self {
        Self {
            caption: Box::new(bsn_list! {}),
            align_trailing: false,
        }
    }
}

impl PetalsCheckbox {
    /// Builds the declarative `Scene` for [`PetalsCheckbox`].
    pub fn scene(props: PetalsCheckboxProps) -> impl Scene {
        let justify = if props.align_trailing {
            JustifyContent::SpaceBetween
        } else {
            JustifyContent::Start
        };
        let direction = if props.align_trailing {
            FlexDirection::RowReverse
        } else {
            FlexDirection::Row
        };
        let width = if props.align_trailing {
            percent(100)
        } else {
            Val::Auto
        };
        let gap = if props.align_trailing { px(8) } else { px(6) };

        bsn! {
            Node {
                width: width,
                display: Display::Flex,
                flex_direction: direction,
                align_items: AlignItems::Center,
                justify_content: justify,
                column_gap: gap,
            }
            Checkbox
            PetalsCheckboxFrame
            Hovered
            TabIndex(0)
            EntityCursor::System(SystemCursorIcon::Pointer)
            Children [
                Node {
                    width: px(16),
                    height: px(16),
                    flex_shrink: 0.0,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                PetalsCheckboxBox
                PetalsThemeManaged
                BackgroundColor({PetalsPalette::default().track_off})
                BorderColor::all(PetalsPalette::default().border_off)
                Pickable::IGNORE
                Children [
                    Node {
                        display: Display::None,
                    }
                    PetalsCheckboxMark
                    Pickable::IGNORE
                    Children [
                        @{petals_icon(Icon::Check, 11.0, Color::WHITE)}
                    ]
                ]
                --
                {props.caption}
            ]
        }
    }
}

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Clone, Default)]
struct PetalsCheckboxFrame;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Clone, Default)]
struct PetalsCheckboxBox;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Clone, Default)]
struct PetalsCheckboxMark;

pub(super) struct PetalsCheckboxPlugin;

impl Plugin for PetalsCheckboxPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            update_checkbox_styles
                .in_set(PetalsThemeSystems::ApplyWidgetStyles)
                .before(UiSystems::Prepare),
        );
    }
}

#[allow(clippy::type_complexity)]
fn update_checkbox_styles(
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
        With<PetalsCheckboxFrame>,
    >,
    q_changed: Query<
        Entity,
        (
            With<PetalsCheckboxFrame>,
            Or<(
                Added<PetalsCheckboxFrame>,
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
    mut q_boxes: Query<
        (&mut BackgroundColor, &mut BorderColor, &Children),
        With<PetalsCheckboxBox>,
    >,
    mut q_marks: Query<&mut Node, With<PetalsCheckboxMark>>,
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
        let (bg, border) = if checked {
            let fill = if pressed {
                palette.accent_pressed
            } else if hovered.0 {
                palette.accent_hover
            } else {
                palette.accent
            };
            (fill.with_alpha(fill.alpha() * alpha), fill.with_alpha(fill.alpha() * alpha))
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
            (fill.with_alpha(fill.alpha() * alpha), bdr.with_alpha(bdr.alpha() * alpha))
        };

        for child in children.iter() {
            if let Ok((mut box_bg, mut box_border, box_children)) = q_boxes.get_mut(child) {
                if box_bg.0 != bg {
                    box_bg.0 = bg;
                }
                let next_border = BorderColor::all(border);
                if *box_border != next_border {
                    *box_border = next_border;
                }
                let mark_display = if checked { Display::Flex } else { Display::None };
                for mark_ent in box_children.iter() {
                    if let Ok(mut mark_node) = q_marks.get_mut(mark_ent)
                        && mark_node.display != mark_display
                    {
                        mark_node.display = mark_display;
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
    use bevy::ui_widgets::ValueChange;

    #[test]
    fn petals_checkbox_syncs_checked_visuals_and_theme() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PetalsPlugin,
        ))
        .init_asset::<Font>();
        let ent = app
            .world_mut()
            .spawn_scene(bsn! {
                @PetalsCheckbox {
                    @align_trailing: true,
                    @caption: bsn! { Text("Enable UASTC") },
                }
            })
            .expect("spawn PetalsCheckbox")
            .id();
        app.update();

        // Initially unchecked: mark hidden.
        let box_ent = app.world().get::<Children>(ent).unwrap()[0];
        let mark_ent = app.world().get::<Children>(box_ent).unwrap()[0];
        assert_eq!(app.world().get::<Node>(mark_ent).unwrap().display, Display::None);

        // Insert Checked -> box switches to accent and mark becomes visible.
        app.world_mut().entity_mut(ent).insert(Checked);
        app.update();
        let palette = *app.world().resource::<PetalsPalette>();
        assert_eq!(app.world().get::<Node>(mark_ent).unwrap().display, Display::Flex);
        assert_eq!(app.world().get::<BackgroundColor>(box_ent).unwrap().0, palette.accent);

        // Removing Checked hides mark again.
        app.world_mut().entity_mut(ent).remove::<Checked>();
        app.update();
        assert_eq!(app.world().get::<Node>(mark_ent).unwrap().display, Display::None);

        // Triggering ValueChange<bool> works cleanly with observers.
        #[derive(Resource, Default)]
        struct Seen(Option<bool>);
        app.init_resource::<Seen>();
        app.world_mut().entity_mut(ent).observe(
            |ev: On<ValueChange<bool>>, mut seen: ResMut<Seen>| {
                seen.0 = Some(ev.value);
            },
        );
        app.world_mut().trigger(ValueChange {
            source: ent,
            value: true,
            is_final: true,
        });
        assert_eq!(app.world().resource::<Seen>().0, Some(true));
    }
}
