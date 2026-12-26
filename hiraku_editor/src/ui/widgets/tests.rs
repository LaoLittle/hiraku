use super::*;
use crate::ui::multi_window::{DetachablePanel, DetachedWindowInfo, MultiWindowManager};
use bevy::{
    camera::NormalizedRenderTarget,
    input::{mouse::MouseScrollUnit, touch::TouchPhase},
    input_focus::{FocusCause, InputFocus},
    picking::{
        backend::HitData,
        events::{Pointer, PointerScroll},
        pointer::{Location, PointerId},
    },
    text::{EditableText, FontCx, LayoutCx, apply_text_edits},
    window::{PrimaryWindow, WindowResolution},
};

#[derive(Resource, Default)]
struct Edits(Vec<PropertyEdit>);
fn setup() -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins(EditorWidgetsPlugin)
        .init_resource::<Edits>()
        .init_resource::<ButtonInput<KeyCode>>();
    let root = app
        .world_mut()
        .spawn(Node::default())
        .observe(|ev: On<PropertyEdited<u8>>, mut edits: ResMut<Edits>| {
            edits.0.push(ev.edit.clone())
        })
        .id();
    (app, root)
}
fn row(key: u8, value: &str) -> PropertyRow<u8> {
    PropertyRow {
        key,
        label: format!("Field {key}"),
        control: PropertyControl::Text {
            value: value.into(),
            mono: false,
            placeholder: String::new(),
            autocomplete: None,
        },
        state: default(),
        quick_picks: vec![],
        notice: None,
    }
}
fn mount(world: &mut World, root: Entity, generation: u64, rows: Vec<PropertyRow<u8>>) {
    mount_or_reconcile_property_form(
        world,
        root,
        generation,
        PropertyForm {
            sections: vec![PropertySection {
                id: "main",
                title: None,
                collapsible: None,
                rows,
            }],
        },
    );
    world.flush();
}
fn input(world: &mut World, key: u8) -> Entity {
    world
        .query_filtered::<(Entity, &PropertyBinding<u8>), With<EditableText>>()
        .iter(world)
        .find(|(_, b)| b.key == key)
        .unwrap()
        .0
}
/// Runs Bevy's real `apply_text_edits` system, which triggers `TextEditChange` for every
/// `EditableText` whose layout generation is stale (exactly like a caret move or an edit).
/// `TextEditChange` cannot be constructed outside `bevy_text`, so this mirrors runtime behavior.
fn change(world: &mut World, entity: Entity) {
    use bevy::ecs::system::RunSystemOnce;
    assert!(world.get::<EditableText>(entity).is_some());
    world.init_resource::<FontCx>();
    world.init_resource::<LayoutCx>();
    world.init_resource::<bevy::clipboard::Clipboard>();
    world.run_system_once(apply_text_edits).unwrap();
    world.flush();
}
fn value(world: &World, e: Entity) -> String {
    world.get::<EditableText>(e).unwrap().value().to_string()
}

#[test]
fn initial_seed_cursor_motion_and_programmatic_changes_are_silent() {
    let (mut app, root) = setup();
    let w = app.world_mut();
    mount(w, root, 1, vec![row(1, "initial")]);
    let e = input(w, 1);
    assert_eq!(value(w, e), "initial");
    assert!(w.resource::<Edits>().0.is_empty());
    w.resource_mut::<InputFocus>().set(e, FocusCause::Navigated);
    change(w, e);
    assert!(w.resource::<Edits>().0.is_empty());
    w.get_mut::<EditableText>(e)
        .unwrap()
        .editor_mut()
        .set_text("changed");
    change(w, e);
    change(w, e);
    assert_eq!(
        w.resource::<Edits>().0,
        [PropertyEdit::Text("changed".into())]
    );
    assert_eq!(w.get::<FieldSync>(e).unwrap().last_committed, "changed");
    w.resource_mut::<InputFocus>().clear();
    mount(w, root, 2, vec![row(1, "external")]);
    assert_eq!(value(w, e), "external");
    change(w, e);
    assert_eq!(w.get::<FieldSync>(e).unwrap().pending_seed, None);
    assert_eq!(w.resource::<Edits>().0.len(), 1);
}

