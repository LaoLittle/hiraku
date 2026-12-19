use crate::prelude::*;
use crate::{
    BoundaryPolicy, CollapsibleSection, ContextMenuActionSelected, ContextMenuItem,
    ContextMenuRow, ContextMenuSeparator, DropdownOption, DropdownRow, DropdownSpec, FormRowLayout,
    InlineNoticeSpec, NoticeSeverity, OverlayDismissReason, OverlayDismissed, OverlayStack,
    PetalsPlugin, PillTone, PopoverPlacement, ScrollAxis, ScrollContainer, ScrollExtent,
    SectionToggled, SegmentOption, SegmentSelected, VIEWPORT_MARGIN, ValidationState,
    clamp_overlay, compute_popover_position, spawn_anchored_popover, spawn_collapsible_section,
    spawn_context_menu, spawn_dropdown_overlay, spawn_form_row, spawn_segmented_chips,
    update_validation,
};
use bevy::{
    app::Propagate,
    camera::NormalizedRenderTarget,
    input::{mouse::MouseScrollUnit, touch::TouchPhase},
    picking::{
        backend::HitData,
        events::{Pointer, PointerOut, PointerOver, PointerScroll},
        hover::Hovered,
        pointer::{Location, PointerId},
    },
    prelude::*,
    text::{EditableText, TextCursorStyle, TextReadWriteMode},
    ui::{Checked, InteractionDisabled, Pressed, UiTransform},
    ui_widgets::{Activate, ValueChange},
    window::{PrimaryWindow, RequestRedraw},
};

fn test_app() -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        PetalsPlugin,
    ))
    .init_asset::<Font>()
    .init_resource::<ButtonInput<KeyCode>>();
    app
}

#[test]
fn petals_scene_components_spawn_and_sync_widget_styles() {
    let mut app = test_app();

    let badge = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsBadge {
                @label: "Bytecode",
                @icon: {Some(Icon::Zap)},
                @tone: PillTone::Accent,
                @mono: true,
            }
        })
        .expect("spawn PetalsBadge")
        .id();

    let notice = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsNotice {
                @severity: NoticeSeverity::Warning,
                @title: {Some("Heads up".to_string())},
                @message: "Missing fallback asset",
            }
        })
        .expect("spawn PetalsNotice")
        .id();

    let card = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsSectionCard {
                @title: "Build",
                @icon: {Some(Icon::Package)},
                @subtitle: {Some("Output options".to_string())},
            }
        })
        .expect("spawn PetalsSectionCard")
        .id();

    let chip = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsChip {
                @label: "Dark",
                @selected: true,
            }
        })
        .expect("spawn PetalsChip")
        .id();

    app.update();
    let palette = *app.world().resource::<PetalsPalette>();
    assert_eq!(app.world().get::<BackgroundColor>(badge).unwrap().0, palette.pill);
    assert_eq!(
        app.world().get::<InlineNoticeSpec>(notice).unwrap().severity,
        NoticeSeverity::Warning
    );
    assert_eq!(app.world().get::<BackgroundColor>(notice).unwrap().0, palette.warning);
    assert_eq!(app.world().get::<BackgroundColor>(card).unwrap().0, palette.card);
    assert_eq!(app.world().get::<BackgroundColor>(chip).unwrap().0, palette.selected);

    // Updating PetalsPalette reactively re-paints every WidgetStyle entity on the next frame.
    let custom_card = Color::srgb(0.95, 0.96, 0.98);
    app.world_mut().resource_mut::<PetalsPalette>().card = custom_card;
    app.update();
    assert_eq!(app.world().get::<BackgroundColor>(card).unwrap().0, custom_card);
}

#[test]
fn collapsible_section_toggles_body_and_emits_event() {
    #[derive(Resource, Default)]
    struct Toggles(Vec<bool>);

    let mut app = test_app();
    app.init_resource::<Toggles>();
    let root = app.world_mut().spawn(Node::default()).id();
    let parts = spawn_collapsible_section(app.world_mut(), root, "advanced", "Advanced", false);
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<SectionToggled>, mut log: ResMut<Toggles>| {
            log.0.push(ev.expanded);
        },
    );

    assert_eq!(
        app.world().get::<Node>(parts.body).unwrap().display,
        Display::None
    );

    app.world_mut().trigger(Activate {
        entity: parts.header,
    });
    app.update();

    assert!(app.world().get::<CollapsibleSection>(parts.root).unwrap().expanded);
    assert_eq!(
        app.world().get::<Node>(parts.body).unwrap().display,
        Display::Flex
    );
    assert_eq!(app.world().resource::<Toggles>().0, vec![true]);
}

