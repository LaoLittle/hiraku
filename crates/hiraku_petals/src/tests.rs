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
            ..default()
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
            ..default()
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
            ..default()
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
            ..default()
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
            ..default()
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

#[test]
fn scalar_soft_vs_hard_bounds_no_snap_jump_and_keyboard_clamping() {
    use crate::{
        PetalsScalarInputProps, ScalarDraftChanged, ScalarEditCancelled, ScalarInputConfig,
        ScalarValueChange, ValidationState, compute_scalar_drag_value_with_bounds,
        spawn_scalar_input,
    };
    use bevy::{
        ecs::system::RunSystemOnce,
        input_focus::{FocusCause, FocusLost, InputFocus},
        picking::{
            events::{PointerDrag, PointerDragEnd, PointerDragStart, PointerPress},
            pointer::PointerButton,
        },
        text::{FontCx, LayoutCx, TextEdit, apply_text_edits},
    };

    #[derive(Resource, Default)]
    struct BoundLog {
        changes: Vec<(f64, String, bool)>,
        drafts: Vec<(String, ValidationState)>,
        cancels: Vec<String>,
    }

    // 1. Pure math checks: normal soft-bound clamping vs no-snap-jump on pre-existing out-of-soft values.
    // Inside soft=[0, 1], hard=[0, 4]: normal drag clamps at soft_max = 1.0.
    assert_eq!(
        compute_scalar_drag_value_with_bounds(
            0.5,
            2.0,
            true,
            Some(0.0),
            Some(1.0),
            Some(0.0),
            Some(4.0),
            Some(0.1),
            false,
            6,
        ),
        1.0
    );
    // Starting ALREADY above soft_max (1.5 > 1.0): zero offset stays 1.5, inward drag (-0.1) -> 1.4
    // with ZERO snap/jump to 1.0, outward drag (+0.3) -> 1.8, and extreme outward drag (+10.0) clamps at hard_max = 4.0!
    assert_eq!(
        compute_scalar_drag_value_with_bounds(
            1.5,
            0.0,
            true,
            Some(0.0),
            Some(1.0),
            Some(0.0),
            Some(4.0),
            Some(0.1),
            false,
            6,
        ),
        1.5
    );
    assert_eq!(
        compute_scalar_drag_value_with_bounds(
            1.5,
            -0.1,
            true,
            Some(0.0),
            Some(1.0),
            Some(0.0),
            Some(4.0),
            Some(0.1),
            false,
            6,
        ),
        1.4
    );
    assert_eq!(
        compute_scalar_drag_value_with_bounds(
            1.5,
            0.3,
            true,
            Some(0.0),
            Some(1.0),
            Some(0.0),
            Some(4.0),
            Some(0.1),
            false,
            6,
        ),
        1.8
    );
    assert_eq!(
        compute_scalar_drag_value_with_bounds(
            1.5,
            10.0,
            true,
            Some(0.0),
            Some(1.0),
            Some(0.0),
            Some(4.0),
            Some(0.1),
            false,
            6,
        ),
        4.0
    );
    // Inward drag all the way past soft_min (0.0) still clamps at soft_min = 0.0 even if hard_min = -4.0!
    assert_eq!(
        compute_scalar_drag_value_with_bounds(
            1.5,
            -10.0,
            true,
            Some(0.0),
            Some(1.0),
            Some(-4.0),
            Some(4.0),
            Some(0.1),
            false,
            6,
        ),
        0.0
    );
    // Symmetric pre-existing value below soft_min (-1.5 < -1.0): does not snap to -1.0!
    assert_eq!(
        compute_scalar_drag_value_with_bounds(
            -1.5,
            0.1,
            true,
            Some(-1.0),
            Some(1.0),
            Some(-4.0),
            Some(4.0),
            Some(0.1),
            false,
            6,
        ),
        -1.4
    );

    // 2. Full ECS interaction test: drag scrubbing vs direct keyboard entry with soft=[0, 1], hard=[0, 4].
    let mut app = test_app();
    app.init_resource::<BoundLog>()
        .init_resource::<FontCx>()
        .init_resource::<LayoutCx>()
        .init_resource::<bevy::clipboard::Clipboard>();
    let root = app.world_mut().spawn(Node::default()).id();

    let props = PetalsScalarInputProps::new("1.5", true)
        .with_soft_range(Some(0.0), Some(1.0))
        .with_hard_range(Some(0.0), Some(4.0))
        .with_step(Some(0.1));
    let parts = spawn_scalar_input(app.world_mut(), root, props);

    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<ScalarValueChange>, mut log: ResMut<BoundLog>| {
            log.changes
                .push((ev.value, ev.formatted.clone(), ev.committed));
        },
    );
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<ScalarDraftChanged>, mut log: ResMut<BoundLog>| {
            log.drafts.push((ev.text.clone(), ev.validation.clone()));
        },
    );
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<ScalarEditCancelled>, mut log: ResMut<BoundLog>| {
            log.cancels.push(ev.restored_text.clone());
        },
    );
    app.update();

    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::None {
                width: 400,
                height: 300,
            },
            position: Vec2::new(40.0, 12.0),
        },
    );
    let hit = HitData::new(parts.scrubber, 0.0, None, None);

    // Start drag on pre-existing 1.5 (> soft_max 1.0) and scrub -5px (-2px past 3px threshold -> -0.1):
    // MUST scrub smoothly to 1.4 without snapping to 1.0!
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
        delta: Vec2::new(-5.0, 0.0),
        distance: Vec2::new(-5.0, 0.0),
    });
    app.world_mut().trigger(PointerDragEnd {
        entity: parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        distance: Vec2::new(-5.0, 0.0),
    });
    app.update();

    assert_eq!(
        app.world().resource::<BoundLog>().changes,
        vec![
            (1.4, "1.4".to_string(), false),
            (1.4, "1.4".to_string(), true),
        ],
        "starting drag at 1.5 (above soft_max 1.0) must never snap-jump to 1.0"
    );

    // Reset to 0.5 (inside soft=[0, 1]) via keyboard commit, then verify normal drag clamps at soft_max 1.0!
    app.world_mut().resource_mut::<BoundLog>().changes.clear();
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(parts.text_input, FocusCause::Navigated);
    app.update();
    app.world_mut()
        .get_mut::<EditableText>(parts.text_input)
        .unwrap()
        .editor_mut()
        .set_text("0.5");
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Enter);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    assert_eq!(
        app.world().resource::<BoundLog>().changes.last(),
        Some(&(0.5, "0.5".to_string(), true))
    );

    app.world_mut().resource_mut::<BoundLog>().changes.clear();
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
        delta: Vec2::new(100.0, 0.0),
        distance: Vec2::new(100.0, 0.0),
    });
    app.world_mut().trigger(PointerDragEnd {
        entity: parts.scrubber,
        pointer,
        button: PointerButton::Primary,
        distance: Vec2::new(100.0, 0.0),
    });
    app.update();
    assert_eq!(
        app.world().resource::<BoundLog>().changes.last(),
        Some(&(1.0, "1".to_string(), true)),
        "normal drag starting inside [soft_min, soft_max] must stop at soft_max = 1.0"
    );

    // Direct keyboard entry of "2.75" (> soft_max 1.0, <= hard_max 4.0) validates as Valid and commits!
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(parts.text_input, FocusCause::Navigated);
    app.update();
    {
        let mut ed = app
            .world_mut()
            .get_mut::<EditableText>(parts.text_input)
            .unwrap();
        let mut fresh = EditableText::new("");
        fresh.allow_newlines = false;
        fresh.visible_lines = Some(1.0);
        fresh.queue_edit(TextEdit::Insert("2.75".into()));
        *ed = fresh;
    }
    app.world_mut().run_system_once(apply_text_edits).unwrap();
    app.update();
    assert_eq!(
        app.world().resource::<BoundLog>().drafts.last(),
        Some(&("2.75".to_string(), ValidationState::Valid))
    );
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Enter);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    assert_eq!(
        app.world().resource::<BoundLog>().changes.last(),
        Some(&(2.75, "2.75".to_string(), true))
    );

    // Direct keyboard entry of "5.5" (> hard_max 4.0) reports Error and reverts to "2.75" on blur!
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(parts.text_input, FocusCause::Navigated);
    app.update();
    {
        let mut ed = app
            .world_mut()
            .get_mut::<EditableText>(parts.text_input)
            .unwrap();
        let mut fresh = EditableText::new("");
        fresh.allow_newlines = false;
        fresh.visible_lines = Some(1.0);
        fresh.queue_edit(TextEdit::Insert("5.5".into()));
        *ed = fresh;
    }
    app.world_mut().run_system_once(apply_text_edits).unwrap();
    app.update();
    assert!(matches!(
        app.world().resource::<BoundLog>().drafts.last(),
        Some((t, ValidationState::Error(_))) if t == "5.5"
    ));
    app.world_mut().resource_mut::<InputFocus>().clear();
    app.world_mut().trigger(FocusLost {
        entity: parts.text_input,
    });
    app.update();
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "2.75"
    );
    assert_eq!(app.world().resource::<BoundLog>().cancels, vec!["2.75"]);

    // Backward-compatible `.with_range(min, max)` populates both soft and hard bounds identically.
    let legacy_cfg = PetalsScalarInputProps::new("5", true)
        .with_range(Some(-2.0), Some(8.0))
        .to_config();
    assert_eq!(legacy_cfg.effective_soft_min(), Some(-2.0));
    assert_eq!(legacy_cfg.effective_soft_max(), Some(8.0));
    assert_eq!(legacy_cfg.effective_hard_min(), Some(-2.0));
    assert_eq!(legacy_cfg.effective_hard_max(), Some(8.0));

    let dual_cfg = ScalarInputConfig::default()
        .with_soft_range(Some(-1920.0), Some(1920.0));
    assert_eq!(dual_cfg.effective_soft_min(), Some(-1920.0));
    assert_eq!(dual_cfg.effective_soft_max(), Some(1920.0));
    assert_eq!(dual_cfg.effective_hard_min(), None);
    assert_eq!(dual_cfg.effective_hard_max(), None);
}