#[test]
fn keyed_reconciliation_preserves_live_text_and_updates_siblings() {
    let (mut app, root) = setup();
    let w = app.world_mut();
    mount(w, root, 1, vec![row(1, "a"), row(2, "b"), row(3, "c")]);
    let e = input(w, 1);
    let sibling = input(w, 2);
    let removed = input(w, 3);
    w.resource_mut::<InputFocus>().set(e, FocusCause::Navigated);
    w.get_mut::<EditableText>(e)
        .unwrap()
        .editor_mut()
        .set_text("編集中");
    change(w, e);
    let generation = w.get::<EditableText>(e).unwrap().editor().generation();
    mount(w, root, 2, vec![row(1, "old"), row(2, "new"), row(3, "c")]);
    assert_eq!(input(w, 1), e);
    let mut first = row(1, "still old");
    first.state.validation = ValidationState::Incomplete;
    first.notice = Some(InlineNoticeSpec {
        severity: NoticeSeverity::Warning,
        title: None,
        message: "Incomplete".into(),
    });
    mount(w, root, 3, vec![row(4, "added"), first, row(2, "newer")]);
    assert_eq!(input(w, 1), e);
    assert_eq!(value(w, e), "編集中");
    assert_eq!(
        w.get::<EditableText>(e).unwrap().editor().generation(),
        generation
    );
    assert_eq!(w.resource::<InputFocus>().get(), Some(e));
    assert_eq!(w.get::<PropertyBinding<u8>>(e).unwrap().form_generation, 3);
    assert_eq!(value(w, sibling), "newer");
    assert!(w.get_entity(removed).is_err());
    let state = w.get::<PropertyFormState<u8>>(root).unwrap();
    assert_eq!(
        w.get::<ValidationState>(state.rows[&1]),
        Some(&ValidationState::Incomplete)
    );
    assert_eq!(
        w.get::<Children>(state.sections["main"].body)
            .unwrap()
            .to_vec(),
        [state.rows[&4], state.rows[&1], state.rows[&2]]
    );
    assert_eq!(w.query::<&InlineNoticeSpec>().iter(w).count(), 1);
    mount(w, root, 4, vec![row(2, "b")]);
    assert_eq!(value(w, e), "編集中");
    w.resource_mut::<InputFocus>().clear();
    app.update();
    assert!(app.world().get_entity(e).is_err());
}
#[test]
fn numbers_preserve_drafts_and_validate_without_formatting() {
    let (mut app, root) = setup();
    let w = app.world_mut();
    for raw in ["-", "0.", "1.50"] {
        let mut r = row(1, "");
        r.control = PropertyControl::Number {
            raw_text: raw.into(),
            allow_float: true,
            min: Some(0.),
            max: Some(2.),
            step: Some(0.1),
        };
        mount(w, root, 1, vec![r]);
        let e = input(w, 1);
        assert_eq!(value(w, e), raw);
        assert_eq!(
            validate_number_raw(raw, true, Some(0.), Some(2.)),
            if raw == "-" {
                ValidationState::Incomplete
            } else {
                ValidationState::Valid
            }
        );
    }
    for raw in ["-3", "3", "abc", "NaN", "1.5"] {
        assert!(matches!(
            validate_number_raw(raw, false, Some(0.), Some(2.)),
            ValidationState::Error(_)
        ));
    }
}

