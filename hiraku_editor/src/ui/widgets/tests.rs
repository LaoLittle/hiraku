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