#[test]
fn scalar_integer_mode_and_raw_spelling_preservation() {
    use crate::{
        PetalsScalarInputProps, ScalarEditCancelled, ScalarInputConfig, ScalarValueChange,
        ValidationState, spawn_scalar_input, sync_scalar_input,
    };
    use bevy::{
        input_focus::{FocusCause, FocusLost, InputFocus},
        picking::{
            events::{PointerDrag, PointerDragEnd, PointerDragStart, PointerPress},
            pointer::PointerButton,
        },
    };

    #[derive(Resource, Default)]
    struct RawLog {
        changes: Vec<(f64, String, bool)>,
        cancels: Vec<String>,
    }

    let mut app = test_app();
    app.init_resource::<RawLog>();
    let root = app.world_mut().spawn(Node::default()).id();

    // 1. Strict `is_integer: true` mode: never emits decimal fractions even when min_decimals > 0 or Shift fine drag.
    let int_props = PetalsScalarInputProps::new("10", true)
        .with_integer(true)
        .with_decimals(2, 4)
        .with_step(Some(0.25))
        .with_soft_range(Some(0.0), Some(100.0))
        .with_hard_range(Some(-500.0), Some(10_000_000_000_000_000.0));
    let int_parts = spawn_scalar_input(app.world_mut(), root, int_props);
    app.world_mut().entity_mut(int_parts.root).observe(
        |ev: On<ScalarValueChange>, mut log: ResMut<RawLog>| {
            log.changes
                .push((ev.value, ev.formatted.clone(), ev.committed));
        },
    );
    app.update();

    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::None {
                width: 400,
                height: 300,
            },
            position: Vec2::new(20.0, 12.0),
        },
    );
    let int_hit = HitData::new(int_parts.scrubber, 0.0, None, None);

    // Hold Shift (0.1x fine precision) while dragging integer control -> still produces strict integer strings!
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::ShiftLeft);
    app.world_mut().trigger(PointerPress {
        entity: int_parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: int_hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerDragStart {
        entity: int_parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: int_hit,
    });
    app.world_mut().trigger(PointerDrag {
        entity: int_parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        delta: Vec2::new(43.0, 0.0),
        distance: Vec2::new(43.0, 0.0),
    });
    app.world_mut().trigger(PointerDragEnd {
        entity: int_parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        distance: Vec2::new(43.0, 0.0),
    });
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();

    let (_, ref last_fmt, committed) = *app.world().resource::<RawLog>().changes.last().unwrap();
    assert!(committed);
    assert!(
        !last_fmt.contains('.'),
        "is_integer == true must never emit decimal fractions, got {last_fmt:?}"
    );
    assert_eq!(last_fmt, "12");

    // Large 64-bit integer commit preserves exact integer string digits ("9007199254740993").
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(int_parts.text_input, FocusCause::Navigated);
    app.update();
    app.world_mut()
        .get_mut::<EditableText>(int_parts.text_input)
        .unwrap()
        .editor_mut()
        .set_text("9007199254740993");
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Enter);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    assert_eq!(
        app.world().resource::<RawLog>().changes.last().unwrap().1,
        "9007199254740993"
    );

    // 2. Raw spelling preservation ("300ms", "0.300s", "1.00") until active edit/drag!
    app.world_mut().resource_mut::<RawLog>().changes.clear();
    for (num_val, raw_spelling) in [(0.3, "300ms"), (0.3, "0.300s"), (1.0, "1.00")] {
        let raw_props = PetalsScalarInputProps::from_number(num_val, true)
            .with_raw_display_text(Some(raw_spelling.to_string()))
            .with_soft_range(Some(0.0), Some(10.0))
            .with_step(Some(0.1));
        let raw_parts = spawn_scalar_input(app.world_mut(), root, raw_props.clone());
        app.world_mut().entity_mut(raw_parts.root).observe(
            |ev: On<ScalarValueChange>, mut log: ResMut<RawLog>| {
                log.changes
                    .push((ev.value, ev.formatted.clone(), ev.committed));
            },
        );
        app.world_mut().entity_mut(raw_parts.root).observe(
            |ev: On<ScalarEditCancelled>, mut log: ResMut<RawLog>| {
                log.cancels.push(ev.restored_text.clone());
            },
        );
        app.update();

        // Initial render and repeated external syncs preserve `raw_spelling` verbatim.
        assert_eq!(
            app.world()
                .get::<EditableText>(raw_parts.text_input)
                .unwrap()
                .value()
                .to_string(),
            raw_spelling
        );
        sync_scalar_input(app.world_mut(), raw_parts.root, &raw_props);
        assert_eq!(
            app.world()
                .get::<EditableText>(raw_parts.text_input)
                .unwrap()
                .value()
                .to_string(),
            raw_spelling
        );

        // Focusing and blurring WITHOUT modifying text preserves `raw_spelling` & Valid state with 0 events!
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(raw_parts.text_input, FocusCause::Navigated);
        app.update();
        app.world_mut().resource_mut::<InputFocus>().clear();
        app.world_mut().trigger(FocusLost {
            entity: raw_parts.text_input,
        });
        app.update();

        assert_eq!(
            app.world()
                .get::<EditableText>(raw_parts.text_input)
                .unwrap()
                .value()
                .to_string(),
            raw_spelling
        );
        assert_eq!(
            app.world()
                .get::<ScalarInputConfig>(raw_parts.root)
                .unwrap()
                .validation,
            ValidationState::Valid
        );
        assert!(app.world().resource::<RawLog>().changes.is_empty());
        assert!(app.world().resource::<RawLog>().cancels.is_empty());
    }

    // Starting a drag on `"300ms"` (value = 0.3) and cancelling via Escape restores `"300ms"` verbatim!
    let dur_props = PetalsScalarInputProps::from_number(0.3, true)
        .with_raw_display_text(Some("300ms".into()))
        .with_soft_range(Some(0.0), Some(10.0))
        .with_step(Some(0.1));
    let dur_parts = spawn_scalar_input(app.world_mut(), root, dur_props);
    app.update();

    let dur_hit = HitData::new(dur_parts.scrubber, 0.0, None, None);
    app.world_mut().trigger(PointerPress {
        entity: dur_parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: dur_hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerDragStart {
        entity: dur_parts.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: dur_hit,
    });
    app.world_mut().trigger(PointerDrag {
        entity: dur_parts.scrubber,
        pointer,
        button: PointerButton::Primary,
        delta: Vec2::new(7.0, 0.0), // +4px past 3px threshold -> +0.2 -> 0.5
        distance: Vec2::new(7.0, 0.0),
    });
    app.update();
    assert_eq!(
        app.world()
            .get::<EditableText>(dur_parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "0.5"
    );

    // Press Escape while scrubbing -> rolls back to `"300ms"` and ValidationState::Valid!
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    assert_eq!(
        app.world()
            .get::<EditableText>(dur_parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "300ms"
    );
    let dur_cfg = app
        .world()
        .get::<ScalarInputConfig>(dur_parts.root)
        .unwrap();
    assert_eq!(dur_cfg.raw_display_text.as_deref(), Some("300ms"));
    assert_eq!(dur_cfg.validation, ValidationState::Valid);
}

#[test]
fn color_panel_locked_channels_driver_pills_changed_mask_and_swatch_dot() {
    use crate::{
        COLOR_CHANNEL_MASK_A, COLOR_CHANNEL_MASK_B, COLOR_CHANNEL_MASK_G, COLOR_CHANNEL_MASK_R,
        COLOR_CHANNEL_MASK_RGB, ColorChannelDriverBadge, ColorPanelChange, PetalsColorPanelProps,
        PetalsColorPanelState, PetalsColorSwatchProps, PetalsScalarInput,
        set_color_swatch_driven_channel, spawn_color_panel, spawn_color_swatch, sync_color_swatch,
        try_commit_panel_hex,
    };

    #[derive(Resource, Default)]
    struct MaskLog(Vec<([f32; 4], u8, bool)>);

    let mut app = test_app();
    app.init_resource::<MaskLog>();
    let host = app.world_mut().spawn(Node::default()).id();
    let palette = *app.world().resource::<PetalsPalette>();

    // 1. PetalsColorSwatch purple corner driver indicator dot.
    let swatch = spawn_color_swatch(
        app.world_mut(),
        host,
        PetalsColorSwatchProps {
            rgba: [1.0, 0.5, 0.25, 1.0],
            has_alpha: true,
            show_hex: true,
            has_driven_channel: true,
            ..default()
        },
    );
    assert_eq!(
        app.world().get::<Node>(swatch.driver_dot).unwrap().display,
        Display::Flex
    );
    assert_eq!(
        app.world()
            .get::<BackgroundColor>(swatch.driver_dot)
            .unwrap()
            .0,
        palette.driver_dot()
    );
    // Legacy 6-arg `sync_color_swatch` preserves `has_driven_channel: true`!
    sync_color_swatch(
        app.world_mut(),
        swatch.root,
        [0.4, 0.6, 0.8, 1.0],
        true,
        true,
        false,
    );
    assert_eq!(
        app.world().get::<Node>(swatch.driver_dot).unwrap().display,
        Display::Flex
    );
    set_color_swatch_driven_channel(app.world_mut(), swatch.root, false);
    assert_eq!(
        app.world().get::<Node>(swatch.driver_dot).unwrap().display,
        Display::None
    );

    // 2. Locked Alpha (`[None, None, None, Some("fadeAlpha")]`, e.g. `.tint(255, 128, 64, fadeAlpha)`):
    //    Channel 3 scalar input AND Alpha slider are replaced by read-only purple `fx: fadeAlpha` pills,
    //    and `changed_mask` NEVER sets bit 3 across HSV, Hue, channel scalar, Hex, Preset, or Before!
    let alpha_locked = spawn_color_panel(
        app.world_mut(),
        host,
        PetalsColorPanelProps {
            rgba: [1.0, 128.0 / 255.0, 64.0 / 255.0, 0.75],
            has_alpha: true,
            is_byte_range: true,
            locked_channels: [None, None, None, Some("fadeAlpha".into())],
        },
    );
    app.world_mut().entity_mut(alpha_locked.root).observe(
        |ev: On<ColorPanelChange>, mut log: ResMut<MaskLog>| {
            log.0.push((ev.rgba, ev.changed_mask, ev.committed));
        },
    );
    app.update();

    // Unlocked RGB channels are PetalsScalarInputs; channel 3 & alpha_slider are purple driver pills!
    for &ch_ent in alpha_locked.channel_inputs.iter().take(3) {
        assert!(app.world().get::<PetalsScalarInput>(ch_ent).is_some());
    }
    assert!(
        app.world()
            .get::<PetalsScalarInput>(alpha_locked.channel_inputs[3])
            .is_none()
    );
    for pill_ent in [alpha_locked.channel_inputs[3], alpha_locked.alpha_slider] {
        let badge = app
            .world()
            .get::<ColorChannelDriverBadge>(pill_ent)
            .expect("locked alpha pill badge");
        assert_eq!(badge.channel, 3);
        assert_eq!(badge.expression, "fadeAlpha");
        assert_eq!(
            app.world().get::<BackgroundColor>(pill_ent).unwrap().0,
            palette.driver_surface()
        );
        let text_child = app.world().get::<Children>(pill_ent).unwrap()[0];
        assert_eq!(
            app.world().get::<Text>(text_child).unwrap().0,
            "fx: fadeAlpha"
        );
    }

    // (a) HSV plane drag & commit -> changed_mask == 0b0111 (bit 3 = 0).
    app.world_mut().trigger(ValueChange {
        source: alpha_locked.sv_plane,
        value: Vec2::new(0.8, 0.9),
        is_final: true,
    });
    app.update();

    // (b) Hue slider change -> changed_mask == 0b0111 (bit 3 = 0).
    app.world_mut().trigger(ValueChange::<f32> {
        source: alpha_locked.hue_slider,
        value: 200.0,
        is_final: true,
    });
    app.update();

    // (c) Unlocked R channel scalar edit -> changed_mask == 0b0001.
    app.world_mut().trigger(crate::ScalarValueChange {
        entity: alpha_locked.channel_inputs[0],
        value: 64.0,
        formatted: "64".to_string(),
        committed: true,
    });
    app.update();

    // (d) Hex edit attempting to set alpha to 0x10 ("#2080FF10") -> changed_mask == 0b0111, alpha stays 0.75!
    app.world_mut()
        .get_mut::<EditableText>(alpha_locked.hex_input)
        .unwrap()
        .editor_mut()
        .set_text("#2080FF10");
    assert!(try_commit_panel_hex(app.world_mut(), alpha_locked.root));
    app.update();

    // (e) Clicking transparent preset swatch `[0, 0, 0, 0]` (last child of presets_row) -> changed_mask == 0b0111, alpha stays 0.75!
    let transparent_preset = *app
        .world()
        .get::<Children>(alpha_locked.presets_row)
        .unwrap()
        .last()
        .unwrap();
    app.world_mut().trigger(Activate {
        entity: transparent_preset,
    });
    app.update();

    // (f) Clicking "Before" swatch restore -> changed_mask == 0b0111!
    app.world_mut().trigger(Activate {
        entity: alpha_locked.before_button,
    });
    app.update();

    let events = &app.world().resource::<MaskLog>().0;
    assert_eq!(events.len(), 6);
    for (idx, &(rgba, mask, committed)) in events.iter().enumerate() {
        assert!(committed, "event {idx} should be committed");
        assert_eq!(
            mask & COLOR_CHANNEL_MASK_A,
            0,
            "event {idx} must NEVER set locked alpha bit (got mask {mask:#06b})"
        );
        assert!(
            (rgba[3] - 0.75).abs() < 1e-6,
            "event {idx} must preserve locked alpha preview 0.75, got {}",
            rgba[3]
        );
    }
    assert_eq!(events[0].1, COLOR_CHANNEL_MASK_RGB);
    assert_eq!(events[1].1, COLOR_CHANNEL_MASK_RGB);
    assert_eq!(events[2].1, COLOR_CHANNEL_MASK_R);
    assert_eq!(events[3].1, COLOR_CHANNEL_MASK_RGB);
    assert_eq!(events[4].1, COLOR_CHANNEL_MASK_RGB);
    assert_eq!(events[5].1, COLOR_CHANNEL_MASK_RGB);

    // 3. Partially locked RGB (`.tint(r, 128, b, a)` -> R, B, A locked; ONLY G unlocked!):
    app.world_mut().resource_mut::<MaskLog>().0.clear();
    let green_only = spawn_color_panel(
        app.world_mut(),
        host,
        PetalsColorPanelProps {
            rgba: [0.2, 0.5, 0.8, 0.9],
            has_alpha: true,
            is_byte_range: false,
            locked_channels: [
                Some("r".into()),
                None,
                Some("b".into()),
                Some("a".into()),
            ],
        },
    );
    app.world_mut().entity_mut(green_only.root).observe(
        |ev: On<ColorPanelChange>, mut log: ResMut<MaskLog>| {
            log.0.push((ev.rgba, ev.changed_mask, ev.committed));
        },
    );
    app.update();

    assert!(
        app.world()
            .get::<ColorChannelDriverBadge>(green_only.channel_inputs[0])
            .is_some()
    );
    assert!(
        app.world()
            .get::<PetalsScalarInput>(green_only.channel_inputs[1])
            .is_some()
    );
    assert!(
        app.world()
            .get::<ColorChannelDriverBadge>(green_only.channel_inputs[2])
            .is_some()
    );
    assert!(
        app.world()
            .get::<ColorChannelDriverBadge>(green_only.channel_inputs[3])
            .is_some()
    );

    // HSV drag, Hue drag, Hex commit, Preset click, and Before restore all ONLY set COLOR_CHANNEL_MASK_G (`0b0010`)!
    app.world_mut().trigger(ValueChange {
        source: green_only.sv_plane,
        value: Vec2::new(1.0, 1.0),
        is_final: true,
    });
    app.update();
    app.world_mut().trigger(ValueChange::<f32> {
        source: green_only.hue_slider,
        value: 120.0,
        is_final: true,
    });
    app.update();
    app.world_mut()
        .get_mut::<EditableText>(green_only.hex_input)
        .unwrap()
        .editor_mut()
        .set_text("#FF10CC40");
    assert!(try_commit_panel_hex(app.world_mut(), green_only.root));
    app.update();
    let first_preset = app.world().get::<Children>(green_only.presets_row).unwrap()[0];
    app.world_mut().trigger(Activate {
        entity: first_preset,
    });
    app.update();
    app.world_mut().trigger(Activate {
        entity: green_only.before_button,
    });
    app.update();

    let g_events = &app.world().resource::<MaskLog>().0;
    assert_eq!(g_events.len(), 5);
    for (idx, &(rgba, mask, _)) in g_events.iter().enumerate() {
        assert_eq!(
            mask, COLOR_CHANNEL_MASK_G,
            "green-only panel event {idx} must strictly emit mask 0b0010, got {mask:#06b}"
        );
        assert_eq!(mask & (COLOR_CHANNEL_MASK_R | COLOR_CHANNEL_MASK_B | COLOR_CHANNEL_MASK_A), 0);
        assert!((rgba[0] - 0.2).abs() < 1e-6);
        assert!((rgba[2] - 0.8).abs() < 1e-6);
        assert!((rgba[3] - 0.9).abs() < 1e-6);
    }
    assert!(
        (app.world()
            .get::<PetalsColorPanelState>(green_only.root)
            .unwrap()
            .rgba[1]
            - 0.5)
            .abs()
            < 1e-6
    );
}

#[test]
fn form_row_override_indicator_inactive_dimmed_and_trailing_buttons() {
    use crate::{
        FORM_ROW_INACTIVE_OPACITY, FormRowConfig, FormRowDriverToggle, FormRowRevertButton,
        FormRowState, PetalsScalarInputProps, ScalarValueChange, set_driver_toggle_active,
        set_inactive_dimmed, set_override_indicator, spawn_driver_toggle_pill,
        spawn_form_row_with_config, spawn_revert_button, spawn_scalar_input,
    };
    use bevy::{
        picking::{
            events::{PointerDrag, PointerDragEnd, PointerDragStart, PointerPress},
            pointer::PointerButton,
        },
        text::FontWeight,
    };

    #[derive(Resource, Default)]
    struct RowActions {
        reverts: usize,
        fx_toggles: usize,
        scalar_commits: Vec<f64>,
    }

    let mut app = test_app();
    app.init_resource::<RowActions>();
    let root = app.world_mut().spawn(Node::default()).id();

    let row = spawn_form_row_with_config(
        app.world_mut(),
        root,
        FormRowConfig::new("Easing")
            .with_description(Some("Transition curve"))
            .with_trailing(true)
            .with_override_indicator(true)
            .with_inactive_dimmed(true),
    );
    let trailing = row.trailing.expect("trailing slot");
    let revert_btn = spawn_revert_button(app.world_mut(), trailing, false);
    let fx_btn = spawn_driver_toggle_pill(app.world_mut(), trailing, false, false);
    let scalar = spawn_scalar_input(
        app.world_mut(),
        row.control,
        PetalsScalarInputProps::new("10", false).with_step(Some(1.0)),
    );

    app.world_mut().entity_mut(revert_btn).observe(
        |_: On<Activate>, mut log: ResMut<RowActions>| {
            log.reverts += 1;
        },
    );
    app.world_mut().entity_mut(fx_btn).observe(
        |_: On<Activate>, mut log: ResMut<RowActions>| {
            log.fx_toggles += 1;
        },
    );
    app.world_mut().entity_mut(scalar.root).observe(
        |ev: On<ScalarValueChange>, mut log: ResMut<RowActions>| {
            if ev.committed {
                log.scalar_commits.push(ev.value);
            }
        },
    );

    // Verify immediate pre-update AND post-update chrome state!
    for pass in 0..2 {
        if pass == 1 {
            app.update();
        }
        assert_eq!(
            *app.world().get::<FormRowState>(row.root).unwrap(),
            FormRowState {
                override_indicator: true,
                inactive_dimmed: true,
            }
        );
        let bar_node = app.world().get::<Node>(row.override_bar).unwrap();
        assert_eq!(bar_node.display, Display::Flex);
        assert_eq!(bar_node.width, px(2.0));
        assert_eq!(
            app.world().get::<TextFont>(row.label).unwrap().weight,
            FontWeight::BOLD
        );
        let label_alpha = app.world().get::<TextColor>(row.label).unwrap().0.alpha();
        assert!(
            (label_alpha - FORM_ROW_INACTIVE_OPACITY).abs() < 1e-3,
            "pass {pass}: inactive_dimmed label alpha should be ~0.55, got {label_alpha}"
        );
    }

    // Crucial: `inactive_dimmed: true` MUST NOT block pointer or keyboard interaction on child controls!
    assert!(app.world().get::<InteractionDisabled>(row.root).is_none());
    assert!(app.world().get::<InteractionDisabled>(scalar.root).is_none());
    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::None {
                width: 400,
                height: 300,
            },
            position: Vec2::new(30.0, 12.0),
        },
    );
    let hit = HitData::new(scalar.scrubber, 0.0, None, None);
    app.world_mut().trigger(PointerPress {
        entity: scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerDragStart {
        entity: scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit,
    });
    app.world_mut().trigger(PointerDrag {
        entity: scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        delta: Vec2::new(9.0, 0.0), // +6px past 3px threshold -> +3 -> 13
        distance: Vec2::new(9.0, 0.0),
    });
    app.world_mut().trigger(PointerDragEnd {
        entity: scalar.scrubber,
        pointer,
        button: PointerButton::Primary,
        distance: Vec2::new(9.0, 0.0),
    });
    app.update();
    assert_eq!(app.world().resource::<RowActions>().scalar_commits, vec![13.0]);

    // Trailing Revert (`↺`) and purple `fx` toggle pill activation & state transitions.
    assert!(app.world().get::<FormRowRevertButton>(revert_btn).is_some());
    assert_eq!(
        *app.world().get::<FormRowDriverToggle>(fx_btn).unwrap(),
        FormRowDriverToggle { active: false }
    );
    let palette = *app.world().resource::<PetalsPalette>();
    assert_eq!(
        app.world().get::<BackgroundColor>(fx_btn).unwrap().0,
        palette.chip
    );

    set_driver_toggle_active(app.world_mut(), fx_btn, true);
    assert_eq!(
        *app.world().get::<FormRowDriverToggle>(fx_btn).unwrap(),
        FormRowDriverToggle { active: true }
    );
    assert_eq!(
        app.world().get::<BackgroundColor>(fx_btn).unwrap().0,
        palette.driver_surface()
    );
    let fx_text_child = app.world().get::<Children>(fx_btn).unwrap()[0];
    assert_eq!(app.world().get::<Text>(fx_text_child).unwrap().0, "fx");
    assert_eq!(
        app.world().get::<TextColor>(fx_text_child).unwrap().0,
        palette.driver_text()
    );

    app.world_mut().trigger(Activate { entity: revert_btn });
    app.world_mut().trigger(Activate { entity: fx_btn });
    app.update();
    assert_eq!(app.world().resource::<RowActions>().reverts, 1);
    assert_eq!(app.world().resource::<RowActions>().fx_toggles, 1);

    // Dynamic `set_override_indicator(..., false)` and `set_inactive_dimmed(..., false)` restore defaults!
    set_override_indicator(app.world_mut(), row.root, false);
    set_inactive_dimmed(app.world_mut(), row.root, false);
    app.update();

    assert_eq!(
        app.world().get::<Node>(row.override_bar).unwrap().display,
        Display::None
    );
    assert_eq!(
        app.world().get::<TextFont>(row.label).unwrap().weight,
        FontWeight::NORMAL
    );
    assert!(
        (app.world().get::<TextColor>(row.label).unwrap().0.alpha() - 1.0).abs() < 1e-4,
        "clearing inactive_dimmed must restore full 1.0 label opacity"
    );
}

#[test]
fn dimension_input_unit_cycling_keyword_collapse_bounds_and_raw_spelling() {
    use crate::{
        DimensionEditCancelled, DimensionInputState, DimensionUnitSelectorMode,
        DimensionValueChange, PetalsDimensionInputProps, PetalsDimensionUnit, ScalarPrefixAccent,
        cycle_dimension_unit, is_dimension_input_active, set_dimension_unit, spawn_dimension_input,
        sync_dimension_input,
    };
    use bevy::picking::{
        events::{PointerDrag, PointerDragEnd, PointerDragStart, PointerPress, PointerRelease},
        pointer::PointerButton,
    };

    #[derive(Resource, Default)]
    struct DimLog {
        changes: Vec<(PetalsDimensionUnit, Option<f64>, String, bool)>,
        cancelled: Vec<(PetalsDimensionUnit, String)>,
    }

    let mut app = test_app();
    app.init_resource::<DimLog>();
    let root = app.world_mut().spawn(Node::default()).id();

    let props = PetalsDimensionInputProps::new(PetalsDimensionUnit::Px, "320")
        .with_raw_display_text(Some("320.0".into()))
        .with_bounds(Some(0.0), Some(1920.0), Some(0.0), None)
        .with_step(Some(1.0))
        .with_prefix("W")
        .with_axis_accent(ScalarPrefixAccent::X)
        .with_selector_mode(DimensionUnitSelectorMode::Cycle);
    let parts = spawn_dimension_input(app.world_mut(), root, props);

    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<DimLog>| {
            log.changes.push((
                ev.unit,
                ev.value,
                ev.formatted_number.clone(),
                ev.committed,
            ));
        },
    );
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionEditCancelled>, mut log: ResMut<DimLog>| {
            log.cancelled.push((ev.unit, ev.restored_text.clone()));
        },
    );
    app.update();

    // Initial state: numeric scalar visible, raw display spelling preserved, pill displays "px".
    assert_eq!(
        app.world().get::<Node>(parts.scalar.root).unwrap().display,
        Display::Flex
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "320.0"
    );
    assert_eq!(app.world().get::<Text>(parts.unit_label).unwrap().0, "px");

    // Drag scrubbing the embedded scalar emits live + committed `DimensionValueChange`.
    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::None {
                width: 400,
                height: 300,
            },
            position: Vec2::new(40.0, 12.0),
        },
    );
    let hit = HitData::new(parts.scalar.scrubber, 0.0, None, None);
    app.world_mut().trigger(PointerPress {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerDragStart {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
    });
    app.world_mut().trigger(PointerDrag {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        delta: Vec2::new(11.0, 0.0), // 8px beyond 3px threshold -> +4.0 at step 1.0 -> 324
        distance: Vec2::new(11.0, 0.0),
    });
    app.world_mut().trigger(PointerDragEnd {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        distance: Vec2::new(11.0, 0.0),
    });
    app.update();

    assert_eq!(
        app.world().resource::<DimLog>().changes,
        vec![
            (PetalsDimensionUnit::Px, Some(324.0), "324".into(), false),
            (PetalsDimensionUnit::Px, Some(324.0), "324".into(), true),
        ]
    );
    app.world_mut().resource_mut::<DimLog>().changes.clear();

    // Switching to `Fit` hides the scalar input, expands pill to "Fit", and remembers `324`.
    assert!(set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Fit
    ));
    app.update();
    assert_eq!(
        app.world().get::<Node>(parts.scalar.root).unwrap().display,
        Display::None
    );
    assert_eq!(app.world().get::<Text>(parts.unit_label).unwrap().0, "Fit");
    assert_eq!(
        app.world().get::<Node>(parts.unit_button).unwrap().flex_grow,
        1.0
    );
    assert_eq!(
        app.world().resource::<DimLog>().changes,
        vec![(PetalsDimensionUnit::Fit, None, String::new(), true)]
    );
    app.world_mut().resource_mut::<DimLog>().changes.clear();

    // Activating the unit pill in Cycle mode advances `Fit -> Fill -> Px` and restores `324`!
    app.world_mut().trigger(Activate {
        entity: parts.unit_button,
    });
    app.update();
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Fill
    );
    assert_eq!(app.world().get::<Text>(parts.unit_label).unwrap().0, "Fill");

    assert_eq!(
        cycle_dimension_unit(app.world_mut(), parts.root),
        Some(PetalsDimensionUnit::Px)
    );
    app.update();
    assert_eq!(
        app.world().get::<Node>(parts.scalar.root).unwrap().display,
        Display::Flex
    );
    assert_eq!(app.world().get::<Text>(parts.unit_label).unwrap().0, "px");
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "324"
    );
    assert_eq!(
        app.world().resource::<DimLog>().changes.last(),
        Some(&(PetalsDimensionUnit::Px, Some(324.0), "324".into(), true))
    );

    // External `sync_dimension_input` does NOT overwrite live draft while scalar is focused.
    app.world_mut().trigger(PointerPress {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerRelease {
        entity: parts.scalar.scrubber,
        pointer,
        button: PointerButton::Primary,
        hit,
    });
    app.update();
    assert!(is_dimension_input_active(app.world(), parts.root));
    app.world_mut()
        .get_mut::<EditableText>(parts.scalar.text_input)
        .unwrap()
        .editor_mut()
        .set_text("512");
    sync_dimension_input(
        app.world_mut(),
        parts.root,
        &PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Vw, 85.0),
    );
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Px
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "512"
    );

    // Pressing Escape cancels editing and emits `DimensionEditCancelled`.
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    assert_eq!(
        app.world().resource::<DimLog>().cancelled,
        vec![(PetalsDimensionUnit::Px, "324".into())]
    );
}