#[derive(Resource, Default)]
struct Closed(Vec<Entity>);
#[test]
fn escape_consumes_one_layer_per_press() {
    let (mut app, root) = setup();
    app.init_resource::<Closed>()
        .add_observer(|ev: On<OverlayDismissed>, mut log: ResMut<Closed>| log.0.push(ev.entity))
        .add_observer(|ev: On<DialogCloseRequested>, mut log: ResMut<Closed>| {
            assert_eq!(ev.reason, DialogCloseReason::EscapeKey);
            log.0.push(ev.entity);
        });
    let w = app.world_mut();
    let dialog = spawn_dialog_shell(w, root, default(), "Settings");
    let first = spawn_anchored_popover(w, dialog.body, Vec2::splat(100.), default(), 2.);
    let second = spawn_context_menu(w, first.panel, Vec2::ZERO, vec![]);
    let expected = [second.root, first.root, dialog.root];
    for n in 1..=3 {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.reset_all();
        keys.press(KeyCode::Escape);
        app.update();
        assert_eq!(app.world().resource::<Closed>().0, expected[..n]);
    }
}
fn detached(world: &mut World, anchor: Entity) -> Entity {
    let camera = world.spawn_empty().id();
    let window = world
        .spawn(Window {
            resolution: WindowResolution::new(640, 480).with_scale_factor_override(2.),
            ..default()
        })
        .id();
    world.init_resource::<MultiWindowManager>();
    world.resource_mut::<MultiWindowManager>().detached.insert(
        DetachablePanel::Preferences,
        DetachedWindowInfo {
            camera,
            window,
            shell_root: anchor,
            panel_root: anchor,
            transferred_header: None,
        },
    );
    world.entity_mut(anchor).insert(UiTargetCamera(camera));
    camera
}
#[test]
fn overlays_use_secondary_logical_viewport() {
    let (mut app, root) = setup();
    let w = app.world_mut();
    w.spawn((Window::default(), PrimaryWindow));
    let camera = detached(w, root);
    let child = w.spawn((ChildOf(root), Node::default())).id();
    let (cam, size) = overlay_viewport(w, child);
    assert_eq!(cam, Some(camera));
    assert_eq!(size, Vec2::new(320., 240.));
    let pos = compute_popover_position(
        Rect::new(290., 210., 310., 230.),
        Vec2::splat(100.),
        size,
        PopoverPlacement::BottomStart,
        4.,
    );
    assert_eq!(pos, Vec2::new(210., 106.));
    let rect = clamp_overlay(pos, Vec2::splat(800.), size);
    assert_eq!(rect.max, size - Vec2::splat(VIEWPORT_MARGIN));
    let menu = spawn_context_menu(w, child, size, vec![]);
    assert_eq!(w.get::<UiTargetCamera>(menu.root).unwrap().0, camera);
}
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn detachable_dialog_is_hidden_until_host_ready() {
    let (mut app, root) = setup();
    app.init_resource::<MultiWindowManager>();
    app.world_mut().entity_mut(root).insert(DialogShell {
        host: DialogHost::Detachable(DetachablePanel::Preferences),
        ..default()
    });
    app.update();
    assert_eq!(
        app.world().get::<Node>(root).unwrap().display,
        Display::None
    );
    detached(app.world_mut(), root);
    app.update();
    assert_eq!(
        app.world().get::<Node>(root).unwrap().display,
        Display::Flex
    );
    app.world_mut()
        .resource_mut::<MultiWindowManager>()
        .detached
        .clear();
    app.insert_resource(crate::automation::HeadlessRenderTarget {
        image: default(),
        size: UVec2::splat(512),
    });
    app.update();
    assert_eq!(
        app.world().get::<Node>(root).unwrap().display,
        Display::Flex
    );
}
#[test]
fn dropdown_threshold_and_filtering() {
    let (mut app, root) = setup();
    let w = app.world_mut();
    let spec = |n| DropdownSpec {
        options: (0..n)
            .map(|i| DropdownOption {
                id: i.to_string(),
                label: format!("Choice {i}"),
                group: (i == 3).then(|| "Extra".into()),
                ..default()
            })
            .collect(),
        ..default()
    };
    assert!(spawn_dropdown_overlay(w, root, spec(7)).filter.is_none());
    let dropdown = spawn_dropdown_overlay(w, root, spec(8));
    let field = dropdown.filter.unwrap();
    w.get_mut::<EditableText>(field)
        .unwrap()
        .editor_mut()
        .set_text("eXTRa");
    change(w, field);
    let visible: Vec<_> = w
        .query::<(&DropdownRow, &Node)>()
        .iter(w)
        .filter(|(r, n)| r.overlay == dropdown.root && n.display == Display::Flex)
        .map(|(r, _)| r.id.clone())
        .collect();
    assert_eq!(visible, ["3"]);
}
#[test]
fn scroll_is_clamped_and_contained_even_at_edge() {
    let (mut app, root) = setup();
    let w = app.world_mut();
    // `PointerTraversal` reads `Option<&Window>`; the component must be registered for bubbling,
    // exactly as it always is at runtime under `WindowPlugin`.
    w.register_component::<Window>();
    let container = ScrollContainer {
        axis: ScrollAxis::Vertical,
        boundary: BoundaryPolicy::Contain,
        extent: ScrollExtent::Explicit(Vec2::splat(30.)),
    };
    w.entity_mut(root).insert(container);
    let child = w.spawn((ChildOf(root), container)).id();
    let scroll = |unit, y| PointerScroll {
        entity: child,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 100,
                    height: 100,
                },
                position: Vec2::ZERO,
            },
        ),
        unit,
        x: 0.,
        y,
        hit: HitData::new(root, 0., None, None),
        phase: TouchPhase::Moved,
    };
    w.trigger(scroll(MouseScrollUnit::Pixel, -12.));
    assert_eq!(w.get::<ScrollPosition>(child).unwrap().y, 12.);
    w.trigger(scroll(MouseScrollUnit::Line, -1.));
    w.trigger(scroll(MouseScrollUnit::Pixel, -10.));
    assert_eq!(w.get::<ScrollPosition>(child).unwrap().y, 30.);
    assert_eq!(w.get::<ScrollPosition>(root).unwrap().y, 0.);
    w.get_mut::<ScrollContainer>(child).unwrap().boundary = BoundaryPolicy::BubbleAtEdge;
    w.trigger(scroll(MouseScrollUnit::Pixel, -10.));
    assert_eq!(w.get::<ScrollPosition>(root).unwrap().y, 10.);
}

