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

#[test]
fn scalar_drag_delta_math_formatting_modifiers_and_clamping() {
    use crate::{
        DRAG_THRESHOLD_PX, compute_scalar_drag_value, format_scalar_value, parse_scalar_text,
        scalar_modifier_multiplier, validate_scalar_text,
    };

    assert_eq!(DRAG_THRESHOLD_PX, 3.0);
    assert!((scalar_modifier_multiplier(true, false) - 0.1).abs() < 1e-12);
    assert!((scalar_modifier_multiplier(false, true) - 10.0).abs() < 1e-12);
    assert!((scalar_modifier_multiplier(false, false) - 1.0).abs() < 1e-12);
    assert!((scalar_modifier_multiplier(true, true) - 1.0).abs() < 1e-12);

    // Integer drag rounding & min/max clamping.
    assert_eq!(
        compute_scalar_drag_value(10.0, 14.6, false, Some(0.0), Some(255.0), Some(1.0), false, 6),
        25.0
    );
    assert_eq!(
        compute_scalar_drag_value(10.0, 400.0, false, Some(0.0), Some(255.0), Some(1.0), false, 6),
        255.0
    );
    assert_eq!(
        compute_scalar_drag_value(10.0, -50.0, false, Some(0.0), Some(255.0), Some(1.0), false, 6),
        0.0
    );
    assert_eq!(format_scalar_value(25.0, false, 0, 6), "25");

    // Float drag step quantization, Shift 0.1x fine precision, and zero IEEE-754 float noise.
    let noisy = 1.0_f64 + 0.1_f64 + 0.1_f64; // 1.2000000000000002 in binary float
    let stepped = compute_scalar_drag_value(1.0, noisy - 1.0, true, Some(0.0), Some(10.0), Some(0.1), false, 6);
    assert_eq!(format_scalar_value(stepped, true, 0, 6), "1.2");
    assert_eq!(format_scalar_value(-0.0, true, 0, 6), "0");
    assert_eq!(format_scalar_value(3.0, true, 1, 6), "3.0");

    // Shift fine precision subdivides 0.1 step down to 0.01 increments cleanly.
    let fine = compute_scalar_drag_value(1.2, 0.034, true, Some(0.0), Some(10.0), Some(0.1), true, 6);
    assert_eq!(format_scalar_value(fine, true, 0, 6), "1.23");

    // Validation & scientific notation parsing.
    assert_eq!(validate_scalar_text("-", true, None, None), ValidationState::Incomplete);
    assert_eq!(validate_scalar_text("1.5e-", true, None, None), ValidationState::Incomplete);
    assert_eq!(validate_scalar_text("1.5e-2", true, Some(0.0), Some(1.0)), ValidationState::Valid);
    assert_eq!(parse_scalar_text("1.5e-2", true), Some(0.015));
    assert!(matches!(
        validate_scalar_text("1.5", false, None, None),
        ValidationState::Error(_)
    ));
}

