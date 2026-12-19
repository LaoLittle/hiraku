//! [`PetalsDisclosureToggle`] and [`PetalsCollapsible`] — animated disclosure toggle and
//! visually grouped collapsible panel built on `bevy_ui_widgets::Checkbox`.
//!
//! Features:
//! - Smooth cubic ease-out chevron rotation (`0° → 90°`), height reveal, and subtle slide-in.
//! - Automatic [`RequestRedraw`] while animating so reactive desktop loops animate smoothly.
//! - Clear visual containment of expanded controls via an indented inset panel with a left accent rail.

use std::f32::consts::FRAC_PI_2;

use bevy::{
    feathers::constants::fonts,
    input_focus::tab_navigation::TabIndex,
    math::Rot2,
    picking::{cursor::EntityCursor, hover::Hovered},
    prelude::*,
    text::{FontSize, FontSourceTemplate},
    ui::{Checked, InteractionDisabled, UiSystems, UiTransform},
    ui_widgets::{Checkbox, ValueChange},
    window::{RequestRedraw, SystemCursorIcon},
};

use crate::{
    icons::{Icon, LucideIconGlyph, PETALS_LUCIDE_FONT},
    theme::{PetalsPalette, PetalsThemeManaged, PetalsThemeSystems},
};

const DISCLOSURE_ANIM_SECS: f32 = 0.16;
const COLLAPSIBLE_TOP_GAP: f32 = 4.0;
const COLLAPSIBLE_SLIDE_OFFSET: f32 = 5.0;

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    1.0 - (1.0 - clamped).powi(3)
}

/// Standalone rotating chevron disclosure toggle `SceneComponent` (modeled after
/// `FeathersDisclosureToggle`).
///
/// Emits [`ValueChange<bool>`] on activation and animates its chevron smoothly when
/// [`Checked`] is added or removed.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct PetalsDisclosureToggle;

#[derive(Component, Default, Clone, Copy)]
struct DisclosureToggleAnim {
    progress: f32,
    initialized: bool,
}

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct DisclosureToggleGlyph;

impl PetalsDisclosureToggle {
    /// Builds the declarative `Scene` for [`PetalsDisclosureToggle`].
    pub fn scene() -> impl Scene {
        let icon_str = String::from(Icon::ChevronRight.unicode());
        let initial_color = PetalsPalette::default().text_muted;
        bsn! {
            Node {
                width: px(16),
                height: px(16),
                display: Display::Flex,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                border_radius: BorderRadius::all(px(3)),
            }
            PetalsDisclosureToggle
            Checkbox
            Hovered
            TabIndex(0)
            EntityCursor::System(SystemCursorIcon::Pointer)
            PetalsThemeManaged
            BackgroundColor({Color::NONE})
            Children [
                Node {
                    width: px(12),
                    height: px(12),
                    display: Display::Flex,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                }
                UiTransform::default()
                DisclosureToggleGlyph
                Pickable::IGNORE
                Children [
                    Text(icon_str)
                    TextFont {
                        font: FontSourceTemplate::Handle(PETALS_LUCIDE_FONT),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor(initial_color)
                    LucideIconGlyph
                    PetalsThemeManaged
                    Pickable::IGNORE
                ]
            ]
        }
    }
}

/// Emitted on a [`PetalsCollapsible`] root entity whenever the user toggles it open or closed.
#[derive(EntityEvent, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PetalsCollapsibleToggled {
    #[event_target]
    pub entity: Entity,
    pub expanded: bool,
}

/// Runtime state and animation progress attached to every [`PetalsCollapsible`] root.
///
/// Hosts may mutate `expanded` programmatically; the animation system smoothly transitions
/// the panel height, chevron rotation, and content visibility.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct PetalsCollapsibleState {
    pub expanded: bool,
    pub progress: f32,
    last_measured_height: f32,
}

impl PetalsCollapsibleState {
    pub fn new(expanded: bool) -> Self {
        Self {
            expanded,
            progress: if expanded { 1.0 } else { 0.0 },
            last_measured_height: 0.0,
        }
    }
}