#[test]
fn context_menu_uses_compact_borderless_rows_divider_and_hover_highlight() {
    use crate::theme::{ThemeManager, ThemePreference, colors};
    use bevy::picking::{
        cursor::EntityCursor,
        events::{PointerOut, PointerOver},
    };
    use bevy::window::SystemCursorIcon;
    use context_menu::{
        CONTEXT_MENU_DARK_BG, CONTEXT_MENU_ICON_SIZE, CONTEXT_MENU_LABEL_SIZE,
        CONTEXT_MENU_MIN_WIDTH, CONTEXT_MENU_ROW_HEIGHT, CONTEXT_MENU_SHORTCUT_MIN_WIDTH,
        CONTEXT_MENU_SHORTCUT_SIZE, ContextMenuRow, ContextMenuSeparator,
    };

    let (mut app, root) = setup();
    let w = app.world_mut();
    w.spawn((Window::default(), PrimaryWindow));

    // File-tree style menu without shortcuts stays compact at 164px min width.
    let compact = spawn_context_menu(
        w,
        root,
        Vec2::splat(20.0),
        vec![
            ContextMenuItem::Action {
                id: "open".into(),
                label: "Open".into(),
                shortcut: None,
                icon: Some(Icon::FileCode),
                disabled: false,
                danger: false,
            },
            ContextMenuItem::Action {
                id: "delete".into(),
                label: "Delete".into(),
                shortcut: None,
                icon: Some(Icon::Trash2),
                disabled: false,
                danger: true,
            },
        ],
    );
    let panel_node = w.get::<Node>(compact.panel).unwrap();
    assert_eq!(panel_node.min_width, px(CONTEXT_MENU_MIN_WIDTH));
    assert_eq!(panel_node.width, px(CONTEXT_MENU_MIN_WIDTH));
    assert_eq!(panel_node.padding, UiRect::all(px(4)));
    assert_eq!(panel_node.row_gap, px(2));
    assert_eq!(panel_node.border, UiRect::all(px(1)));
    assert_eq!(panel_node.border_radius, BorderRadius::all(px(5)));
    assert_eq!(
        w.get::<BackgroundColor>(compact.panel).unwrap().0,
        CONTEXT_MENU_DARK_BG
    );
    assert_eq!(
        *w.get::<BorderColor>(compact.panel).unwrap(),
        BorderColor::all(colors::PANEL_BORDER)
    );
    assert!(
        w.get::<ScrollContainer>(compact.panel).is_none()
            && w.get::<Children>(compact.panel)
                .unwrap()
                .iter()
                .all(|c| w.get::<ScrollContainer>(c).is_none()),
        "context menu must not wrap items in a nested scroll container"
    );
    dismiss_overlay(w, compact.root, OverlayDismissReason::Programmatic);

    // Code-editor style menu with shortcuts, separator, and hover transitions.
    let code_menu = spawn_context_menu(
        w,
        root,
        Vec2::splat(24.0),
        vec![
            ContextMenuItem::Action {
                id: "def".into(),
                label: "Go to Definition".into(),
                shortcut: Some("Ln 12  F12".into()),
                icon: Some(Icon::ArrowRight),
                disabled: false,
                danger: false,
            },
            ContextMenuItem::Separator,
            ContextMenuItem::Action {
                id: "del".into(),
                label: "Delete".into(),
                shortcut: None,
                icon: Some(Icon::Trash2),
                disabled: false,
                danger: true,
            },
        ],
    );
    let code_panel_node = w.get::<Node>(code_menu.panel).unwrap();
    if let Val::Px(width_px) = code_panel_node.width {
        assert!(width_px >= CONTEXT_MENU_SHORTCUT_MIN_WIDTH);
    } else {
        panic!("expected Val::Px width on context menu panel");
    }

    let children: Vec<Entity> = w.get::<Children>(code_menu.panel).unwrap().to_vec();
    assert_eq!(children.len(), 3);
    let (def_row, sep_ent, del_row) = (children[0], children[1], children[2]);

    let row_node = w.get::<Node>(def_row).unwrap();
    assert_eq!(row_node.height, px(CONTEXT_MENU_ROW_HEIGHT));
    assert_eq!(row_node.padding, UiRect::horizontal(px(8)));
    assert_eq!(row_node.column_gap, px(12));
    assert_eq!(row_node.border, UiRect::default());
    assert_eq!(row_node.border_radius, BorderRadius::all(px(4)));
    assert_eq!(w.get::<BackgroundColor>(def_row).unwrap().0, Color::NONE);
    assert_eq!(
        w.get::<EntityCursor>(def_row),
        Some(&EntityCursor::System(SystemCursorIcon::Pointer))
    );
    assert!(w.get::<ContextMenuRow>(def_row).is_some());

    // Verify 12px icon, 11.5px primary label, and 10px monospace muted shortcut badge.
    let row_children: Vec<Entity> = w.get::<Children>(def_row).unwrap().to_vec();
    assert_eq!(row_children.len(), 2);
    let left_children: Vec<Entity> = w.get::<Children>(row_children[0]).unwrap().to_vec();
    assert_eq!(left_children.len(), 2);
    assert_eq!(
        w.get::<TextFont>(left_children[0]).unwrap().font_size,
        FontSize::Px(CONTEXT_MENU_ICON_SIZE)
    );
    assert_eq!(
        w.get::<TextColor>(left_children[0]).unwrap().0,
        colors::TEXT_PRIMARY
    );
    assert_eq!(
        w.get::<TextFont>(left_children[1]).unwrap().font_size,
        FontSize::Px(CONTEXT_MENU_LABEL_SIZE)
    );
    assert_eq!(
        w.get::<TextFont>(row_children[1]).unwrap().font_size,
        FontSize::Px(CONTEXT_MENU_SHORTCUT_SIZE)
    );
    assert_eq!(
        w.get::<TextColor>(row_children[1]).unwrap().0,
        colors::TEXT_MUTED
    );

    // Danger action uses ERROR_RED on both icon and label.
    let del_left: Vec<Entity> = w
        .get::<Children>(w.get::<Children>(del_row).unwrap()[0])
        .unwrap()
        .to_vec();
    assert_eq!(w.get::<TextColor>(del_left[0]).unwrap().0, colors::ERROR_RED);
    assert_eq!(w.get::<TextColor>(del_left[1]).unwrap().0, colors::ERROR_RED);

    // Separator is 1px tall with 3px vertical margin and PANEL_BORDER fill.
    assert!(w.get::<ContextMenuSeparator>(sep_ent).is_some());
    let sep_node = w.get::<Node>(sep_ent).unwrap();
    assert_eq!(sep_node.height, px(1));
    assert_eq!(sep_node.margin, UiRect::vertical(px(3)));
    assert_eq!(
        w.get::<BackgroundColor>(sep_ent).unwrap().0,
        colors::PANEL_BORDER
    );

    // Hover highlights smoothly to row_hover and resets to Color::NONE on PointerOut.
    let pointer_loc = Location {
        target: NormalizedRenderTarget::None {
            width: 800,
            height: 600,
        },
        position: Vec2::splat(30.0),
    };
    w.trigger(PointerOver {
        entity: def_row,
        pointer: Pointer::new(PointerId::Mouse, pointer_loc.clone()),
        hit: HitData::new(def_row, 0.0, None, None),
    });
    assert_eq!(
        w.get::<BackgroundColor>(def_row).unwrap().0,
        colors::ROW_HOVER
    );
    w.trigger(PointerOut {
        entity: def_row,
        pointer: Pointer::new(PointerId::Mouse, pointer_loc),
        hit: HitData::new(def_row, 0.0, None, None),
    });
    assert_eq!(w.get::<BackgroundColor>(def_row).unwrap().0, Color::NONE);

    // Bright theme uses palette.panel_bg and palette.panel_border.
    w.insert_resource(ThemeManager::new(ThemePreference::Bright));
    let bright_pal = w.resource::<ThemeManager>().active.clone();
    let bright_menu = spawn_context_menu(w, root, Vec2::splat(20.0), vec![]);
    assert_eq!(
        w.get::<BackgroundColor>(bright_menu.panel).unwrap().0,
        bright_pal.panel_bg
    );
    assert_eq!(
        *w.get::<BorderColor>(bright_menu.panel).unwrap(),
        BorderColor::all(bright_pal.panel_border)
    );
}