#[test]
fn dimension_input_dropdown_mode_and_allowed_unit_filtering() {
    use crate::{
        DimensionInputState, DimensionUnitSelectorMode, DimensionValueChange,
        PetalsDimensionInputProps, PetalsDimensionUnit, is_dimension_input_active,
        set_dimension_unit, spawn_dimension_input,
    };

    #[derive(Resource, Default)]
    struct Changes(Vec<(PetalsDimensionUnit, Option<f64>)>);

    let mut app = test_app();
    app.init_resource::<Changes>();
    app.world_mut().spawn((Window::default(), PrimaryWindow));
    let root = app.world_mut().spawn(Node::default()).id();

    // `.position` role disallows `Fit` and `Fill`, allowing only `Px | Pct | Vw | Vh`.
    let props = PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, -24.0)
        .with_allowed_units(PetalsDimensionUnit::NUMERIC_ONLY)
        .with_selector_mode(DimensionUnitSelectorMode::Dropdown);
    let parts = spawn_dimension_input(app.world_mut(), root, props);
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<Changes>| {
            log.0.push((ev.unit, ev.value));
        },
    );
    app.update();

    // Disallowed units (`Fit`, `Fill`) are rejected cleanly.
    assert!(!set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Fit
    ));
    assert!(!set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Fill
    ));

    // Clicking the pill in Dropdown mode spawns an anchored dropdown with exactly 4 rows.
    app.world_mut().trigger(Activate {
        entity: parts.unit_button,
    });
    app.update();
    assert!(is_dimension_input_active(app.world(), parts.root));

    let rows: Vec<(Entity, String)> = {
        let mut q = app.world_mut().query::<(Entity, &DropdownRow)>();
        q.iter(app.world())
            .map(|(e, r)| (e, r.id.clone()))
            .collect()
    };
    assert_eq!(rows.len(), 4);
    let pct_row = rows
        .iter()
        .find(|(_, id)| id == "pct")
        .map(|(e, _)| *e)
        .expect("pct option must be present");

    // Selecting `% Parent` updates the unit, preserves `-24`, closes dropdown, and emits commit!
    app.world_mut().trigger(Activate { entity: pct_row });
    app.update();
    assert!(!is_dimension_input_active(app.world(), parts.root));
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Pct
    );
    assert_eq!(app.world().get::<Text>(parts.unit_label).unwrap().0, "%");
    assert_eq!(
        app.world().resource::<Changes>().0,
        vec![(PetalsDimensionUnit::Pct, Some(-24.0))]
    );
}

