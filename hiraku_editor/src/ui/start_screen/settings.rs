//! Hub Settings view. Theme, language and editor toggles are the shared `ui::preferences`
//! cards; only Hub-specific defaults (projects folder, canvas preset) are built here.
use super::*;
use crate::ui::preferences::{
    EditorSetting, PreferencesPersistence, spawn_editor_settings, spawn_language_picker,
    spawn_theme_picker,
};
use crate::ui::widgets::{
    GAP, PropertyBinding, RADIUS, SectionCard, SectionCardSpec, TextToken, WidgetStyle,
    spawn_section_card,
};
use bevy::{
    input_focus::tab_navigation::TabIndex,
    text::{FontSize, FontSource},
};

const CARD_MAX_WIDTH: f32 = 720.0;

/// Settings tab body: page title followed by every settings card.
pub(super) fn spawn_settings_content(
    commands: &mut Commands,
    parent: Entity,
    cfg: &HubConfig,
    palette: &EditorPalette,
) {
    let header_palette = palette.clone();
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        let font = hub_font(world, fonts::BOLD, 22.0);
        let title = world
            .spawn((
                ChildOf(parent),
                Text::new(tr("settings.title")),
                font,
                WidgetStyle::ink(TextToken::Primary),
            ))
            .id();
        paint_widget_styles(world, title, &header_palette);
    });
    spawn_editor_settings_cards(commands, parent, cfg, palette);
}

/// Editor settings cards shared by Hub Settings and other hosts:
/// Hub-only defaults (projects folder with Browse, canvas preset) plus the shared
/// `ui::preferences` language, theme and editor toggle cards. Cards that need a missing
/// resource (`LanguageState`, `ThemeManager`, `HubState`) are skipped.
pub fn spawn_editor_settings_cards(
    commands: &mut Commands,
    parent: Entity,
    cfg: &HubConfig,
    palette: &EditorPalette,
) {
    let cfg = cfg.clone();
    let palette = palette.clone();
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        world.init_resource::<PreferencesPersistence>();
        let mut cards = vec![
            spawn_projects_dir_card(world, parent, &cfg),
            spawn_default_canvas_card(world, parent, cfg.default_canvas_size),
            spawn_hub_language_card(world, parent, &cfg.language),
            spawn_hub_theme_card(world, parent, cfg.theme),
        ];
        if world.contains_resource::<HubState>() {
            cards.push(spawn_hub_editor_card(world, parent));
        }
        for card in cards {
            if let Some(mut node) = world.get_mut::<Node>(card.root) {
                node.width = percent(100);
                node.max_width = px(CARD_MAX_WIDTH);
            }
            paint_widget_styles(world, card.root, &palette);
        }
    });
}

/// Theme card with miniature preview chips (the shared `ui::preferences` theme picker).
/// Chips are tagged with [`SettingsThemeChip`] and painted with `palette` on spawn.
/// Requires the `ThemeManager` resource.
pub fn spawn_theme_thumbnail_picker(
    commands: &mut Commands,
    parent: Entity,
    selected: ThemePreference,
    palette: &EditorPalette,
) {
    let palette = palette.clone();
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        world.init_resource::<PreferencesPersistence>();
        let card = spawn_hub_theme_card(world, parent, selected);
        paint_widget_styles(world, card.root, &palette);
    });
}

fn spawn_hub_theme_card(
    world: &mut World,
    parent: Entity,
    selected: ThemePreference,
) -> SectionCard {
    if !world.contains_resource::<ThemeManager>() {
        world.insert_resource(ThemeManager::new(selected));
    }
    let card = spawn_theme_picker(world, parent);
    let mut groups = Vec::new();
    for (group, chip, id) in segment_chips(world, card.body) {
        if let Some(pref) = ThemePreference::ALL.into_iter().find(|p| p.as_str() == id) {
            world.entity_mut(chip).insert(SettingsThemeChip(pref));
        }
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    for group in groups {
        set_segment_selection(world, group, selected.as_str());
    }
    card
}

fn spawn_hub_language_card(world: &mut World, parent: Entity, code: &str) -> SectionCard {
    if !world.contains_resource::<LanguageState>() {
        world.insert_resource(LanguageState::new(EditorLanguage::from_code(code)));
    }
    let card = spawn_language_picker(world, parent);
    for (_, chip, id) in segment_chips(world, card.body) {
        if let Some(lang) = EditorLanguage::ALL.into_iter().find(|l| l.code() == id) {
            world.entity_mut(chip).insert(SettingsLanguageChip(lang));
        }
    }
    card
}

fn spawn_hub_editor_card(world: &mut World, parent: Entity) -> SectionCard {
    let card = spawn_editor_settings(world, parent);
    let wrap: Vec<Entity> = world
        .query_filtered::<(Entity, &PropertyBinding<EditorSetting>), With<bevy::ui_widgets::Button>>()
        .iter(world)
        .filter(|(_, b)| b.form_root == card.body && b.key == EditorSetting::WordWrap)
        .map(|(e, _)| e)
        .collect();
    for entity in wrap {
        world.entity_mut(entity).insert(SettingsWordWrapToggle);
    }
    card
}

/// Hub-only: default parent folder for new projects, with a Browse button.
fn spawn_projects_dir_card(world: &mut World, parent: Entity, cfg: &HubConfig) -> SectionCard {
    let card = spawn_section_card(
        world,
        parent,
        SectionCardSpec {
            title: tr("settings.default_projects_dir"),
            icon: Some(Icon::FolderOpen),
            ..default()
        },
    );
    let row = world
        .spawn((
            ChildOf(card.body),
            Node {
                width: percent(100),
                align_items: AlignItems::Center,
                column_gap: px(GAP),
                ..default()
            },
        ))
        .id();
    let field = world
        .spawn((
            ChildOf(row),
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: px(30),
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(10)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(RADIUS)),
                overflow: Overflow::clip(),
                ..default()
            },
            WidgetStyle::input_field(true),
        ))
        .id();
    let mono = hub_font(world, fonts::MONO, 12.0);
    world.spawn((
        ChildOf(field),
        Text::new(cfg.default_projects_dir.to_string_lossy().into_owned()),
        mono,
        WidgetStyle::ink(TextToken::Primary),
        Pickable::IGNORE,
    ));
    let browse = world
        .spawn((
            ChildOf(row),
            bevy::ui_widgets::Button,
            TabIndex(0),
            Node {
                height: px(30),
                flex_shrink: 0.0,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(12)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(RADIUS)),
                ..default()
            },
            WidgetStyle::chip(false),
            EntityCursor::System(SystemCursorIcon::Pointer),
        ))
        .observe(on_settings_browse_dir_clicked)
        .id();
    let regular = hub_font(world, fonts::REGULAR, 12.0);
    world.spawn((
        ChildOf(browse),
        Text::new(tr("settings.browse")),
        regular,
        WidgetStyle::ink(TextToken::Primary),
        Pickable::IGNORE,
    ));
    card
}