#[test]
fn segmented_chips_select_and_emit_segment_selected() {
    #[derive(Resource, Default)]
    struct Picked(Vec<String>);

    let mut app = test_app();
    app.init_resource::<Picked>();
    let root = app.world_mut().spawn(Node::default()).id();
    let group = spawn_segmented_chips(
        app.world_mut(),
        root,
        "a",
        &[
            SegmentOption {
                id: "a".into(),
                label: "Alpha".into(),
                ..default()
            },
            SegmentOption {
                id: "b".into(),
                label: "Beta".into(),
                ..default()
            },
        ],
    );
    app.world_mut().entity_mut(group).observe(
        |ev: On<SegmentSelected>, mut picked: ResMut<Picked>| {
            picked.0.push(ev.selected_id.clone());
        },
    );

    let second = app.world().get::<Children>(group).unwrap()[1];
    app.world_mut().trigger(Activate { entity: second });
    app.update();

    assert_eq!(app.world().resource::<Picked>().0, vec!["b"]);
    assert_eq!(
        *app.world().get::<WidgetStyle>(second).unwrap(),
        WidgetStyle::chip(true)
    );
}

#[test]
fn form_row_updates_validation_and_scroll_container_clamps() {
    let mut app = test_app();
    let root = app.world_mut().spawn(Node::default()).id();
    let row = spawn_form_row(
        app.world_mut(),
        root,
        "Speed",
        FormRowLayout::Horizontal,
        Some("Playback multiplier"),
        false,
        &ValidationState::Valid,
    );
    assert_eq!(
        app.world().get::<Node>(row.badge).unwrap().display,
        Display::None
    );
    update_validation(app.world_mut(), row, &ValidationState::Error("Out of range".into()));
    assert_eq!(
        app.world().get::<Node>(row.badge).unwrap().display,
        Display::Flex
    );
    assert_eq!(app.world().get::<Text>(row.badge).unwrap().0, "Out of range");

    // Verify clamped vertical ScrollContainer.
    let w = app.world_mut();
    w.register_component::<Window>();
    let scroller = w
        .spawn((
            ChildOf(root),
            ScrollContainer {
                axis: ScrollAxis::Vertical,
                boundary: BoundaryPolicy::Contain,
                extent: ScrollExtent::Explicit(Vec2::new(0.0, 20.0)),
            },
        ))
        .id();
    w.trigger(PointerScroll {
        entity: scroller,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 200,
                    height: 200,
                },
                position: Vec2::ZERO,
            },
        ),
        unit: MouseScrollUnit::Pixel,
        x: 0.0,
        y: -50.0,
        hit: HitData::new(scroller, 0.0, None, None),
        phase: TouchPhase::Moved,
    });
    assert_eq!(w.get::<ScrollPosition>(scroller).unwrap().y, 20.0);
}