#[test]
fn regression_p1_18_external_keyword_sync_updates_numeric_fallback() {
    use crate::{
        DimensionValueChange, PetalsDimensionInputProps, PetalsDimensionUnit, set_dimension_unit,
        spawn_dimension_input, sync_dimension_input,
    };

    #[derive(Resource, Default)]
    struct Log(Vec<(PetalsDimensionUnit, Option<f64>, String)>);

    let mut app = test_app();
    app.init_resource::<Log>();
    let root = app.world_mut().spawn(Node::default()).id();

    let parts = spawn_dimension_input(
        app.world_mut(),
        root,
        PetalsDimensionInputProps::keyword(PetalsDimensionUnit::Fit, 10.0),
    );
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<Log>| {
            log.0.push((ev.unit, ev.value, ev.formatted_number.clone()));
        },
    );
    app.update();

    sync_dimension_input(
        app.world_mut(),
        parts.root,
        &PetalsDimensionInputProps::keyword(PetalsDimensionUnit::Fit, 42.0),
    );
    assert!(set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Px
    ));
    app.update();

    assert_eq!(
        app.world().resource::<Log>().0,
        vec![(PetalsDimensionUnit::Px, Some(42.0), "42".into())]
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "42"
    );
}

#[test]
fn regression_p1_19_open_dropdown_protects_embedded_scalar_from_sync() {
    use crate::{
        DimensionInputState, DimensionUnitSelectorMode, PetalsDimensionInputProps,
        PetalsDimensionUnit, ScalarInputConfig, is_dimension_input_active, spawn_dimension_input,
        sync_dimension_input,
    };

    let mut app = test_app();
    app.world_mut().spawn((Window::default(), PrimaryWindow));
    let root = app.world_mut().spawn(Node::default()).id();

    let props = PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, 320.0)
        .with_selector_mode(DimensionUnitSelectorMode::Dropdown);
    let parts = spawn_dimension_input(app.world_mut(), root, props);
    app.update();

    // Open dropdown while scalar is idle.
    app.world_mut().trigger(Activate {
        entity: parts.unit_button,
    });
    app.update();
    assert!(is_dimension_input_active(app.world(), parts.root));

    // External sync arrives with Vw(85) — both parent and embedded scalar must stay at Px(320).
    sync_dimension_input(
        app.world_mut(),
        parts.root,
        &PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Vw, 85.0),
    );
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Px
    );
    assert_eq!(app.world().get::<Text>(parts.unit_label).unwrap().0, "px");
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "320"
    );
    assert_eq!(
        app.world()
            .get::<ScalarInputConfig>(parts.scalar.root)
            .unwrap()
            .fallback_value,
        320.0
    );
}

