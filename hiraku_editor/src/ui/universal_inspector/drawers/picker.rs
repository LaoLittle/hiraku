//! Single-Row `AssetPath` / `CatalogSymbol` / `ScopedCatalog` Picker Drawer
//! (Astra Architecture Review §1.1 #5, §2.1.1, §2.3.2).
//!
//! Combines:
//! 1. Compact icon/thumbnail preview badge ([`CatalogPreviewBadge`]);
//! 2. Direct keyboard-editable ID text input ([`CatalogPickerTextInput`]);
//! 3. Anchored searchable dropdown button ([`CatalogPickerDropdownTrigger`]) opening
//!    [`hiraku_petals::spawn_dropdown_overlay`] (which automatically enables live search filtering
//!    at `>= 8` entries and dynamically resolves sibling-scoped `ScopedCatalogQuery` options).
//!
//! Eliminates all legacy two-row `*Asset + *AssetPicker` duplication!

use bevy::{
    input_focus::InputFocus,
    prelude::*,
    text::{EditableText, TextReadWriteMode},
    ui::InteractionDisabled,
    ui_widgets::Activate,
};
use hiraku_petals::{
    BODY_SIZE, BorderToken, Dropdown, DropdownOption, DropdownSelected, DropdownSpec, FieldSync,
    Icon, Overlay, OverlayDismissReason, OverlayStack, PetalsPalette, RADIUS, SurfaceToken,
    TextField, TextFieldCommitted, TextToken, WidgetStyle,
    controls::helpers::{button, glyph, set_disabled, visible, widget_font},
    dismiss_overlay, paint_widget_styles, seed_text_field, spawn_dropdown_overlay,
    spawn_text_field,
};
use hiraku_schema::{
    AssetKind, CatalogDomain, PropertyLiteral, PropertySubType, ScopedCatalogQuery,
    StageElementKind,
};

use crate::model::universal_inspector::{LeafWrite, ReadValue};

use super::super::context::{UniversalControlBinding, UniversalRowSpec, UniversalTooltip};
use super::super::registry::DrawerMountContext;

/// Marker component placed on the compact left preview icon/thumbnail badge of a single-row
/// catalog/asset picker.
#[derive(Component, Clone, Copy, Debug)]
pub struct CatalogPreviewBadge {
    pub icon: Icon,
}

/// Marker component placed on the direct editable ID text input of a single-row catalog/asset picker.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct CatalogPickerTextInput;

/// Marker & live option payload stored on the dropdown trigger button of a single-row catalog/asset picker.
#[derive(Component, Clone, Debug)]
pub struct CatalogPickerDropdownTrigger {
    pub options: Vec<DropdownOption>,
    pub selected: Option<String>,
}

#[derive(Component, Clone, Copy, Debug)]
struct MountedCatalogPicker {
    container: Entity,
    badge: Entity,
    badge_glyph: Entity,
    text_input: Entity,
    dropdown_btn: Entity,
}