#[test]
fn overlays_popover_context_menu_and_dropdown_work_standalone() {
    #[derive(Resource, Default)]
    struct Events {
        actions: Vec<String>,
        dismissed: Vec<(Entity, OverlayDismissReason)>,
    }

    let mut app = test_app();
    app.init_resource::<Events>()
        .add_observer(|ev: On<OverlayDismissed>, mut log: ResMut<Events>| {
            log.dismissed.push((ev.entity, ev.reason));
        });

    let root = app.world_mut().spawn(Node::default()).id();
    app.world_mut().spawn((Window::default(), PrimaryWindow));

    let pos = compute_popover_position(
        Rect::new(290.0, 210.0, 310.0, 230.0),
        Vec2::splat(100.0),
        Vec2::new(320.0, 240.0),
        PopoverPlacement::BottomStart,
        4.0,
    );
    assert_eq!(pos, Vec2::new(210.0, 106.0));
    let clamped = clamp_overlay(pos, Vec2::splat(800.0), Vec2::new(320.0, 240.0));
    assert_eq!(clamped.max, Vec2::new(320.0, 240.0) - Vec2::splat(VIEWPORT_MARGIN));

    let popover = spawn_anchored_popover(
        app.world_mut(),
        root,
        Vec2::splat(120.0),
        PopoverPlacement::BottomStart,
        4.0,
    );
    let menu = spawn_context_menu(
        app.world_mut(),
        popover.panel,
        Vec2::splat(16.0),
        vec![
            ContextMenuItem::Action {
                id: "copy".into(),
                label: "Copy".into(),
                shortcut: Some("Cmd+C".into()),
                icon: Some(Icon::Copy),
                disabled: false,
                danger: false,
            },
            ContextMenuItem::Separator,
        ],
    );
    app.world_mut().entity_mut(menu.root).observe(
        |ev: On<ContextMenuActionSelected>, mut log: ResMut<Events>| {
            log.actions.push(ev.action_id.clone());
        },
    );

    let children = app.world().get::<Children>(menu.panel).unwrap().to_vec();
    assert_eq!(children.len(), 2);
    assert!(app.world().get::<ContextMenuRow>(children[0]).is_some());
    assert!(app.world().get::<ContextMenuSeparator>(children[1]).is_some());

    // Hover highlight + clear.
    let loc = Location {
        target: NormalizedRenderTarget::None {
            width: 800,
            height: 600,
        },
        position: Vec2::splat(20.0),
    };
    app.world_mut().trigger(PointerOver {
        entity: children[0],
        pointer: Pointer::new(PointerId::Mouse, loc.clone()),
        hit: HitData::new(children[0], 0.0, None, None),
    });
    assert_eq!(
        app.world().get::<BackgroundColor>(children[0]).unwrap().0,
        PetalsPalette::dark().hover
    );
    app.world_mut().trigger(PointerOut {
        entity: children[0],
        pointer: Pointer::new(PointerId::Mouse, loc),
        hit: HitData::new(children[0], 0.0, None, None),
    });
    assert_eq!(
        app.world().get::<BackgroundColor>(children[0]).unwrap().0,
        Color::NONE
    );

    // Activating the menu action emits action + dismisses menu via SelectionMade.
    app.world_mut().trigger(Activate { entity: children[0] });
    app.update();
    assert_eq!(app.world().resource::<Events>().actions, vec!["copy"]);
    assert_eq!(app.world().resource::<OverlayStack>().top(), Some(popover.root));

    // Pressing Escape dismisses the remaining popover.
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    assert!(app.world().resource::<OverlayStack>().entries.is_empty());

    // Dropdown spawns rows cleanly and omits filter below threshold.
    let dd = spawn_dropdown_overlay(
        app.world_mut(),
        root,
        DropdownSpec {
            options: vec![
                DropdownOption {
                    id: "one".into(),
                    label: "One".into(),
                    ..default()
                },
                DropdownOption {
                    id: "two".into(),
                    label: "Two".into(),
                    ..default()
                },
            ],
            ..default()
        },
    );
    assert!(dd.filter.is_none());
    let mut q_rows = app.world_mut().query::<&DropdownRow>();
    assert_eq!(q_rows.iter(app.world()).count(), 2);
}

#[test]
fn petals_buttons_and_text_inputs_sync_states_and_theme() {
    let mut app = test_app();

    let btn = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsButton {
                @caption: bsn! { @{petals_caption("Save")} },
                @variant: PetalsButtonVariant::Primary,
            }
        })
        .expect("spawn PetalsButton")
        .id();

    let tool_btn = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsToolButton {
                @caption: bsn! { @{petals_button_icon(Icon::Save, 14.0)} },
                @variant: PetalsButtonVariant::Plain,
            }
        })
        .expect("spawn PetalsToolButton")
        .id();

    let input_box = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsTextInputContainer {
                @accent_border: true,
            }
            Children [
                @PetalsTextInput
            ]
        })
        .expect("spawn PetalsTextInputContainer")
        .id();
    let input_ent = app.world().get::<Children>(input_box).unwrap()[0];

    app.update();
    let palette = *app.world().resource::<PetalsPalette>();
    assert_eq!(app.world().get::<BackgroundColor>(btn).unwrap().0, palette.accent);
    assert_eq!(
        app.world().get::<Propagate<TextColor>>(btn).unwrap().0.0,
        palette.button_primary_text
    );
    assert_eq!(app.world().get::<BackgroundColor>(tool_btn).unwrap().0, Color::NONE);
    assert_eq!(
        app.world().get::<BackgroundColor>(input_box).unwrap().0,
        palette.input_bg
    );
    assert!(app.world().get::<EditableText>(input_ent).is_some());
    assert_eq!(
        app.world().get::<TextCursorStyle>(input_ent).unwrap().color,
        palette.input_cursor
    );

    // Hover & press states update reactively.
    app.world_mut().entity_mut(tool_btn).insert(Hovered(true));
    app.update();
    assert_eq!(
        app.world().get::<BackgroundColor>(tool_btn).unwrap().0,
        palette.button_plain_hover
    );
    app.world_mut().entity_mut(btn).insert(Pressed);
    app.update();
    assert_eq!(
        app.world().get::<BackgroundColor>(btn).unwrap().0,
        palette.accent_pressed
    );

    // Disabling text input flips TextReadWriteMode to ReadOnly, and removing restores Editable.
    app.world_mut().entity_mut(input_ent).insert(InteractionDisabled);
    app.update();
    assert_eq!(
        *app.world().get::<TextReadWriteMode>(input_ent).unwrap(),
        TextReadWriteMode::ReadOnly
    );
    app.world_mut()
        .entity_mut(input_ent)
        .remove::<InteractionDisabled>();
    app.update();
    assert_eq!(
        *app.world().get::<TextReadWriteMode>(input_ent).unwrap(),
        TextReadWriteMode::Editable
    );

    // Palette theme switch updates button & input colors on the very next frame.
    let bright_btn = Color::srgb(0.90, 0.91, 0.94);
    let bright_input = Color::srgb(0.99, 0.99, 1.0);
    {
        let mut p = app.world_mut().resource_mut::<PetalsPalette>();
        p.accent_pressed = bright_btn;
        p.input_bg = bright_input;
    }
    app.update();
    assert_eq!(app.world().get::<BackgroundColor>(btn).unwrap().0, bright_btn);
    assert_eq!(
        app.world().get::<BackgroundColor>(input_box).unwrap().0,
        bright_input
    );
}