#[test]
fn regression_p1_20_unit_switch_during_active_edit_commits_valid_and_rejects_invalid_draft() {
    use crate::{
        DimensionInputState, DimensionValueChange, PetalsDimensionInputProps, PetalsDimensionUnit,
        is_dimension_input_active, set_dimension_unit, spawn_dimension_input,
    };
    use bevy::picking::{
        events::{PointerPress, PointerRelease},
        pointer::PointerButton,
    };

    #[derive(Resource, Default)]
    struct Log(Vec<(PetalsDimensionUnit, Option<f64>, String, bool)>);

    let mut app = test_app();
    app.init_resource::<Log>();
    let root = app.world_mut().spawn(Node::default()).id();

    let props = PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, 320.0)
        .with_hard_range(Some(0.0), None);
    let parts = spawn_dimension_input(app.world_mut(), root, props);
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<Log>| {
            log.0.push((
                ev.unit,
                ev.value,
                ev.formatted_number.clone(),
                ev.committed,
            ));
        },
    );
    app.update();

    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::None {
                width: 400,
                height: 300,
            },
            position: Vec2::new(40.0, 12.0),
        },
    );
    let hit = HitData::new(parts.scalar.scrubber, 0.0, None, None);

    // Focus scalar and type invalid draft -> unit switch must be rejected cleanly.
    app.world_mut().trigger(PointerPress {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerRelease {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
    });
    app.update();
    assert!(is_dimension_input_active(app.world(), parts.root));

    app.world_mut()
        .get_mut::<EditableText>(parts.scalar.text_input)
        .unwrap()
        .editor_mut()
        .set_text("abc");
    assert!(!set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Pct
    ));
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Px
    );
    assert!(app.world().resource::<Log>().0.is_empty());

    // Now type valid draft `512` and switch to `Pct` -> draft must be committed, not discarded!
    app.world_mut()
        .get_mut::<EditableText>(parts.scalar.text_input)
        .unwrap()
        .editor_mut()
        .set_text("512");
    assert!(set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Pct
    ));
    app.update();
    assert!(!is_dimension_input_active(app.world(), parts.root));
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Pct
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "512"
    );
    assert_eq!(
        app.world().resource::<Log>().0,
        vec![(PetalsDimensionUnit::Pct, Some(512.0), "512".into(), true)]
    );

    // Switching to keyword `Fit` while editing `777` exits edit mode and remembers `777`.
    app.world_mut().trigger(PointerPress {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerRelease {
        entity: parts.scalar.scrubber,
        pointer,
        button: PointerButton::Primary,
        hit,
    });
    app.update();
    app.world_mut()
        .get_mut::<EditableText>(parts.scalar.text_input)
        .unwrap()
        .editor_mut()
        .set_text("777");
    assert!(set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Fit
    ));
    app.update();
    assert!(!is_dimension_input_active(app.world(), parts.root));
    assert_eq!(
        app.world()
            .get::<DimensionInputState>(parts.root)
            .unwrap()
            .last_numeric_value,
        777.0
    );
}