#[test]
fn scalar_input_click_vs_drag_threshold_escape_revert_and_axis_accents() {
    use crate::{
        DRAG_THRESHOLD_PX, PetalsScalarInputProps, ScalarEditCancelled, ScalarEditMode,
        ScalarPrefixAccent, ScalarValueChange, is_scalar_input_active, spawn_scalar_input,
        sync_scalar_input,
    };
    use bevy::{
        input_focus::InputFocus,
        picking::{
            events::{PointerDrag, PointerDragEnd, PointerDragStart, PointerPress, PointerRelease},
            pointer::PointerButton,
        },
    };

    #[derive(Resource, Default)]
    struct ScalarLog {
        changes: Vec<(f64, String, bool)>,
        cancelled: Vec<String>,
    }

    let mut app = test_app();
    app.init_resource::<ScalarLog>();
    let root = app.world_mut().spawn(Node::default()).id();

    let props = PetalsScalarInputProps::new("10", true)
        .with_range(Some(0.0), Some(100.0))
        .with_step(Some(0.5))
        .with_prefix("X")
        .with_axis_accent(ScalarPrefixAccent::X)
        .with_suffix("px");
    let parts = spawn_scalar_input(app.world_mut(), root, props);

    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<ScalarValueChange>, mut log: ResMut<ScalarLog>| {
            log.changes
                .push((ev.value, ev.formatted.clone(), ev.committed));
        },
    );
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<ScalarEditCancelled>, mut log: ResMut<ScalarLog>| {
            log.cancelled.push(ev.restored_text.clone());
        },
    );

    app.update();

    // Spatial X axis accent renders the 2px left strip while keeping body & outer border neutral!
    let palette = *app.world().resource::<PetalsPalette>();
    assert_eq!(
        app.world().get::<Node>(parts.accent_strip).unwrap().display,
        Display::Flex
    );
    assert_eq!(
        app.world().get::<BackgroundColor>(parts.root).unwrap().0,
        palette.input_bg
    );
    assert_eq!(
        *app.world().get::<BorderColor>(parts.root).unwrap(),
        BorderColor::all(palette.border_field_assigned)
    );

    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::None {
                width: 400,
                height: 300,
            },
            position: Vec2::new(50.0, 12.0),
        },
    );
    let hit = HitData::new(parts.scrubber, 0.0, None, None);

    // 1. Sub-threshold jitter (|dx| = 2.0 < 3.0px DRAG_THRESHOLD_PX) + release -> enters keyboard Editing!
    assert!(2.0 < DRAG_THRESHOLD_PX);
    app.world_mut().trigger(PointerPress {
        entity: parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerDrag {
        entity: parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        delta: Vec2::new(2.0, 0.0),
        distance: Vec2::new(2.0, 0.0),
    });
    assert!(app.world().resource::<ScalarLog>().changes.is_empty());
    app.world_mut().trigger(PointerRelease {
        entity: parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
    });
    app.update();

    assert_eq!(
        app.world().get::< crate::ScalarDragState >(parts.root).unwrap().mode,
        ScalarEditMode::Editing
    );
    assert_eq!(
        app.world().resource::<InputFocus>().get(),
        Some(parts.text_input)
    );
    assert!(is_scalar_input_active(app.world(), parts.root));

    // External reconciliation while active does NOT overwrite live user draft.
    app.world_mut()
        .get_mut::<EditableText>(parts.text_input)
        .unwrap()
        .editor_mut()
        .set_text("99.5");
    sync_scalar_input(
        app.world_mut(),
        parts.root,
        &PetalsScalarInputProps::new("42", true)
            .with_range(Some(0.0), Some(100.0))
            .with_step(Some(0.5)),
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "99.5"
    );

    // 2. Pressing Escape cancels the keyboard edit and restores the pre-edit value ("10")!
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();

    assert_eq!(
        app.world().get::<crate::ScalarDragState>(parts.root).unwrap().mode,
        ScalarEditMode::Idle
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "10"
    );
    assert_eq!(app.world().resource::<ScalarLog>().cancelled, vec!["10"]);
    assert!(app.world().resource::<ScalarLog>().changes.is_empty());

    // 3. Dragging past |dx| >= 3.0px emits live preview (committed: false), and DragEnd emits committed: true!
    app.world_mut().trigger(PointerPress {
        entity: parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerDragStart {
        entity: parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
    });
    app.world_mut().trigger(PointerDrag {
        entity: parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        delta: Vec2::new(11.0, 0.0), // 8px beyond 3px threshold -> +2.0 value offset -> 12
        distance: Vec2::new(11.0, 0.0),
    });
    app.world_mut().trigger(PointerDragEnd {
        entity: parts.scrubber,
        pointer,
        button: PointerButton::Primary,
        distance: Vec2::new(11.0, 0.0),
    });
    app.update();

    let log = &app.world().resource::<ScalarLog>().changes;
    assert_eq!(log.len(), 2);
    assert_eq!(log[0], (12.0, "12".to_string(), false));
    assert_eq!(log[1], (12.0, "12".to_string(), true));
}

#[test]
fn color_conversion_hex_parsing_channel_sync_and_feathers_plugins_mounting() {
    use crate::{
        ColorPanelChange, PetalsColorPanelProps, PetalsColorPanelState, PetalsColorSwatchProps,
        SvColorPlaneMaterial, display_to_rgba_channel, format_color_hex, hsva_to_rgba,
        parse_color_hex, rgba_channel_to_display, rgba_to_hsva, spawn_color_panel,
        spawn_color_panel_popover, spawn_color_swatch, try_commit_panel_hex,
    };
    use bevy::{
        feathers::FeathersPlugins,
        input::InputPlugin,
        input_focus::InputDispatchPlugin,
        picking::PickingPlugin,
        shader::Shader,
        ui_render::ui_material::MaterialNode,
        window::{ExitCondition, WindowPlugin},
    };

    // 1. HSVA <-> RGBA round-trip and hex #RRGGBB / #RRGGBBAA parsing & formatting.
    let sample = [0.25_f32, 0.5_f32, 1.0_f32, 0.5_f32];
    let hsva = rgba_to_hsva(sample);
    let back = hsva_to_rgba(hsva);
    for i in 0..4 {
        assert!((sample[i] - back[i]).abs() < 1e-5);
    }
    assert_eq!(format_color_hex([1.0, 0.5, 0.0, 1.0], false), "#FF8000");
    assert_eq!(
        format_color_hex([1.0, 128.0 / 255.0, 0.0, 128.0 / 255.0], true),
        "#FF800080"
    );
    let parsed_rgb = parse_color_hex("#ff8000").unwrap();
    assert_eq!(format_color_hex(parsed_rgb, false), "#FF8000");
    assert!((parsed_rgb[3] - 1.0).abs() < 1e-6);
    let parsed_rgba = parse_color_hex("#FF800080").unwrap();
    assert_eq!(format_color_hex(parsed_rgba, true), "#FF800080");
    assert!(parse_color_hex("#12345").is_none());
    assert!(parse_color_hex("#GGGGGG").is_none());

    // Byte (0..255) vs Float (0.0..1.0) channel conversion helpers.
    assert_eq!(rgba_channel_to_display(1.0, true), (255.0, "255".to_string()));
    assert_eq!(rgba_channel_to_display(0.5, false), (0.5, "0.5".to_string()));
    assert!((display_to_rgba_channel(255.0, true) - 1.0).abs() < 1e-6);
    assert!((display_to_rgba_channel(0.25, false) - 0.25).abs() < 1e-6);

    // 2. Mount PetalsColorSwatch + PetalsColorPanel with full Bevy 0.20 FeathersPlugins!
    #[derive(Resource, Default)]
    struct ColorEvents(Vec<([f32; 4], bool)>);

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        WindowPlugin {
            primary_window: None,
            exit_condition: ExitCondition::DontExit,
            ..default()
        },
        InputPlugin,
        InputDispatchPlugin,
        PickingPlugin,
        bevy::scene::ScenePlugin,
    ))
    .init_asset::<Font>()
    .init_asset::<Image>()
    .init_asset::<Shader>()
    .add_plugins((FeathersPlugins, PetalsPlugin))
    .init_resource::<ColorEvents>();

    app.world_mut().spawn((Window::default(), PrimaryWindow));
    let host = app.world_mut().spawn(Node::default()).id();

    let swatch = spawn_color_swatch(
        app.world_mut(),
        host,
        PetalsColorSwatchProps {
            rgba: [1.0, 0.0, 0.5, 0.5],
            has_alpha: true,
            show_hex: true,
            ..default()
        },
    );
    assert_eq!(
        app.world().get::<Text>(swatch.hex_label).unwrap().0,
        "#FF008080"
    );

    // Byte-range RGBA ColorPanel popover anchored to swatch.
    let popover = spawn_color_panel_popover(
        app.world_mut(),
        swatch.root,
        PetalsColorPanelProps {
            rgba: [1.0, 0.5, 0.0, 0.5],
            has_alpha: true,
            is_byte_range: true,
        },
    );
    app.world_mut().entity_mut(popover.color_panel).observe(
        |ev: On<ColorPanelChange>, mut log: ResMut<ColorEvents>| {
            log.0.push((ev.rgba, ev.committed));
        },
    );
    app.update();

    // Verify GPU SvColorPlaneMaterial mounted on the SV plane inner node when FeathersPlugins is active.
    let sv_inner = app.world().get::<Children>(popover.parts.sv_plane).unwrap()[0];
    assert!(
        app.world()
            .get::<MaterialNode<SvColorPlaneMaterial>>(sv_inner)
            .is_some()
    );

    // Verify byte-range channel inputs show "255", "128", "0", "128" with neutral prefix_accent: None.
    for (idx, expected) in ["255", "128", "0", "128"].into_iter().enumerate() {
        let ch_root = popover.parts.channel_inputs[idx];
        let ch_parts = *app.world().get::<crate::PetalsScalarParts>(ch_root).unwrap();
        assert_eq!(
            app.world()
                .get::<EditableText>(ch_parts.text_input)
                .unwrap()
                .value()
                .to_string(),
            expected
        );
        assert!(
            app.world()
                .get::<crate::ScalarInputConfig>(ch_root)
                .unwrap()
                .prefix_accent
                .is_none()
        );
    }

    // Scrubbing 2D Saturation-Value plane emits live (committed: false), then release emits committed: true.
    app.world_mut().trigger(ValueChange {
        source: popover.parts.sv_plane,
        value: Vec2::new(1.0, 1.0),
        is_final: false,
    });
    app.update();
    assert_eq!(app.world().resource::<ColorEvents>().0.last().unwrap().1, false);

    // Editing Hex input to #00FF80FF commits and syncs R/G/B/A channels, then clicking "Before" reverts!
    app.world_mut()
        .get_mut::<EditableText>(popover.parts.hex_input)
        .unwrap()
        .editor_mut()
        .set_text("#00FF8040");
    assert!(try_commit_panel_hex(app.world_mut(), popover.color_panel));
    app.update();

    let g_parts = *app
        .world()
        .get::<crate::PetalsScalarParts>(popover.parts.channel_inputs[1])
        .unwrap();
    assert_eq!(
        app.world()
            .get::<EditableText>(g_parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "255"
    );

    // Clicking "Before" swatch reverts back to initial_rgba [1.0, 0.5, 0.0, 0.5] with committed: true!
    app.world_mut().trigger(Activate {
        entity: popover.parts.before_button,
    });
    app.update();
    assert_eq!(
        app.world()
            .get::<PetalsColorPanelState>(popover.color_panel)
            .unwrap()
            .rgba,
        [1.0, 0.5, 0.0, 0.5]
    );
    assert_eq!(
        app.world().resource::<ColorEvents>().0.last().copied(),
        Some(([1.0, 0.5, 0.0, 0.5], true))
    );

    // Also verify float-range (is_byte_range: false, has_alpha: false) ColorPanel channel sync!
    let float_panel = spawn_color_panel(
        app.world_mut(),
        host,
        PetalsColorPanelProps {
            rgba: [0.25, 0.5, 1.0, 1.0],
            has_alpha: false,
            is_byte_range: false,
        },
    );
    app.update();
    assert_eq!(
        app.world().get::<Node>(float_panel.alpha_row).unwrap().display,
        Display::None
    );
    let r_float_parts = *app
        .world()
        .get::<crate::PetalsScalarParts>(float_panel.channel_inputs[0])
        .unwrap();
    assert_eq!(
        app.world()
            .get::<EditableText>(r_float_parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "0.25"
    );
    app.world_mut().trigger(crate::ScalarValueChange {
        entity: float_panel.channel_inputs[0],
        value: 0.75,
        formatted: "0.75".to_string(),
        committed: true,
    });
    app.update();
    assert_eq!(
        app.world()
            .get::<EditableText>(float_panel.hex_input)
            .unwrap()
            .value()
            .to_string(),
        "#BF80FF"
    );

    // 3. Also verify bare headless mounting (PetalsThemePlugin + PetalsControlsPlugin only, no AssetPlugin/FeathersPlugins)
    //    matches hiraku_editor's minimal widget unit-test harness!
    let mut bare = App::new();
    bare.add_plugins((crate::PetalsThemePlugin, crate::PetalsControlsPlugin))
        .init_resource::<ButtonInput<KeyCode>>();
    let bare_root = bare.world_mut().spawn(Node::default()).id();
    let bare_scalar = crate::spawn_scalar_input(
        bare.world_mut(),
        bare_root,
        crate::PetalsScalarInputProps::new("250", false).with_suffix("ms"),
    );
    let bare_swatch = crate::spawn_color_swatch(
        bare.world_mut(),
        bare_root,
        PetalsColorSwatchProps {
            rgba: [0.2, 0.6, 1.0, 1.0],
            has_alpha: false,
            show_hex: true,
            ..default()
        },
    );
    let bare_popover = spawn_color_panel_popover(
        bare.world_mut(),
        bare_swatch.root,
        PetalsColorPanelProps {
            rgba: [0.2, 0.6, 1.0, 1.0],
            has_alpha: false,
            is_byte_range: true,
        },
    );
    bare.update();
    assert_eq!(
        bare.world()
            .get::<EditableText>(bare_scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "250"
    );
    assert_eq!(
        bare.world().resource::<OverlayStack>().top(),
        Some(bare_popover.overlay.root)
    );
    bare.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    bare.update();
    assert!(bare.world().resource::<OverlayStack>().entries.is_empty());

    // 4. Verify declarative bsn! SceneComponent spawning (@PetalsScalarInput, @PetalsColorSwatch, @PetalsColorPanel).
    let bsn_scalar = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsScalarInput {
                @raw_text: {"3.5".to_string()},
                @allow_float: true,
                @prefix: {Some("Y".to_string())},
                @prefix_accent: {Some(crate::ScalarPrefixAccent::Y.color())},
            }
        })
        .expect("spawn bsn PetalsScalarInput")
        .id();
    let bsn_swatch = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsColorSwatch {
                @rgba: {[0.1, 0.4, 0.8, 1.0]},
                @has_alpha: false,
                @show_hex: true,
            }
        })
        .expect("spawn bsn PetalsColorSwatch")
        .id();
    let bsn_panel = app
        .world_mut()
        .spawn_scene(bsn! {
            @PetalsColorPanel {
                @rgba: {[0.1, 0.4, 0.8, 1.0]},
                @has_alpha: false,
                @is_byte_range: false,
            }
        })
        .expect("spawn bsn PetalsColorPanel")
        .id();
    app.update();
    let bsn_scalar_parts = *app.world().get::<crate::PetalsScalarParts>(bsn_scalar).unwrap();
    assert_eq!(
        app.world()
            .get::<EditableText>(bsn_scalar_parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "3.5"
    );
    assert!(app.world().get::<crate::PetalsColorSwatchState>(bsn_swatch).is_some());
    assert!(app.world().get::<crate::PetalsColorPanelParts>(bsn_panel).is_some());
}