#[derive(Resource, Default)]
struct TrackedEdits(Vec<(u8, PropertyEdit, bool)>);

fn pointer_loc(pos: Vec2) -> Location {
    Location {
        target: NormalizedRenderTarget::None {
            width: 1280,
            height: 720,
        },
        position: pos,
    }
}

fn scrub_scalar_horizontally(world: &mut World, scrubber: Entity, dx_steps: &[f32]) {
    use bevy::picking::{
        events::{PointerDrag, PointerDragEnd, PointerDragStart, PointerPress},
        pointer::PointerButton,
    };

    let start = Vec2::new(100.0, 100.0);
    world.trigger(PointerPress {
        entity: scrubber,
        pointer: Pointer::new(PointerId::Mouse, pointer_loc(start)),
        button: PointerButton::Primary,
        hit: HitData::new(scrubber, 0.0, None, None),
        count: 1,
    });
    world.flush();
    world.trigger(PointerDragStart {
        entity: scrubber,
        pointer: Pointer::new(PointerId::Mouse, pointer_loc(start)),
        button: PointerButton::Primary,
        hit: HitData::new(scrubber, 0.0, None, None),
    });
    world.flush();

    let mut cur = start;
    for &dx in dx_steps {
        cur.x += dx;
        world.trigger(PointerDrag {
            entity: scrubber,
            pointer: Pointer::new(PointerId::Mouse, pointer_loc(cur)),
            button: PointerButton::Primary,
            delta: Vec2::new(dx, 0.0),
            distance: cur - start,
        });
        world.flush();
    }

    world.trigger(PointerDragEnd {
        entity: scrubber,
        pointer: Pointer::new(PointerId::Mouse, pointer_loc(cur)),
        button: PointerButton::Primary,
        distance: cur - start,
    });
    world.flush();
}