pub fn mount_or_reconcile_catalog_picker_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let preview_icon = icon_for_picker_subtype(&spec.schema.subtype);
    let current_text = extract_picker_string(&spec.snapshot.value);
    let placeholder = if matches!(spec.snapshot.value, ReadValue::Mixed) {
        "—".to_string()
    } else {
        spec.schema
            .meta
            .placeholder
            .clone()
            .unwrap_or_else(|| default_placeholder_for_subtype(&spec.schema.subtype))
    };

    let is_ui_component_ref = matches!(
        spec.schema.subtype,
        PropertySubType::CatalogSymbol(CatalogDomain::UiComponent)
    );
    let resolved_entries = ctx
        .catalog
        .resolve_options(&spec.schema.subtype, &spec.sibling_values);
    let dropdown_options: Vec<DropdownOption> = resolved_entries
        .into_iter()
        .filter(|entry| !is_ui_component_ref || is_valid_ui_component_ref(&entry.id))
        .map(|entry| DropdownOption {
            id: entry.id,
            label: entry.label,
            subtitle: entry.subtitle,
            group: entry.group,
            badge: entry.badge,
            disabled: false,
        })
        .collect();
    let selected = (!current_text.is_empty()).then(|| current_text.clone());

    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let mounted = if let Some(existing) = world.get::<MountedCatalogPicker>(slot).copied()
        && world.get_entity(existing.container).is_ok()
    {
        existing
    } else {
        let container = world
            .spawn((
                ChildOf(slot),
                Node {
                    flex_grow: 1.0,
                    min_width: px(96.0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4.0),
                    ..default()
                },
            ))
            .id();

        let badge = world
            .spawn((
                ChildOf(container),
                Node {
                    width: px(26.0),
                    height: px(26.0),
                    min_width: px(26.0),
                    min_height: px(26.0),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(RADIUS)),
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    flex_shrink: 0.0,
                    ..default()
                },
                CatalogPreviewBadge { icon: preview_icon },
                WidgetStyle::frame(SurfaceToken::Card, BorderToken::Card),
            ))
            .id();
        let badge_glyph = glyph(world, badge, preview_icon, TextToken::Accent);

        let text_input = spawn_text_field(world, container, &current_text, &placeholder, true);
        world
            .entity_mut(text_input)
            .insert(CatalogPickerTextInput)
            .observe(
                |ev: On<TextFieldCommitted>,
                 q: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
                 mut commands: Commands| {
                    if let Ok(b) = q.get(ev.entity) {
                        b.emit_write(
                            &mut commands,
                            ev.entity,
                            LeafWrite::SetLiteral(PropertyLiteral::String(ev.value.clone())),
                            true,
                        );
                    }
                },
            );

        let dropdown_btn = button(world, container, false, !ctx.controls_enabled);
        world.entity_mut(dropdown_btn).insert(Node {
            width: px(26.0),
            min_width: px(26.0),
            min_height: px(26.0),
            padding: UiRect::all(px(2.0)),
            border: UiRect::all(px(1.0)),
            border_radius: BorderRadius::all(px(RADIUS)),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            flex_shrink: 0.0,
            ..default()
        });
        glyph(world, dropdown_btn, Icon::ChevronDown, TextToken::Muted);
        world
            .entity_mut(dropdown_btn)
            .observe(on_catalog_dropdown_trigger);

        let parts = MountedCatalogPicker {
            container,
            badge,
            badge_glyph,
            text_input,
            dropdown_btn,
        };
        world.entity_mut(slot).insert(parts);
        parts
    };

    // Update badge icon & tooltip.
    world
        .entity_mut(mounted.badge)
        .insert((
            CatalogPreviewBadge { icon: preview_icon },
            UniversalTooltip(describe_picker_badge_tooltip(
                &spec.schema.subtype,
                &current_text,
                dropdown_options.len(),
            )),
        ));
    if let Some(mut g_txt) = world.get_mut::<Text>(mounted.badge_glyph) {
        g_txt.0 = String::from(preview_icon.unicode());
    }

    // Focus- & IME-safe text input update.
    let focused = world
        .get_resource::<InputFocus>()
        .and_then(InputFocus::get)
        == Some(mounted.text_input);
    if !focused {
        let mut ent = world.entity_mut(mounted.text_input);
        if let Ok((mut editable, mut sync)) =
            ent.get_components_mut::<(&mut EditableText, &mut FieldSync)>()
        {
            seed_text_field(&mut editable, &mut sync, current_text.clone());
        }
    }
    if let Some(tf) = world.get::<TextField>(mounted.text_input).copied() {
        if let Some(mut ph_txt) = world.get_mut::<Text>(tf.placeholder) {
            ph_txt.0 = placeholder;
        }
        if let Some(mut ph_node) = world.get_mut::<Node>(tf.placeholder) {
            ph_node.display = visible(current_text.is_empty());
        }
    }
    let rw_mode = if ctx.controls_enabled {
        TextReadWriteMode::Editable
    } else {
        TextReadWriteMode::ReadOnly
    };
    let input_font = widget_font(world, true, BODY_SIZE);
    world.entity_mut(mounted.text_input).insert((
        binding.clone(),
        rw_mode,
        input_font,
        WidgetStyle {
            text: Some(if ctx.controls_enabled {
                TextToken::Primary
            } else {
                TextToken::Muted
            }),
            ..WidgetStyle::input_field(!current_text.is_empty())
        },
    ));
    set_disabled(world, mounted.text_input, !ctx.controls_enabled);

    // Update dropdown trigger options & binding.
    let btn_tip = format!("Browse catalog ({} options)", dropdown_options.len());
    set_disabled(world, mounted.dropdown_btn, !ctx.controls_enabled);
    world.entity_mut(mounted.dropdown_btn).insert((
        binding.clone(),
        CatalogPickerDropdownTrigger {
            options: dropdown_options,
            selected,
        },
        UniversalTooltip(btn_tip),
    ));

    paint_widget_styles(world, mounted.container, &palette);
}