#[test]
fn scalar_arrow_window_input_single_step() {
    use crate::{
        PetalsScalarInputProps, ScalarEditCancelled, ScalarEditMode, ScalarInputConfig,
        ScalarValueChange, spawn_scalar_input,
    };
    use bevy::{
        input::{
            ButtonState, InputPlugin,
            keyboard::{Key, KeyboardInput},
        },
        input_focus::{FocusCause, FocusLost, InputDispatchPlugin, InputFocus},
        window::{ExitCondition, WindowPlugin},
    };

    #[derive(Resource, Default)]
    struct StepEvents {
        committed: Vec<(f64, String)>,
        cancelled: Vec<String>,
    }

    // Install Bevy's real `InputPlugin` + `InputDispatchPlugin` + `PrimaryWindow` so a single
    // `KeyboardInput` message simultaneously sets `ButtonInput<KeyCode>::just_pressed` AND
    // dispatches `FocusedInput<KeyboardInput>` in the exact same frame (reproducing real Winit windows!).
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        WindowPlugin {
            primary_window: None,
            exit_condition: ExitCondition::DontExit,
            ..default()
        },
        InputPlugin,
        InputDispatchPlugin,
        bevy::scene::ScenePlugin,
        PetalsPlugin,
    ))
    .init_asset::<Font>()
    .init_resource::<StepEvents>();

    let window_ent = app.world_mut().spawn((Window::default(), PrimaryWindow)).id();
    let root = app.world_mut().spawn(Node::default()).id();
    let parts = spawn_scalar_input(
        app.world_mut(),
        root,
        PetalsScalarInputProps::new("10", false)
            .with_range(Some(0.0), Some(100.0))
            .with_step(Some(1.0)),
    );
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<ScalarValueChange>, mut log: ResMut<StepEvents>| {
            if ev.committed {
                log.committed.push((ev.value, ev.formatted.clone()));
            }
        },
    );
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<ScalarEditCancelled>, mut log: ResMut<StepEvents>| {
            log.cancelled.push(ev.restored_text.clone());
        },
    );

    // Focus the scalar input as in a real Winit window.
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(parts.text_input, FocusCause::Navigated);
    app.update();

    // Emit ONE real window `KeyboardInput` for `ArrowUp` (drives BOTH `ButtonInput<KeyCode>` and
    // `FocusedInput<KeyboardInput>` in the same frame — exact §7.1 bug reproduction!).
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::ArrowUp,
        logical_key: Key::ArrowUp,
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window: window_ent,
    });
    app.update();

    assert!(
        app.world()
            .resource::<ButtonInput<KeyCode>>()
            .pressed(KeyCode::ArrowUp),
        "InputPlugin must have populated ButtonInput<KeyCode> alongside FocusedInput<KeyboardInput>"
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "11",
        "ArrowUp with both FocusedInput and ButtonInput must increment by 1 step only (10 -> 11)"
    );
    assert_eq!(
        app.world().resource::<StepEvents>().committed,
        vec![(11.0, "11".to_string())],
        "must emit exactly 1 committed ScalarValueChange per window key press"
    );

    // Release ArrowUp, then emit ONE real window `KeyboardInput` for `ArrowDown` (11 -> 10).
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::ArrowUp,
        logical_key: Key::ArrowUp,
        state: ButtonState::Released,
        text: None,
        repeat: false,
        window: window_ent,
    });
    app.update();
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::ArrowDown,
        logical_key: Key::ArrowDown,
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window: window_ent,
    });
    app.update();

    assert_eq!(
        app.world()
            .get::<EditableText>(parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "10"
    );
    assert_eq!(
        app.world().resource::<StepEvents>().committed,
        vec![(11.0, "11".to_string()), (10.0, "10".to_string())],
        "ArrowDown window key press must also step once (11 -> 10)"
    );

    // §7.2: Typing an invalid/out-of-bounds draft ("999" > max 100) and blurring restores the
    // last committed valid text ("10"), resets ValidationState::Valid, and emits ScalarEditCancelled!
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    app.world_mut()
        .get_mut::<EditableText>(parts.text_input)
        .unwrap()
        .editor_mut()
        .set_text("999");
    app.world_mut().resource_mut::<InputFocus>().clear();
    app.world_mut().trigger(FocusLost {
        entity: parts.text_input,
    });
    app.update();

    assert_eq!(
        app.world()
            .get::< crate::ScalarDragState >(parts.root)
            .unwrap()
            .mode,
        ScalarEditMode::Idle
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "10",
        "invalid draft on blur must revert to last committed valid text"
    );
    assert_eq!(
        app.world()
            .get::<ScalarInputConfig>(parts.root)
            .unwrap()
            .validation,
        ValidationState::Valid
    );
    assert_eq!(
        app.world().resource::<StepEvents>().cancelled,
        vec!["10".to_string()]
    );
}