#[test]
fn scalar_drag_scrubbing_and_keyboard_commit_on_property_form() {
    use crate::model::{DurationUnit, PointKind};
    use bevy::picking::{
        events::{PointerDrag, PointerDragStart, PointerPress, PointerRelease},
        pointer::PointerButton,
    };

    let (mut app, root) = setup();
    app.init_resource::<TrackedEdits>();
    app.world_mut().entity_mut(root).observe(
        |ev: On<PropertyEdited<u8>>, mut tracked: ResMut<TrackedEdits>| {
            tracked.0.push((ev.key, ev.edit.clone(), ev.committed));
        },
    );

    let make_rows = |num_raw: &str, px: &str, py: &str, dur_mag: &str| {
        vec![
            PropertyRow {
                key: 1,
                label: "Scale".into(),
                control: PropertyControl::Number {
                    raw_text: num_raw.into(),
                    allow_float: true,
                    min: Some(0.0),
                    max: Some(5.0),
                    step: Some(0.25),
                },
                state: default(),
                quick_picks: vec![],
                notice: None,
            },
            PropertyRow {
                key: 2,
                label: "Position".into(),
                control: PropertyControl::Point2DField {
                    kind: PointKind::Pos,
                    x: px.into(),
                    y: py.into(),
                },
                state: default(),
                quick_picks: vec![],
                notice: None,
            },
            PropertyRow {
                key: 3,
                label: "Duration".into(),
                control: PropertyControl::DurationField {
                    magnitude: dur_mag.into(),
                    unit: DurationUnit::Ms,
                },
                state: default(),
                quick_picks: vec![],
                notice: None,
            },
        ]
    };

    mount(app.world_mut(), root, 1, make_rows("1.0", "100", "-50", "300"));

    // Verify axis accent rule (#521): Number and DurationField stay neutral (`None`),
    // while Point2DField X and Y receive soft coral / soft mint spatial axis accents.
    let find_scalars = |world: &mut World, key: u8| -> Vec<(PetalsScalarParts, Option<Color>)> {
        world
            .query::<(&PropertyBinding<u8>, &PetalsScalarParts, &ScalarInputConfig)>()
            .iter(world)
            .filter(|(b, _, _)| b.key == key)
            .map(|(_, parts, cfg)| (*parts, cfg.prefix_accent))
            .collect()
    };

    let num_scalars = find_scalars(app.world_mut(), 1);
    assert_eq!(num_scalars.len(), 1);
    assert_eq!(num_scalars[0].1, None, "ordinary Number scalar must be neutral");

    let pt_scalars = find_scalars(app.world_mut(), 2);
    assert_eq!(pt_scalars.len(), 2);
    assert_eq!(pt_scalars[0].1, Some(ScalarPrefixAccent::X.color()));
    assert_eq!(pt_scalars[1].1, Some(ScalarPrefixAccent::Y.color()));

    let dur_scalars = find_scalars(app.world_mut(), 3);
    assert_eq!(dur_scalars.len(), 1);
    assert_eq!(dur_scalars[0].1, None, "DurationField scalar must be neutral");

    // 1. Mid-drag form reconciliation on `Number` preserves entity ID and active scrub state.
    let num_parts = num_scalars[0].0;
    let start = Vec2::new(80.0, 80.0);
    {
        let w = app.world_mut();
        w.trigger(PointerPress {
            entity: num_parts.scrubber,
            pointer: Pointer::new(PointerId::Mouse, pointer_loc(start)),
            button: PointerButton::Primary,
            hit: HitData::new(num_parts.scrubber, 0.0, None, None),
            count: 1,
        });
        w.flush();
        w.trigger(PointerDragStart {
            entity: num_parts.scrubber,
            pointer: Pointer::new(PointerId::Mouse, pointer_loc(start)),
            button: PointerButton::Primary,
            hit: HitData::new(num_parts.scrubber, 0.0, None, None),
        });
        w.flush();
        // Drag +7px -> 4px past the 3px threshold = 2 steps of 0.25 -> 1.5
        w.trigger(PointerDrag {
            entity: num_parts.scrubber,
            pointer: Pointer::new(PointerId::Mouse, pointer_loc(start + Vec2::new(7.0, 0.0))),
            button: PointerButton::Primary,
            delta: Vec2::new(7.0, 0.0),
            distance: Vec2::new(7.0, 0.0),
        });
        w.flush();
        assert!(is_scalar_input_active(w, num_parts.root));
        // Reconcile form mid-drag with stale external raw_text: active scrub must not be blown away!
        mount(w, root, 2, make_rows("1.0", "100", "-50", "300"));
        assert_eq!(find_scalars(w, 1)[0].0.root, num_parts.root);
        assert_eq!(value(w, num_parts.text_input), "1.5");
        assert_eq!(
            w.get::<ScalarDragState>(num_parts.root).unwrap().mode,
            ScalarEditMode::Scrubbing
        );
        // Release drag -> commits with updated form_generation 2!
        w.trigger(bevy::picking::events::PointerDragEnd {
            entity: num_parts.scrubber,
            pointer: Pointer::new(PointerId::Mouse, pointer_loc(start + Vec2::new(7.0, 0.0))),
            button: PointerButton::Primary,
            distance: Vec2::new(7.0, 0.0),
        });
        w.flush();
    }
    {
        let log = &app.world().resource::<TrackedEdits>().0;
        assert!(log.contains(&(1, PropertyEdit::Text("1.5".into()), false)));
        assert_eq!(
            log.last(),
            Some(&(1, PropertyEdit::Text("1.5".into()), true))
        );
    }

    // 2. Scrub `Point2DField` X and Y axes and `DurationField` magnitude.
    app.world_mut().resource_mut::<TrackedEdits>().0.clear();
    scrub_scalar_horizontally(app.world_mut(), pt_scalars[0].0.scrubber, &[11.0]);
    scrub_scalar_horizontally(app.world_mut(), pt_scalars[1].0.scrubber, &[-9.0]);
    scrub_scalar_horizontally(app.world_mut(), dur_scalars[0].0.scrubber, &[7.0]);
    {
        let log = &app.world().resource::<TrackedEdits>().0;
        assert!(
            log.iter().any(|(k, e, c)| *k == 2
                && *c
                && matches!(e, PropertyEdit::PointAxis { is_y: false, text } if text == "104"))
        );
        assert!(
            log.iter().any(|(k, e, c)| *k == 2
                && *c
                && matches!(e, PropertyEdit::PointAxis { is_y: true, text } if text == "-53"))
        );
        assert!(
            log.iter()
                .any(|(k, e, c)| *k == 3 && *c && *e == PropertyEdit::Text("320".into())),
            "DurationField in ms (step 10) should scrub 300 -> 320, got {log:?}"
        );
    }

    // 3. Click without dragging (|dx| < 3px) enters keyboard editing; Enter commits, Escape reverts.
    app.world_mut().resource_mut::<TrackedEdits>().0.clear();
    {
        let w = app.world_mut();
        w.trigger(PointerPress {
            entity: num_parts.scrubber,
            pointer: Pointer::new(PointerId::Mouse, pointer_loc(start)),
            button: PointerButton::Primary,
            hit: HitData::new(num_parts.scrubber, 0.0, None, None),
            count: 1,
        });
        w.flush();
        w.trigger(PointerRelease {
            entity: num_parts.scrubber,
            pointer: Pointer::new(PointerId::Mouse, pointer_loc(start + Vec2::new(1.0, 0.0))),
            button: PointerButton::Primary,
            hit: HitData::new(num_parts.scrubber, 0.0, None, None),
        });
        w.flush();
        assert_eq!(w.resource::<InputFocus>().get(), Some(num_parts.text_input));
        w.get_mut::<EditableText>(num_parts.text_input)
            .unwrap()
            .editor_mut()
            .set_text("2.75");
        change(w, num_parts.text_input);
    }
    {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.reset_all();
        keys.press(KeyCode::Enter);
    }
    app.update();
    assert_eq!(app.world().resource::<InputFocus>().get(), None);
    assert_eq!(
        app.world().resource::<TrackedEdits>().0.last(),
        Some(&(1, PropertyEdit::Text("2.75".into()), true))
    );
}