#[test]
fn regression_p1_21_cancel_after_live_preview_restores_committed_fallback() {
    use crate::{
        DimensionValueChange, PetalsDimensionInputProps, PetalsDimensionUnit, ScalarEditCancelled,
        ScalarValueChange, set_dimension_unit, spawn_dimension_input,
    };

    #[derive(Resource, Default)]
    struct Log(Vec<(PetalsDimensionUnit, Option<f64>, bool)>);

    let mut app = test_app();
    app.init_resource::<Log>();
    let root = app.world_mut().spawn(Node::default()).id();

    let parts = spawn_dimension_input(
        app.world_mut(),
        root,
        PetalsDimensionInputProps::new(PetalsDimensionUnit::Px, ""),
    );
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<Log>| {
            log.0.push((ev.unit, ev.value, ev.committed));
        },
    );
    app.update();

    // Live preview emits 12 (uncommitted), then edit is cancelled back to empty `""`.
    app.world_mut().trigger(ScalarValueChange {
        entity: parts.scalar.root,
        value: 12.0,
        formatted: "12".into(),
        committed: false,
    });
    app.world_mut().trigger(ScalarEditCancelled {
        entity: parts.scalar.root,
        restored_text: String::new(),
    });
    app.update();
    app.world_mut().resource_mut::<Log>().0.clear();

    // Switching Px -> Fit -> Px must restore 0.0 (not cancelled 12.0).
    assert!(set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Fit
    ));
    assert!(set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Px
    ));
    app.update();
    assert_eq!(
        app.world().resource::<Log>().0.last(),
        Some(&(PetalsDimensionUnit::Px, Some(0.0), true))
    );
}

#[test]
fn regression_p1_22_disallowed_unit_normalized_and_escapable() {
    use crate::{
        DimensionInputState, DimensionUnitSelectorMode, PetalsDimensionInputProps,
        PetalsDimensionUnit, spawn_dimension_input,
    };

    let mut app = test_app();
    let root = app.world_mut().spawn(Node::default()).id();

    // Spawn with Fit when only Px is allowed -> immediately normalized to Px & visible scalar.
    let props = PetalsDimensionInputProps::keyword(PetalsDimensionUnit::Fit, 100.0)
        .with_allowed_units(vec![PetalsDimensionUnit::Px])
        .with_selector_mode(DimensionUnitSelectorMode::Cycle);
    let parts = spawn_dimension_input(app.world_mut(), root, props);
    app.update();

    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Px
    );
    assert_eq!(
        app.world().get::<Node>(parts.scalar.root).unwrap().display,
        Display::Flex
    );

    // Even if state somehow holds a disallowed unit with a 1-element allowed list, pill click escapes it.
    app.world_mut()
        .get_mut::<DimensionInputState>(parts.root)
        .unwrap()
        .unit = PetalsDimensionUnit::Fit;
    app.world_mut().trigger(Activate {
        entity: parts.unit_button,
    });
    app.update();
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Px
    );
}