/// Hub-only: canvas preset applied to newly created projects.
fn spawn_default_canvas_card(world: &mut World, parent: Entity, size: (u32, u32)) -> SectionCard {
    let card = spawn_section_card(
        world,
        parent,
        SectionCardSpec {
            title: tr("new_project.canvas_size"),
            icon: Some(Icon::Monitor),
            ..default()
        },
    );
    let current = CanvasSizePreset::from_dimensions(size);
    let mut options: Vec<SegmentOption> = CanvasSizePreset::ALL
        .into_iter()
        .filter(|p| p.dimensions().is_some())
        .map(|p| SegmentOption {
            id: p.id().into(),
            label: p.label(),
            ..default()
        })
        .collect();
    if current == CanvasSizePreset::Custom {
        // A hand-edited `hub.hson` size stays visible but is not offered as a preset.
        options.push(SegmentOption {
            id: current.id().into(),
            label: format!("{} ({} × {})", current.label(), size.0, size.1),
            disabled: true,
            ..default()
        });
    }
    let group = spawn_segmented_chips(world, card.body, current.id(), &options);
    world.entity_mut(group).observe(on_default_canvas_selected);
    card
}

fn on_default_canvas_selected(
    ev: On<SegmentSelected>,
    mut hub: ResMut<HubState>,
    persistence: Option<Res<PreferencesPersistence>>,
) {
    let Some(dims) = CanvasSizePreset::from_id(&ev.selected_id).and_then(CanvasSizePreset::dimensions)
    else {
        return;
    };
    if hub.config.default_canvas_size == dims {
        return;
    }
    hub.config.default_canvas_size = dims;
    hub.bump();
    let save = persistence.map_or_else(PreferencesPersistence::default, |p| *p).save_to_disk;
    if save && let Err(error) = hub.config.save() {
        hub.set_error(error);
    }
}

/// `(group, chip, id)` for every segmented chip below `root`.
fn segment_chips(world: &World, root: Entity) -> Vec<(Entity, Entity, String)> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if let Some(chip) = world.get::<SegmentChip>(entity) {
            out.push((chip.group, entity, chip.id.clone()));
        }
        if let Some(children) = world.get::<Children>(entity) {
            stack.extend(children.iter().rev());
        }
    }
    out
}

/// Resolves `WidgetStyle` tokens against `palette` right away so freshly spawned cards are
/// correct on their first frame; the theme system keeps them in sync afterwards.
fn paint_widget_styles(world: &mut World, root: Entity, palette: &EditorPalette) {
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            stack.extend(children.iter());
        }
        if world.get::<ThemeLockedColor>(entity).is_some() {
            continue;
        }
        let Some(style) = world.get::<WidgetStyle>(entity).copied() else {
            continue;
        };
        let mut target = world.entity_mut(entity);
        if let Some(token) = style.surface {
            target.insert(BackgroundColor(token.resolve(palette)));
        }
        if let Some(token) = style.border {
            target.insert(BorderColor::all(token.resolve(palette)));
        }
        if let Some(token) = style.text {
            target.insert(TextColor(token.resolve(palette)));
        }
    }
}

fn hub_font(world: &World, path: &'static str, size: f32) -> TextFont {
    let font = world
        .get_resource::<AssetServer>()
        .map(|assets| FontSource::Handle(assets.load(path)))
        .unwrap_or_default();
    TextFont {
        font,
        font_size: FontSize::Px(size),
        ..default()
    }
}