#[test]
fn rgba_color_field_swatch_opens_color_panel_popover_and_escape_dismisses_overlay() {
    use bevy::ui_widgets::Activate;

    let (mut app, root) = setup();
    app.init_resource::<TrackedEdits>();
    app.world_mut().entity_mut(root).observe(
        |ev: On<PropertyEdited<u8>>, mut tracked: ResMut<TrackedEdits>| {
            tracked.0.push((ev.key, ev.edit.clone(), ev.committed));
        },
    );

    let color_row = |rgba: [f32; 4], channels: [&str; 4]| PropertyRow {
        key: 7,
        label: "Tint".into(),
        control: PropertyControl::RgbaColorField {
            channels: channels.map(String::from),
            has_alpha: true,
            is_byte_range: true,
            preview: rgba,
            channel_mask: 0b1111,
        },
        state: default(),
        quick_picks: vec![],
        notice: None,
    };

    mount(
        app.world_mut(),
        root,
        1,
        vec![color_row([1.0, 0.5, 0.0, 1.0], ["255", "128", "0", "255"])],
    );

    // Inline R/G/B/A channels must all keep neutral gray prefixes (`prefix_accent: None`, #521).
    let channel_accents: Vec<Option<Color>> = app
        .world_mut()
        .query::<(&PropertyBinding<u8>, &ScalarInputConfig)>()
        .iter(app.world())
        .filter(|(b, _)| b.key == 7)
        .map(|(_, cfg)| cfg.prefix_accent)
        .collect();
    assert_eq!(channel_accents, vec![None, None, None, None]);

    let swatch = app
        .world_mut()
        .query_filtered::<(Entity, &PropertyBinding<u8>), With<PetalsColorSwatch>>()
        .iter(app.world())
        .find(|(_, b)| b.key == 7)
        .expect("mounted PetalsColorSwatch")
        .0;

    // Clicking the swatch opens an anchored ColorPanelPopover registered in OverlayStack.
    app.world_mut().trigger(Activate { entity: swatch });
    app.world_mut().flush();
    assert_eq!(app.world().resource::<OverlayStack>().entries.len(), 1);

    let popover = *app
        .world_mut()
        .query::<&ColorPanelPopover>()
        .single(app.world())
        .expect("ColorPanelPopover spawned");
    assert_eq!(popover.overlay.anchor, swatch);

    // Live scrub + atomic commit on PetalsColorPanel emit PropertyEdit::RgbaPreset.
    let next_rgba = [0.25, 0.5, 1.0, 0.8];
    app.world_mut().trigger(ColorPanelChange {
        entity: popover.color_panel,
        rgba: next_rgba,
        committed: false,
        ..Default::default()
    });
    app.world_mut().flush();
    // Reconcile PropertyForm while ColorPanelPopover is open: swatch anchor stays mounted.
    mount(
        app.world_mut(),
        root,
        2,
        vec![color_row(next_rgba, ["64", "128", "255", "204"])],
    );
    assert!(app.world().get_entity(swatch).is_ok());

    app.world_mut().trigger(ColorPanelChange {
        entity: popover.color_panel,
        rgba: next_rgba,
        committed: true,
        ..Default::default()
    });
    app.world_mut().flush();

    assert_eq!(
        app.world().resource::<TrackedEdits>().0,
        vec![
            (7, PropertyEdit::RgbaPreset(next_rgba), false),
            (7, PropertyEdit::RgbaPreset(next_rgba), true),
        ]
    );

    // Pressing Escape dismisses the ColorPanelPopover via OverlayStack.
    {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.reset_all();
        keys.press(KeyCode::Escape);
    }
    app.update();
    assert!(app.world().resource::<OverlayStack>().entries.is_empty());
    assert!(app.world().get_entity(popover.overlay.root).is_err());
}