#[test]
fn color_hex_focus_without_edit_is_noop() {
    use crate::{
        ColorPanelCancelled, ColorPanelChange, PetalsColorPanelProps, PetalsColorPanelState,
        PetalsColorSwatchProps, ScalarEditCancelled, spawn_color_panel, spawn_color_panel_popover,
        spawn_color_swatch, try_commit_panel_hex,
    };
    use bevy::{
        input_focus::{FocusCause, FocusLost, InputFocus},
        picking::events::PointerCancel,
        text::{FontCx, LayoutCx, apply_text_edits},
    };

    #[derive(Resource, Default)]
    struct PanelLog {
        changes: Vec<([f32; 4], bool)>,
        cancels: Vec<[f32; 4]>,
    }

    let mut app = test_app();
    app.init_resource::<PanelLog>()
        .init_resource::<FontCx>()
        .init_resource::<LayoutCx>()
        .init_resource::<bevy::clipboard::Clipboard>();
    app.world_mut().spawn((Window::default(), PrimaryWindow));
    let host = app.world_mut().spawn(Node::default()).id();

    // Float 0.5 formats to 8-bit "#808080" (which parses back to 128/255 = 0.5019608 != 0.5!).
    let panel = spawn_color_panel(
        app.world_mut(),
        host,
        PetalsColorPanelProps {
            rgba: [0.5, 0.5, 0.5, 1.0],
            has_alpha: false,
            is_byte_range: false,
        },
    );
    app.world_mut().entity_mut(panel.root).observe(
        |ev: On<ColorPanelChange>, mut log: ResMut<PanelLog>| {
            log.changes.push((ev.rgba, ev.committed));
        },
    );
    app.world_mut().entity_mut(panel.root).observe(
        |ev: On<ColorPanelCancelled>, mut log: ResMut<PanelLog>| {
            log.cancels.push(ev.restored_rgba);
        },
    );
    app.update();

    assert_eq!(
        app.world()
            .get::<EditableText>(panel.hex_input)
            .unwrap()
            .value()
            .to_string(),
        "#808080"
    );

    // Focus Hex input, run Bevy's real `apply_text_edits` (caret/focus sync without editing text),
    // then blur (`FocusLost`) and also call `try_commit_panel_hex` directly.
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(panel.hex_input, FocusCause::Navigated);
    {
        use bevy::ecs::system::RunSystemOnce;
        app.world_mut().run_system_once(apply_text_edits).unwrap();
    }
    app.update();
    assert!(
        !app.world()
            .get::<PetalsColorPanelState>(panel.root)
            .unwrap()
            .hex_dirty
    );

    app.world_mut().resource_mut::<InputFocus>().clear();
    app.world_mut().trigger(FocusLost {
        entity: panel.hex_input,
    });
    app.update();
    assert!(try_commit_panel_hex(app.world_mut(), panel.root));
    app.update();

    let state_after_blur = *app
        .world()
        .get::<PetalsColorPanelState>(panel.root)
        .unwrap();
    assert_eq!(
        state_after_blur.rgba,
        [0.5, 0.5, 0.5, 1.0],
        "focusing and blurring Hex without editing text must preserve exact float 0.5!"
    );
    assert!(
        app.world().resource::<PanelLog>().changes.is_empty(),
        "focusing and blurring Hex without edit must emit zero ColorPanelChange events"
    );
    for ch_idx in 0..3 {
        let ch_parts = *app
            .world()
            .get::<crate::PetalsScalarParts>(panel.channel_inputs[ch_idx])
            .unwrap();
        assert_eq!(
            app.world()
                .get::<EditableText>(ch_parts.text_input)
                .unwrap()
                .value()
                .to_string(),
            "0.5"
        );
    }

    // §7.5 Verification: SV-plane PointerCancel, Slider Escape, and ScalarEditCancelled restore
    // full (rgba, hsva) baseline and emit explicit `ColorPanelCancelled`!
    let swatch = spawn_color_swatch(
        app.world_mut(),
        host,
        PetalsColorSwatchProps {
            rgba: [0.25, 0.5, 1.0, 0.8],
            has_alpha: true,
            show_hex: false,
            ..default()
        },
    );
    let pop = spawn_color_panel_popover(
        app.world_mut(),
        swatch.root,
        PetalsColorPanelProps {
            rgba: [0.25, 0.5, 1.0, 0.8],
            has_alpha: true,
            is_byte_range: false,
        },
    );
    app.world_mut().entity_mut(pop.color_panel).observe(
        |ev: On<ColorPanelCancelled>, mut log: ResMut<PanelLog>| {
            log.cancels.push(ev.restored_rgba);
        },
    );
    app.update();
    let baseline_hsva = app
        .world()
        .get::<PetalsColorPanelState>(pop.color_panel)
        .unwrap()
        .hsva;

    // (a) Hue slider drag preview followed by Escape cancels the slider drag (restoring baseline
    //     and keeping the popover open), and a second idle Escape dismisses the popover.
    app.world_mut().trigger(ValueChange::<f32> {
        source: pop.parts.hue_slider,
        value: 30.0_f32,
        is_final: false,
    });
    app.update();
    assert_ne!(
        app.world()
            .get::<PetalsColorPanelState>(pop.color_panel)
            .unwrap()
            .rgba,
        [0.25, 0.5, 1.0, 0.8]
    );

    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();

    let restored_after_hue_esc = *app
        .world()
        .get::<PetalsColorPanelState>(pop.color_panel)
        .unwrap();
    assert_eq!(restored_after_hue_esc.rgba, [0.25, 0.5, 1.0, 0.8]);
    assert_eq!(restored_after_hue_esc.hsva, baseline_hsva);
    assert_eq!(app.world().resource::<OverlayStack>().entries.len(), 1);
    assert_eq!(
        app.world().resource::<PanelLog>().cancels,
        vec![[0.25, 0.5, 1.0, 0.8]]
    );

    // (b) R channel scalar live scrub followed by ScalarEditCancelled restores full panel state.
    app.world_mut().trigger(crate::ScalarValueChange {
        entity: pop.parts.channel_inputs[0],
        value: 0.9,
        formatted: "0.9".to_string(),
        committed: false,
    });
    app.update();
    app.world_mut().trigger(ScalarEditCancelled {
        entity: pop.parts.channel_inputs[0],
        restored_text: "0.25".to_string(),
    });
    app.update();
    assert_eq!(
        app.world()
            .get::<PetalsColorPanelState>(pop.color_panel)
            .unwrap()
            .rgba,
        [0.25, 0.5, 1.0, 0.8]
    );
    assert_eq!(app.world().resource::<PanelLog>().cancels.len(), 2);

    // (c) SV-plane live preview followed by PointerCancel on SvPlaneInner restores baseline.
    let sv_inner = app.world().get::<Children>(pop.parts.sv_plane).unwrap()[0];
    app.world_mut().trigger(ValueChange {
        source: pop.parts.sv_plane,
        value: Vec2::new(0.1, 0.2),
        is_final: false,
    });
    app.update();
    // Simulate active SV drag state cancelled by OS pointer cancel.
    app.world_mut().trigger(bevy::picking::events::PointerPress {
        entity: sv_inner,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 400,
                    height: 400,
                },
                position: Vec2::new(20.0, 20.0),
            },
        ),
        button: bevy::picking::pointer::PointerButton::Primary,
        hit: HitData::new(sv_inner, 0.0, None, None),
        count: 1,
    });
    app.world_mut().trigger(PointerCancel {
        entity: sv_inner,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 400,
                    height: 400,
                },
                position: Vec2::new(20.0, 20.0),
            },
        ),
        hit: HitData::new(sv_inner, 0.0, None, None),
    });
    app.update();
    assert_eq!(
        app.world()
            .get::<PetalsColorPanelState>(pop.color_panel)
            .unwrap()
            .rgba,
        [0.25, 0.5, 1.0, 0.8]
    );
    assert_eq!(app.world().resource::<PanelLog>().cancels.len(), 3);
}