#[test]
fn regression_p2_08_unit_switch_preserves_display_spelling_and_invalidates_on_negative_clamp() {
    use crate::{
        DimensionValueChange, PetalsDimensionInputProps, PetalsDimensionUnit, set_dimension_unit,
        spawn_dimension_input,
    };

    #[derive(Resource, Default)]
    struct Log(Vec<(PetalsDimensionUnit, Option<f64>, String)>);

    let mut app = test_app();
    app.init_resource::<Log>();
    let root = app.world_mut().spawn(Node::default()).id();

    let props = PetalsDimensionInputProps::new(PetalsDimensionUnit::Px, "320")
        .with_raw_display_text(Some("320.00".into()));
    let parts = spawn_dimension_input(app.world_mut(), root, props);
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<Log>| {
            log.0.push((ev.unit, ev.value, ev.formatted_number.clone()));
        },
    );
    app.update();

    assert!(set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Pct
    ));
    app.update();
    assert_eq!(
        app.world().resource::<Log>().0,
        vec![(PetalsDimensionUnit::Pct, Some(320.0), "320.00".into())]
    );

    // Tiny negative value `-1e-10` with hard_min 0.0 must clamp to `0` and NOT preserve `-1e-10`.
    let clamped_props = PetalsDimensionInputProps::new(PetalsDimensionUnit::Px, "-1e-10")
        .with_hard_range(Some(0.0), None);
    let clamped_parts = spawn_dimension_input(app.world_mut(), root, clamped_props);
    app.world_mut().resource_mut::<Log>().0.clear();
    app.world_mut().entity_mut(clamped_parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<Log>| {
            log.0.push((ev.unit, ev.value, ev.formatted_number.clone()));
        },
    );
    app.update();

    assert!(set_dimension_unit(
        app.world_mut(),
        clamped_parts.root,
        PetalsDimensionUnit::Pct
    ));
    app.update();
    assert_eq!(
        app.world().resource::<Log>().0,
        vec![(PetalsDimensionUnit::Pct, Some(0.0), "0".into())]
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(clamped_parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "0"
    );
}

#[test]
fn regression_r2_p1_13_active_sync_enforces_unit_policy_dropdown_and_hard_bounds() {
    use crate::{
        DimensionInputState, DimensionUnitSelectorMode, DimensionValueChange, DropdownRow,
        PetalsDimensionInputProps, PetalsDimensionUnit, ScalarInputConfig, ValidationState,
        is_dimension_input_active, spawn_dimension_input, sync_dimension_input,
    };
    use bevy::picking::{
        events::{PointerPress, PointerRelease},
        pointer::PointerButton,
    };

    #[derive(Resource, Default)]
    struct Log(Vec<(PetalsDimensionUnit, Option<f64>, String, bool)>);

    let mut app = test_app();
    app.init_resource::<Log>();
    app.world_mut().spawn((Window::default(), PrimaryWindow));
    let root = app.world_mut().spawn(Node::default()).id();

    // 1. Exact reproducer: Spawn Px(320), begin editing, sync allowed_units = [Pct], commit draft.
    let parts = spawn_dimension_input(
        app.world_mut(),
        root,
        PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, 320.0),
    );
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<Log>| {
            log.0.push((
                ev.unit,
                ev.value,
                ev.formatted_number.clone(),
                ev.committed,
            ));
        },
    );
    app.update();

    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::None {
                width: 400,
                height: 300,
            },
            position: Vec2::new(40.0, 12.0),
        },
    );
    let hit = HitData::new(parts.scalar.scrubber, 0.0, None, None);
    app.world_mut().trigger(PointerPress {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerRelease {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
    });
    app.update();
    assert!(is_dimension_input_active(app.world(), parts.root));

    // Sync narrows allowed_units to [Pct] while editing.
    sync_dimension_input(
        app.world_mut(),
        parts.root,
        &PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Pct, 50.0)
            .with_allowed_units(vec![PetalsDimensionUnit::Pct]),
    );
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Pct
    );
    assert_eq!(app.world().get::<Text>(parts.unit_label).unwrap().0, "%");

    // User types a valid numeric draft "42" and commits with Enter.
    app.world_mut()
        .get_mut::<EditableText>(parts.scalar.text_input)
        .unwrap()
        .editor_mut()
        .set_text("42");
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Enter);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    app.update();

    assert_eq!(
        app.world().resource::<Log>().0,
        vec![(PetalsDimensionUnit::Pct, Some(42.0), "42".into(), true)]
    );

    // 2. Open dropdown is dismissed when allowed_units changes so stale options cannot remain.
    sync_dimension_input(
        app.world_mut(),
        parts.root,
        &PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, 100.0)
            .with_allowed_units(PetalsDimensionUnit::ALL.to_vec())
            .with_selector_mode(DimensionUnitSelectorMode::Dropdown),
    );
    app.world_mut().trigger(Activate {
        entity: parts.unit_button,
    });
    app.update();
    assert!(
        app.world()
            .get::<DimensionInputState>(parts.root)
            .unwrap()
            .open_dropdown
            .is_some()
    );

    sync_dimension_input(
        app.world_mut(),
        parts.root,
        &PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Pct, 60.0)
            .with_allowed_units(vec![PetalsDimensionUnit::Pct, PetalsDimensionUnit::Vw])
            .with_selector_mode(DimensionUnitSelectorMode::Dropdown),
    );
    app.update();
    assert!(
        app.world()
            .get::<DimensionInputState>(parts.root)
            .unwrap()
            .open_dropdown
            .is_none()
    );
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Pct
    );
    let stale_rows = app
        .world_mut()
        .query::<&DropdownRow>()
        .iter(app.world())
        .count();
    assert_eq!(stale_rows, 0, "obsolete dropdown options must be dismissed");

    // 3. Active hard-bound tightening rejects out-of-bounds commits and reconciles on cancel.
    sync_dimension_input(
        app.world_mut(),
        parts.root,
        &PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, 320.0),
    );
    app.world_mut().resource_mut::<Log>().0.clear();
    app.world_mut().trigger(PointerPress {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerRelease {
        entity: parts.scalar.scrubber,
        pointer,
        button: PointerButton::Primary,
        hit,
    });
    app.update();

    sync_dimension_input(
        app.world_mut(),
        parts.root,
        &PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, 80.0)
            .with_hard_range(Some(0.0), Some(100.0)),
    );
    assert!(matches!(
        app.world()
            .get::<ScalarInputConfig>(parts.scalar.root)
            .unwrap()
            .validation,
        ValidationState::Error(_)
    ));

    // Trying to commit 200 under tightened hard_max=100 must fail.
    app.world_mut()
        .get_mut::<EditableText>(parts.scalar.text_input)
        .unwrap()
        .editor_mut()
        .set_text("200");
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Enter);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    app.update();
    assert!(app.world().resource::<Log>().0.is_empty());

    // Cancelling with Escape reconciles the pending external sync cleanly to Px(80).
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    app.update();
    assert!(!is_dimension_input_active(app.world(), parts.root));
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "80"
    );
    assert_eq!(
        app.world()
            .get::<ScalarInputConfig>(parts.scalar.root)
            .unwrap()
            .fallback_value,
        80.0
    );

    // 4. Shrinking allowed_units to keyword-only [Fit] during active scalar edit exits edit cleanly.
    app.world_mut().trigger(PointerPress {
        entity: parts.scalar.scrubber,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 400,
                    height: 300,
                },
                position: Vec2::new(40.0, 12.0),
            },
        ),
        button: PointerButton::Primary,
        hit: HitData::new(parts.scalar.scrubber, 0.0, None, None),
        count: 1,
    });
    app.world_mut().trigger(PointerRelease {
        entity: parts.scalar.scrubber,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 400,
                    height: 300,
                },
                position: Vec2::new(40.0, 12.0),
            },
        ),
        button: PointerButton::Primary,
        hit: HitData::new(parts.scalar.scrubber, 0.0, None, None),
    });
    app.update();
    assert!(is_dimension_input_active(app.world(), parts.root));

    sync_dimension_input(
        app.world_mut(),
        parts.root,
        &PetalsDimensionInputProps::keyword(PetalsDimensionUnit::Fit, 80.0)
            .with_allowed_units(vec![PetalsDimensionUnit::Fit]),
    );
    app.update();
    assert!(!is_dimension_input_active(app.world(), parts.root));
    assert_eq!(
        app.world().get::<DimensionInputState>(parts.root).unwrap().unit,
        PetalsDimensionUnit::Fit
    );
    assert_eq!(
        app.world().get::<Node>(parts.scalar.root).unwrap().display,
        Display::None
    );
}