#[test]
fn petals_disclosure_and_collapsible_animate_and_emit_toggled() {
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    #[derive(Resource, Default)]
    struct ToggleLog(Vec<bool>);

    let mut app = test_app();
    app.add_message::<RequestRedraw>()
        .init_resource::<ToggleLog>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            50,
        )));

    let disclosure = app
        .world_mut()
        .spawn_scene(bsn! { @PetalsDisclosureToggle })
        .expect("spawn PetalsDisclosureToggle")
        .id();

    let collapsible = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsCollapsible {
                @title: "UASTC Options",
                @expanded: false,
                @body: bsn_list! {
                    Text("Inner Option")
                },
            }
        })
        .expect("spawn PetalsCollapsible")
        .id();

    app.world_mut().entity_mut(collapsible).observe(
        |ev: On<PetalsCollapsibleToggled>, mut log: ResMut<ToggleLog>| {
            log.0.push(ev.expanded);
        },
    );

    app.update();
    let header = app.world().get::<Children>(collapsible).unwrap()[0];
    let clip = app.world().get::<Children>(collapsible).unwrap()[1];
    let content = app.world().get::<Children>(clip).unwrap()[0];

    // Starts collapsed: 0px height and hidden visibility.
    assert!(!app.world().get::<PetalsCollapsibleState>(collapsible).unwrap().expanded);
    assert_eq!(app.world().get::<Node>(clip).unwrap().height, px(0.0));
    assert_eq!(*app.world().get::<Visibility>(clip).unwrap(), Visibility::Hidden);

    // Seed a realistic measured content height so interpolation can be verified without full Taffy.
    app.world_mut().get_mut::<ComputedNode>(content).unwrap().size = Vec2::new(260.0, 100.0);

    // Toggle header via ValueChange<bool> and advance half the animation duration (~80ms).
    app.world_mut().trigger(ValueChange {
        source: header,
        value: true,
        is_final: true,
    });
    app.world_mut().entity_mut(disclosure).insert(Checked);
    app.update();

    assert_eq!(app.world().resource::<ToggleLog>().0, vec![true]);
    let mid_state = *app.world().get::<PetalsCollapsibleState>(collapsible).unwrap();
    assert!(mid_state.expanded);
    assert!(mid_state.progress > 0.0 && mid_state.progress < 1.0);
    assert_eq!(*app.world().get::<Visibility>(clip).unwrap(), Visibility::Inherited);
    assert!(matches!(app.world().get::<Node>(clip).unwrap().height, Val::Px(h) if h > 0.0 && h < 100.0));

    // Advance several 50ms ticks until animation settles to Val::Auto and full 90° chevron rotation.
    for _ in 0..5 {
        app.update();
    }
    let done_state = *app.world().get::<PetalsCollapsibleState>(collapsible).unwrap();
    assert!((done_state.progress - 1.0).abs() < 1e-4);
    assert_eq!(app.world().get::<Node>(clip).unwrap().height, Val::Auto);
    let glyph_wrap = app.world().get::<Children>(disclosure).unwrap()[0];
    let rot = app.world().get::<UiTransform>(glyph_wrap).unwrap().rotation;
    assert!((rot.as_radians() - std::f32::consts::FRAC_PI_2).abs() < 1e-3);
}