/// Animated collapsible section `SceneComponent` usable declaratively in `bsn!`:
///
/// ```ignore
/// @PetalsCollapsible {
///     @title: "UASTC Options",
///     @expanded: false,
///     @body: bsn_list! { ... },
/// }
/// ```
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsCollapsibleProps)]
#[reflect(Component, Default, Clone)]
pub struct PetalsCollapsible;

/// Properties for [`PetalsCollapsible`].
pub struct PetalsCollapsibleProps {
    /// Header label displayed next to the rotating disclosure chevron.
    pub title: String,
    /// Whether the panel starts expanded.
    pub expanded: bool,
    /// Optional right-aligned summary or badge rendered inside the disclosure header.
    pub trailing: Box<dyn SceneList>,
    /// Content rendered inside the visually grouped inset container when expanded.
    pub body: Box<dyn SceneList>,
}

impl Default for PetalsCollapsibleProps {
    fn default() -> Self {
        Self {
            title: String::new(),
            expanded: false,
            trailing: Box::new(bsn_list! {}),
            body: Box::new(bsn_list! {}),
        }
    }
}

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct PetalsCollapsibleHeader;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct PetalsCollapsibleChevron;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct PetalsCollapsibleChevronGlyph;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct PetalsCollapsibleTitle;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct PetalsCollapsibleClip;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct PetalsCollapsibleContent;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct PetalsCollapsibleRail;

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct PetalsCollapsiblePanel;

impl PetalsCollapsible {
    /// Builds the declarative `Scene` for [`PetalsCollapsible`].
    pub fn scene(props: PetalsCollapsibleProps) -> impl Scene {
        let expanded = props.expanded;
        let palette = PetalsPalette::default();
        let chevron_str = String::from(Icon::ChevronRight.unicode());
        let title_text = props.title;
        let initial_height = if expanded { Val::Auto } else { px(0.0) };
        let initial_margin = if expanded {
            UiRect::top(px(COLLAPSIBLE_TOP_GAP))
        } else {
            UiRect::ZERO
        };
        let initial_visibility = if expanded {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        let initial_rotation = if expanded {
            Rot2::radians(FRAC_PI_2)
        } else {
            Rot2::IDENTITY
        };
        let initial_icon_color = if expanded {
            palette.text_accent
        } else {
            palette.text_muted
        };
        let initial_title_color = if expanded {
            palette.text_primary
        } else {
            palette.text_muted
        };

        bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
            }
            PetalsCollapsible
            PetalsCollapsibleState::new(expanded)
            Children [
                // Clickable disclosure header
                Node {
                    width: percent(100),
                    height: px(24),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(6)),
                    column_gap: px(6),
                    border_radius: BorderRadius::all(px(4)),
                }
                PetalsCollapsibleHeader
                Checkbox
                Hovered
                TabIndex(0)
                EntityCursor::System(SystemCursorIcon::Pointer)
                PetalsThemeManaged
                BackgroundColor({Color::NONE})
                on(on_collapsible_header_changed)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                    }
                    Pickable::IGNORE
                    Children [
                        Node {
                            width: px(12),
                            height: px(12),
                            display: Display::Flex,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::Center,
                        }
                        PetalsCollapsibleChevron
                        UiTransform {
                            rotation: initial_rotation,
                        }
                        Pickable::IGNORE
                        Children [
                            Text(chevron_str)
                            TextFont {
                                font: FontSourceTemplate::Handle(PETALS_LUCIDE_FONT),
                                font_size: FontSize::Px(11.5),
                            }
                            TextColor(initial_icon_color)
                            LucideIconGlyph
                            PetalsCollapsibleChevronGlyph
                            PetalsThemeManaged
                            Pickable::IGNORE
                        ]
                        --
                        Text(title_text)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor(initial_title_color)
                        PetalsCollapsibleTitle
                        PetalsThemeManaged
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Pickable::IGNORE
                    Children [
                        {props.trailing}
                    ]
                ]
                --
                // Animated height-clipping wrapper
                Node {
                    width: percent(100),
                    height: initial_height,
                    margin: initial_margin,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::clip(),
                }
                PetalsCollapsibleClip
                initial_visibility
                Children [
                    // Indented grouped container with left accent rail + inset surface
                    Node {
                        width: percent(100),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Stretch,
                        padding: UiRect::left(px(6)),
                    }
                    PetalsCollapsibleContent
                    UiTransform::default()
                    Children [
                        Node {
                            width: px(2.5),
                            flex_shrink: 0.0,
                            border_radius: BorderRadius::left(px(4)),
                        }
                        PetalsCollapsibleRail
                        PetalsThemeManaged
                        BackgroundColor({palette.accent.with_alpha(0.75)})
                        Pickable::IGNORE
                        --
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_width: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect {
                                left: px(9),
                                right: px(8),
                                top: px(7),
                                bottom: px(7),
                            },
                            row_gap: px(7),
                            border: UiRect {
                                left: px(0),
                                right: px(1),
                                top: px(1),
                                bottom: px(1),
                            },
                            border_radius: BorderRadius::right(px(5)),
                        }
                        PetalsCollapsiblePanel
                        PetalsThemeManaged
                        BackgroundColor({palette.card})
                        BorderColor::all(palette.border_card)
                        Children [
                            {props.body}
                        ]
                    ]
                ]
            ]
        }
    }
}