#[test]
fn invalid_and_out_of_bounds_scalar_drafts_never_emit_live_preview_property_edited() {
    let (mut app, root) = setup();
    let w = app.world_mut();

    let mut vol_row = row(1, "");
    vol_row.control = PropertyControl::Number {
        raw_text: "1.0".into(),
        allow_float: true,
        min: Some(0.0),
        max: Some(2.0),
        step: Some(0.05),
    };
    mount(w, root, 1, vec![vol_row]);
    let e = input(w, 1);
    w.resource_mut::<InputFocus>().set(e, FocusCause::Navigated);

    // Out-of-bounds draft (`5.0` > `2.0`) marks scalar input Error and MUST NOT emit PropertyEdited!
    w.get_mut::<EditableText>(e)
        .unwrap()
        .editor_mut()
        .set_text("5.0");
    change(w, e);
    assert!(
        w.resource::<Edits>().0.is_empty(),
        "out-of-bounds ScalarDraftChanged must never forward live-preview PropertyEdited"
    );

    // Incomplete draft (`-`) also MUST NOT emit PropertyEdited!
    w.get_mut::<EditableText>(e)
        .unwrap()
        .editor_mut()
        .set_text("-");
    change(w, e);
    assert!(w.resource::<Edits>().0.is_empty());

    // In-bounds draft (`1.25` in `0.0..=2.0`) DOES emit live-preview PropertyEdited!
    w.get_mut::<EditableText>(e)
        .unwrap()
        .editor_mut()
        .set_text("1.25");
    change(w, e);
    assert_eq!(
        w.resource::<Edits>().0,
        vec![PropertyEdit::Text("1.25".into())]
    );
}