fn on_catalog_dropdown_trigger(
    ev: On<Activate>,
    triggers: Query<
        (&UniversalControlBinding, &CatalogPickerDropdownTrigger),
        Without<InteractionDisabled>,
    >,
    mut commands: Commands,
) {
    let anchor = ev.entity;
    let Ok((binding, trigger)) = triggers.get(anchor) else {
        return;
    };
    let binding = binding.clone();
    let options = trigger.options.clone();
    let selected = trigger.selected.clone();

    commands.queue(move |world: &mut World| {
        if world.get_entity(anchor).is_err() {
            return;
        }
        // Toggle behavior: if a dropdown overlay is already anchored here, dismiss it.
        let dropdown_roots: Vec<Entity> = world
            .query::<&Dropdown>()
            .iter(world)
            .map(|d| d.root)
            .collect();
        let open_overlays: Vec<(Entity, Entity)> = world
            .get_resource::<OverlayStack>()
            .map(|stack| {
                stack
                    .entries
                    .iter()
                    .filter_map(|entry| {
                        let ov = world.get::<Overlay>(entry.entity)?;
                        dropdown_roots
                            .contains(&entry.entity)
                            .then_some((entry.entity, ov.anchor))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut closed_same_anchor = false;
        for (ov_root, ov_anchor) in open_overlays {
            dismiss_overlay(world, ov_root, OverlayDismissReason::Programmatic);
            if ov_anchor == anchor {
                closed_same_anchor = true;
            }
        }
        if closed_same_anchor {
            return;
        }

        let dropdown = spawn_dropdown_overlay(
            world,
            anchor,
            DropdownSpec {
                options,
                selected,
                width: 280.0,
                max_height: 320.0,
            },
        );
        #[derive(Component, Clone, Copy, Debug)]
        struct ActiveUniversalPickerOverlay {
            owner_trigger: Entity,
        }

        let _ = binding;
        world
            .entity_mut(dropdown.root)
            .insert(ActiveUniversalPickerOverlay {
                owner_trigger: anchor,
            })
            .observe(
                |sel: On<DropdownSelected>,
                 q_ov: Query<&ActiveUniversalPickerOverlay>,
                 q_owner: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
                 q_parents: Query<&ChildOf>,
                 q_rows: Query<&crate::ui::universal_inspector::UniversalRowChromeState>,
                 mut commands: Commands| {
                    let dd_ent = sel.entity;
                    let Ok(ov) = q_ov.get(dd_ent) else {
                        return;
                    };
                    let Ok(live_binding) = q_owner.get(ov.owner_trigger) else {
                        commands.queue(move |world: &mut World| {
                            if world.get_entity(dd_ent).is_ok() {
                                dismiss_overlay(world, dd_ent, OverlayDismissReason::Programmatic);
                            }
                        });
                        return;
                    };
                    let mut cur = ov.owner_trigger;
                    let row_ok = loop {
                        if let Ok(chrome) = q_rows.get(cur) {
                            break chrome.controls_enabled
                                && !matches!(
                                    chrome.active_tier,
                                    Some(crate::ui::universal_inspector::DrawerTier::Tier5SafeFallback { .. })
                                );
                        }
                        let Ok(parent) = q_parents.get(cur) else {
                            break true;
                        };
                        cur = parent.parent();
                    };
                    if !row_ok {
                        commands.queue(move |world: &mut World| {
                            if world.get_entity(dd_ent).is_ok() {
                                dismiss_overlay(world, dd_ent, OverlayDismissReason::Programmatic);
                            }
                        });
                        return;
                    }
                    live_binding.emit_write(
                        &mut commands,
                        ov.owner_trigger,
                        LeafWrite::SetLiteral(PropertyLiteral::String(sel.option_id.clone())),
                        true,
                    );
                },
            );
    });
}

fn extract_picker_string(value: &ReadValue) -> String {
    match value {
        ReadValue::Literal {
            value: PropertyLiteral::String(s),
            ..
        } => s.clone(),
        ReadValue::Literal {
            value: PropertyLiteral::Enum { variant, .. },
            ..
        } => variant.trim_start_matches('.').to_owned(),
        ReadValue::Omitted {
            effective_default: Some(PropertyLiteral::String(s)),
        } => s.clone(),
        _ => String::new(),
    }
}

fn icon_for_picker_subtype(subtype: &PropertySubType) -> Icon {
    match subtype {
        PropertySubType::AssetPath(kind) => match kind {
            AssetKind::Texture => Icon::Image,
            AssetKind::Character => Icon::User,
            AssetKind::Music => Icon::Music,
            AssetKind::Sfx => Icon::Volume2,
            AssetKind::Voice => Icon::Mic,
            AssetKind::Script => Icon::FileCode,
            AssetKind::Stage => Icon::Box,
            AssetKind::Movie => Icon::Film,
            AssetKind::Shader => Icon::Sparkles,
            AssetKind::Font => Icon::Type,
            AssetKind::Model3d => Icon::Boxes,
        },
        PropertySubType::CatalogSymbol(domain) => match domain {
            CatalogDomain::CharacterId => Icon::User,
            CatalogDomain::AudioChannel | CatalogDomain::AudioTarget => Icon::Volume2,
            CatalogDomain::StageId => Icon::Box,
            CatalogDomain::ClipRegion => Icon::Crop,
            CatalogDomain::PostProcessEffect | CatalogDomain::ShaderEffect => Icon::Sparkles,
            CatalogDomain::UiRole | CatalogDomain::UiComponent => Icon::LayoutTemplate,
            CatalogDomain::StoryScene => Icon::Clapperboard,
            CatalogDomain::ProfileKey => Icon::Key,
            CatalogDomain::Custom(_) => Icon::Database,
        },
        PropertySubType::ScopedCatalog(query) => match query {
            ScopedCatalogQuery::CharacterPose { .. } => Icon::Smile,
            ScopedCatalogQuery::CharacterMotion { .. } => Icon::Activity,
            ScopedCatalogQuery::StageElement { element_kind, .. } => match element_kind {
                StageElementKind::Anchor => Icon::MapPin,
                StageElementKind::Camera => Icon::Video,
                StageElementKind::Light => Icon::Sun,
                StageElementKind::Prop => Icon::Box,
            },
        },
        _ => Icon::FolderOpen,
    }
}

fn default_placeholder_for_subtype(subtype: &PropertySubType) -> String {
    match subtype {
        PropertySubType::AssetPath(kind) => format!("{kind:?} ID or path…"),
        PropertySubType::CatalogSymbol(CatalogDomain::UiComponent) => "@ui.screen.view…".into(),
        PropertySubType::CatalogSymbol(domain) => format!("{domain:?}…"),
        PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterPose { .. }) => "Pose…".into(),
        PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterMotion { .. }) => {
            "Motion…".into()
        }
        PropertySubType::ScopedCatalog(ScopedCatalogQuery::StageElement {
            element_kind, ..
        }) => format!("{element_kind:?}…"),
        _ => "Select…".into(),
    }
}

fn is_valid_ui_component_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('"') || trimmed.ends_with('"') {
        return false;
    }
    if let Some(rest) = trimmed.strip_prefix('@') {
        let mut parts = rest.split('.');
        let Some(first) = parts.next() else {
            return false;
        };
        let rest_parts: Vec<&str> = parts.collect();
        !first.is_empty()
            && !rest_parts.is_empty()
            && std::iter::once(first)
                .chain(rest_parts)
                .all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    } else {
        trimmed
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
    }
}

fn describe_picker_badge_tooltip(
    subtype: &PropertySubType,
    current: &str,
    option_count: usize,
) -> String {
    let kind_str = match subtype {
        PropertySubType::AssetPath(kind) => format!("Asset ({kind:?})"),
        PropertySubType::CatalogSymbol(dom) => format!("Catalog ({dom:?})"),
        PropertySubType::ScopedCatalog(q) => format!("Scoped catalog ({q:?})"),
        _ => "Catalog".into(),
    };
    if current.is_empty() {
        format!("{kind_str} — {option_count} available")
    } else {
        format!("{kind_str}: `{current}` ({option_count} available)")
    }
}