fn on_collapsible_header_changed(
    ev: On<ValueChange<bool>>,
    q_parent: Query<&ChildOf, With<PetalsCollapsibleHeader>>,
    mut q_root: Query<&mut PetalsCollapsibleState, With<PetalsCollapsible>>,
    mut commands: Commands,
) {
    let Ok(parent) = q_parent.get(ev.source) else {
        return;
    };
    let root = parent.parent();
    let Ok(mut state) = q_root.get_mut(root) else {
        return;
    };
    state.expanded = ev.value;
    if ev.value {
        commands.entity(ev.source).insert(Checked);
    } else {
        commands.entity(ev.source).remove::<Checked>();
    }
    commands.trigger(PetalsCollapsibleToggled {
        entity: root,
        expanded: ev.value,
    });
}

pub(super) struct PetalsDisclosurePlugin;

impl Plugin for PetalsDisclosurePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (
                update_disclosure_toggles,
                animate_and_style_collapsibles,
            )
                .in_set(PetalsThemeSystems::ApplyWidgetStyles)
                .before(UiSystems::Prepare),
        );
    }
}

#[allow(clippy::type_complexity)]
fn update_disclosure_toggles(
    time: Option<Res<Time>>,
    palette: Res<PetalsPalette>,
    mut redraw: Option<MessageWriter<RequestRedraw>>,
    mut q_toggles: Query<
        (
            Entity,
            Has<Checked>,
            Has<InteractionDisabled>,
            &Hovered,
            &mut BackgroundColor,
            Option<&mut DisclosureToggleAnim>,
            &Children,
        ),
        With<PetalsDisclosureToggle>,
    >,
    mut q_glyph_wrap: Query<(&mut UiTransform, &Children), With<DisclosureToggleGlyph>>,
    mut q_glyph_color: Query<&mut TextColor>,
    mut commands: Commands,
) {
    let dt = time.as_deref().map_or(0.0, Time::delta_secs).min(0.05);
    let step = if dt > 0.0 { dt / DISCLOSURE_ANIM_SECS } else { 0.0 };
    let mut animating = false;

    for (entity, checked, disabled, hovered, mut bg, anim_opt, children) in &mut q_toggles {
        let target = if checked { 1.0 } else { 0.0 };
        let progress = if let Some(mut anim) = anim_opt {
            if !anim.initialized {
                anim.progress = target;
                anim.initialized = true;
            } else if (anim.progress - target).abs() > f32::EPSILON {
                if step > 0.0 {
                    if anim.progress < target {
                        anim.progress = (anim.progress + step).min(target);
                    } else {
                        anim.progress = (anim.progress - step).max(target);
                    }
                } else {
                    anim.progress = target;
                }
                if (anim.progress - target).abs() > f32::EPSILON {
                    animating = true;
                }
            }
            anim.progress
        } else {
            commands.entity(entity).insert(DisclosureToggleAnim {
                progress: target,
                initialized: true,
            });
            target
        };

        let next_bg = if !disabled && hovered.0 {
            palette.button_plain_hover
        } else {
            Color::NONE
        };
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }

        let next_icon_color = if disabled {
            palette.button_text_disabled
        } else if checked || hovered.0 {
            palette.text_primary
        } else {
            palette.text_muted
        };

        let angle = FRAC_PI_2 * ease_out_cubic(progress);
        for child in children.iter() {
            if let Ok((mut transform, glyph_children)) = q_glyph_wrap.get_mut(child) {
                let next_rot = Rot2::radians(angle);
                if transform.rotation != next_rot {
                    transform.rotation = next_rot;
                }
                for glyph_ent in glyph_children.iter() {
                    if let Ok(mut color) = q_glyph_color.get_mut(glyph_ent)
                        && color.0 != next_icon_color
                    {
                        color.0 = next_icon_color;
                    }
                }
                break;
            }
        }
    }

    if animating && let Some(writer) = redraw.as_mut() {
        writer.write(RequestRedraw);
    }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn animate_and_style_collapsibles(
    time: Option<Res<Time>>,
    palette: Res<PetalsPalette>,
    mut redraw: Option<MessageWriter<RequestRedraw>>,
    mut q_roots: Query<(Entity, &mut PetalsCollapsibleState, &Children), With<PetalsCollapsible>>,
    mut q_headers: Query<
        (Has<Checked>, &Hovered, &mut BackgroundColor, &Children),
        (
            With<PetalsCollapsibleHeader>,
            Without<PetalsCollapsibleRail>,
            Without<PetalsCollapsiblePanel>,
        ),
    >,
    q_left_rows: Query<&Children, Without<PetalsCollapsibleHeader>>,
    mut q_chevrons: Query<(&mut UiTransform, &Children), (With<PetalsCollapsibleChevron>, Without<PetalsCollapsibleContent>)>,
    mut q_chevron_glyphs: Query<&mut TextColor, (With<PetalsCollapsibleChevronGlyph>, Without<PetalsCollapsibleTitle>)>,
    mut q_titles: Query<&mut TextColor, (With<PetalsCollapsibleTitle>, Without<PetalsCollapsibleChevronGlyph>)>,
    mut q_clips: Query<
        (&mut Node, &mut Visibility, &Children),
        (With<PetalsCollapsibleClip>, Without<PetalsCollapsibleContent>),
    >,
    mut q_contents: Query<
        (&ComputedNode, &mut UiTransform, &Children),
        (With<PetalsCollapsibleContent>, Without<PetalsCollapsibleChevron>),
    >,
    mut q_rails: Query<
        &mut BackgroundColor,
        (
            With<PetalsCollapsibleRail>,
            Without<PetalsCollapsibleHeader>,
            Without<PetalsCollapsiblePanel>,
        ),
    >,
    mut q_panels: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (
            With<PetalsCollapsiblePanel>,
            Without<PetalsCollapsibleHeader>,
            Without<PetalsCollapsibleRail>,
        ),
    >,
    mut commands: Commands,
) {
    let dt = time.as_deref().map_or(0.0, Time::delta_secs).min(0.05);
    let step = if dt > 0.0 { dt / DISCLOSURE_ANIM_SECS } else { 0.0 };
    let mut animating = false;

    for (_root, mut state, root_children) in &mut q_roots {
        let target = if state.expanded { 1.0 } else { 0.0 };
        if (state.progress - target).abs() > f32::EPSILON {
            if step > 0.0 {
                if state.progress < target {
                    state.progress = (state.progress + step).min(target);
                } else {
                    state.progress = (state.progress - step).max(target);
                }
            } else {
                state.progress = target;
            }
            if (state.progress - target).abs() > f32::EPSILON {
                animating = true;
            }
        }
        let ease = ease_out_cubic(state.progress);

        for child in root_children.iter() {
            // 1. Header hover highlight, Checked sync, chevron rotation & title ink
            if let Ok((checked, hovered, mut bg, header_children)) = q_headers.get_mut(child) {
                if state.expanded && !checked {
                    commands.entity(child).insert(Checked);
                } else if !state.expanded && checked {
                    commands.entity(child).remove::<Checked>();
                }
                let next_bg = if hovered.0 {
                    palette.button_plain_hover
                } else {
                    Color::NONE
                };
                if bg.0 != next_bg {
                    bg.0 = next_bg;
                }

                let chevron_color = if state.expanded || hovered.0 {
                    palette.text_accent
                } else {
                    palette.text_muted
                };
                let title_color = if state.expanded || hovered.0 {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                let next_rot = Rot2::radians(FRAC_PI_2 * ease);

                for hchild in header_children.iter() {
                    if let Ok(left_children) = q_left_rows.get(hchild) {
                        for lc in left_children.iter() {
                            if let Ok((mut chevron_tf, chev_children)) = q_chevrons.get_mut(lc) {
                                if chevron_tf.rotation != next_rot {
                                    chevron_tf.rotation = next_rot;
                                }
                                for gc in chev_children.iter() {
                                    if let Ok(mut c) = q_chevron_glyphs.get_mut(gc)
                                        && c.0 != chevron_color
                                    {
                                        c.0 = chevron_color;
                                    }
                                }
                            } else if let Ok(mut title_tc) = q_titles.get_mut(lc)
                                && title_tc.0 != title_color
                            {
                                title_tc.0 = title_color;
                            }
                        }
                    }
                }
            }

            // 2. Animated height clip + content slide + inset panel palette sync
            if let Ok((mut clip_node, mut clip_vis, clip_children)) = q_clips.get_mut(child) {
                for content_ent in clip_children.iter() {
                    if let Ok((computed, mut content_tf, content_children)) =
                        q_contents.get_mut(content_ent)
                    {
                        let measured = computed.size().y * computed.inverse_scale_factor;
                        if measured > 0.5 {
                            state.last_measured_height = measured;
                        }
                        let slide_y = -COLLAPSIBLE_SLIDE_OFFSET * (1.0 - ease);
                        let next_translation = Val2::new(px(0.0), px(slide_y));
                        if content_tf.translation != next_translation {
                            content_tf.translation = next_translation;
                        }

                        // Sync rail & inset panel colors to active PetalsPalette.
                        let rail_color = palette.accent.with_alpha(0.75);
                        let panel_border = BorderColor::all(palette.border_card);
                        for inner in content_children.iter() {
                            if let Ok(mut rail_bg) = q_rails.get_mut(inner) {
                                if rail_bg.0 != rail_color {
                                    rail_bg.0 = rail_color;
                                }
                            } else if let Ok((mut panel_bg, mut panel_bdr)) =
                                q_panels.get_mut(inner)
                            {
                                if panel_bg.0 != palette.card {
                                    panel_bg.0 = palette.card;
                                }
                                if *panel_bdr != panel_border {
                                    *panel_bdr = panel_border;
                                }
                            }
                        }
                    }
                }

                let next_height = if state.progress <= f32::EPSILON {
                    px(0.0)
                } else if state.progress >= 1.0 - f32::EPSILON {
                    Val::Auto
                } else if state.last_measured_height > 0.5 {
                    px(state.last_measured_height * ease)
                } else {
                    // Fallback on the very first frame before Taffy measures the content:
                    // keep animating and switch to Auto once measured on next frame.
                    animating = true;
                    Val::Auto
                };
                if clip_node.height != next_height {
                    clip_node.height = next_height;
                }

                let next_margin = if state.progress <= f32::EPSILON {
                    UiRect::ZERO
                } else {
                    UiRect::top(px(COLLAPSIBLE_TOP_GAP * ease))
                };
                if clip_node.margin != next_margin {
                    clip_node.margin = next_margin;
                }

                let next_vis = if state.progress <= f32::EPSILON {
                    Visibility::Hidden
                } else {
                    Visibility::Inherited
                };
                if *clip_vis != next_vis {
                    *clip_vis = next_vis;
                }
            }
        }
    }

    if animating && let Some(writer) = redraw.as_mut() {
        writer.write(RequestRedraw);
    }
}