#[test]
fn regression_r2_p1_14_scalar_rounding_preserves_finite_output_and_hard_bounds() {
    use crate::{
        DimensionValueChange, PetalsDimensionInputProps, PetalsDimensionUnit,
        PetalsScalarInputProps, ValidationState, clean_scalar_float,
        compute_scalar_drag_value_with_bounds, format_scalar_value, parse_scalar_text,
        spawn_dimension_input, validate_scalar_text,
    };
    use bevy::picking::{
        events::{PointerPress, PointerRelease},
        pointer::PointerButton,
    };

    // Reproducer A: extreme finite inputs never overflow `* 1_000_000.0` to `inf`.
    for v in [1e308_f64, -1e308, f64::MAX, -f64::MAX, 1e20] {
        let cleaned = clean_scalar_float(v, true, 6);
        assert!(cleaned.is_finite(), "clean_scalar_float overflowed for {v}");
        let props = PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, v);
        assert!(
            !props.raw_text.contains("inf") && !props.raw_text.contains("NaN"),
            "non-finite dimension text for {v}: {}",
            props.raw_text
        );
        assert_eq!(parse_scalar_text(&props.raw_text, true), Some(v));

        let scalar_props = PetalsScalarInputProps::from_number(v, true);
        assert_eq!(parse_scalar_text(&scalar_props.raw_text, true), Some(v));

        let zero_dec = format_scalar_value(v, true, 0, 0);
        assert!(!zero_dec.contains("inf") && !zero_dec.contains("NaN"));
        assert_eq!(parse_scalar_text(&zero_dec, true), Some(v));
    }

    // Reproducer B: `with_decimals(0, 2)` + `hard_max = 1.006` must not round up to `1.01`.
    let clamped_hi = compute_scalar_drag_value_with_bounds(
        1.0,
        1.0,
        true,
        None,
        Some(1.006),
        None,
        Some(1.006),
        Some(1.0),
        false,
        2,
    );
    assert!(
        clamped_hi <= 1.006,
        "clamped value {clamped_hi} exceeded hard_max 1.006"
    );
    assert_eq!(clamped_hi, 1.006);

    // Symmetric lower bound: `hard_min = 1.004` with `max_decimals = 2` must not round down to `1.0`.
    let clamped_lo = compute_scalar_drag_value_with_bounds(
        2.0,
        -2.0,
        true,
        Some(1.004),
        None,
        Some(1.004),
        None,
        Some(1.0),
        false,
        2,
    );
    assert!(
        clamped_lo >= 1.004,
        "clamped value {clamped_lo} fell below hard_min 1.004"
    );
    assert_eq!(clamped_lo, 1.004);

    // End-to-end arrow-up step on mounted PetalsDimensionInput respects hard_max and preserves precision.
    #[derive(Resource, Default)]
    struct Log(Vec<(Option<f64>, String)>);

    let mut app = test_app();
    app.init_resource::<Log>();
    let root = app.world_mut().spawn(Node::default()).id();
    let props = PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, 1.0)
        .with_decimals(0, 2)
        .with_hard_range(None, Some(1.006));
    let parts = spawn_dimension_input(app.world_mut(), root, props);
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<Log>| {
            log.0.push((ev.value, ev.formatted_number.clone()));
        },
    );
    app.update();

    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::None {
                width: 400,
                height: 300,
            },
            position: Vec2::new(40.0, 12.0),
        },
    );
    let hit = HitData::new(parts.scalar.scrubber, 0.0, None, None);
    app.world_mut().trigger(PointerPress {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerRelease {
        entity: parts.scalar.scrubber,
        pointer,
        button: PointerButton::Primary,
        hit,
    });
    app.update();

    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::ArrowUp);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();
    app.update();

    let last = app
        .world()
        .resource::<Log>()
        .0
        .last()
        .cloned()
        .expect("arrow step must emit DimensionValueChange");
    assert_eq!(last.0, Some(1.006));
    assert_eq!(last.1, "1.006");
    assert_eq!(
        validate_scalar_text(&last.1, true, None, Some(1.006)),
        ValidationState::Valid
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "1.006"
    );
}

#[test]
fn regression_r2_p1_15_cancel_preserves_precise_committed_fallback_behind_rounded_display() {
    use crate::{
        DimensionInputState, DimensionValueChange, PetalsDimensionInputProps, PetalsDimensionUnit,
        ScalarInputConfig, set_dimension_unit, spawn_dimension_input,
    };
    use bevy::picking::{
        events::{PointerCancel, PointerDrag, PointerPress},
        pointer::PointerButton,
    };

    #[derive(Resource, Default)]
    struct Log(Vec<(PetalsDimensionUnit, Option<f64>, String, bool)>);

    let mut app = test_app();
    app.init_resource::<Log>();
    let root = app.world_mut().spawn(Node::default()).id();

    let precise = 0.0000004_f64;
    let props = PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, precise);
    assert_eq!(props.raw_text, "0");
    let parts = spawn_dimension_input(app.world_mut(), root, props);
    app.world_mut().entity_mut(parts.root).observe(
        |ev: On<DimensionValueChange>, mut log: ResMut<Log>| {
            log.0.push((
                ev.unit,
                ev.value,
                ev.formatted_number.clone(),
                ev.committed,
            ));
        },
    );
    app.update();

    // Begin a scrub, generate a live preview, then cancel the scrub.
    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::None {
                width: 400,
                height: 300,
            },
            position: Vec2::new(40.0, 12.0),
        },
    );
    let hit = HitData::new(parts.scalar.scrubber, 0.0, None, None);
    app.world_mut().trigger(PointerPress {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().trigger(PointerDrag {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        distance: Vec2::new(20.0, 0.0),
        delta: Vec2::new(20.0, 0.0),
    });
    app.update();
    assert!(
        app.world()
            .resource::<Log>()
            .0
            .iter()
            .any(|(_, v, _, committed)| !committed && v.is_some_and(|n| n > 0.5)),
        "drag must emit a live preview"
    );

    app.world_mut().trigger(PointerCancel {
        entity: parts.scalar.scrubber,
        pointer: pointer.clone(),
        hit: hit.clone(),
    });
    app.update();

    // Authoritative numeric state must be restored to 0.0000004 (NOT rounded display 0.0).
    assert_eq!(
        app.world()
            .get::<DimensionInputState>(parts.root)
            .unwrap()
            .last_numeric_value,
        precise
    );
    assert_eq!(
        app.world()
            .get::<ScalarInputConfig>(parts.scalar.root)
            .unwrap()
            .fallback_value,
        precise
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(parts.scalar.text_input)
            .unwrap()
            .value()
            .to_string(),
        "0"
    );

    // Switching through Fit and back to Px must preserve 0.0000004.
    app.world_mut().resource_mut::<Log>().0.clear();
    assert!(set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Fit
    ));
    assert!(set_dimension_unit(
        app.world_mut(),
        parts.root,
        PetalsDimensionUnit::Px
    ));
    app.update();
    assert_eq!(
        app.world().resource::<Log>().0.last(),
        Some(&(PetalsDimensionUnit::Px, Some(precise), "0".into(), true))
    );
}

#[test]
fn petals_plugin_preserves_existing_default_font_asset() {
    use bevy::asset::AssetId;

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Font>();

    let sentinel_bytes = b"sentinel-default-font".to_vec();
    app.world_mut()
        .resource_mut::<Assets<Font>>()
        .insert(AssetId::default(), Font::from_bytes(sentinel_bytes.clone()))
        .expect("insert default font asset");

    // Adding PetalsPlugin after TextPlugin/init_asset::<Font> must NOT overwrite `Assets<Font>`
    // or wipe out Bevy's built-in `AssetId::default()` font handle.
    app.add_plugins(PetalsPlugin);

    let fonts = app.world().resource::<Assets<Font>>();
    let default_font = fonts
        .get(AssetId::default())
        .expect("PetalsPlugin must preserve pre-existing AssetId::default() font");
    assert_eq!(default_font.data.as_ref(), sentinel_bytes.as_slice());
}
