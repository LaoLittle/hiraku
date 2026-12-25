use crate::scene::screen_ui::{
    Button, FitText, NodeImageMode, ScreenLayout, ScreenSpec, ScreenUiButton, ScreenUiButtonText,
    ScreenUiImageButton, ScreenUiNode, ScreenUiScrollable, ScreenUiToggle, TextUnderlineImage,
    UiAnimationPlayer, UiButtonContent, UiFonts, UiReactiveGeometry, UiScrollOrigin, UiStyle,
    VisualBox, align_items_from_option, default_text_outline, image_node,
    justify_content_from_option, justify_from_align, justify_text_from_align, screen_image_node,
    stretched_image_node, texture_rect,
};
use crate::scene::{
    BarNode, ButtonNode, ContainerNode, RuntimeMenuButton, ScreenImageButtonNode,
    ScreenNode, SpacerNode, TextNode, UiEnabledBinding, UiProgressBinding,
    UiReactiveEnabledBinding, UiReactiveProgressBinding, UiReactiveTextBinding,
    UiReactiveVisibilityBinding, UiTextBinding, UiVisibilityBinding, align_items_from_align,
    color_from_rgba, ui_text_font,
};
use bevy::prelude::*;
use super::deferred_image::{PendingImages, mount_texture};

pub(crate) fn build_screen_ui_children(
    commands: &mut Commands,
    root: Entity,
    asset_server: &AssetServer,
    mut preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    screen: &ScreenSpec,
    image_handles: &mut Vec<Handle<Image>>,
) -> Vec<Entity> {
    let mut top_level = Vec::new();

    if let Some(texture) = screen.background_texture.as_ref() {
        let image = crate::scene::save_preview::load_image(
            asset_server,
            preview_cache.as_mut().map(|c| &mut **c),
            &texture.path,
        );
        image_handles.push(image.clone());
        let background = commands
            .spawn((
                ScreenUiNode,
                Pickable::IGNORE,
                image_node(image, texture.rect),
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    bottom: px(0.0),
                    ..default()
                },
            ))
            .id();
        top_level.push(background);
    }

    if !screen.panel {
        for child in &screen.children {
            let child_entity = spawn_screen_node_entity(
                commands,
                root,
                asset_server,
                preview_cache.as_mut().map(|c| &mut **c),
                ui_fonts,
                ui_style,
                child,
                image_handles,
            );
            top_level.push(child_entity);
        }
        let mut node = Node {
            width: percent(100.0),
            height: percent(100.0),
            position_type: PositionType::Absolute,
            padding: UiRect::all(px(screen.padding.max(0.0))),
            row_gap: px(screen.gap.max(0.0)),
            column_gap: px(screen.gap.max(0.0)),
            justify_content: justify_from_align(screen.yalign),
            align_items: align_items_from_align(screen.xalign),
            ..default()
        };
        apply_screen_layout(&mut node, &screen.layout);
        let authored_height = node.height == percent(100.) && screen.layout.reactive_size.is_none();
        let content = commands
            .spawn((
                ScreenUiNode,
                Pickable::IGNORE,
                node,
                BackgroundColor(
                    screen
                        .background
                        .or(screen.overlay)
                        .map(color_from_rgba)
                        .unwrap_or(Color::NONE),
                ),
            ))
            .id();
        if authored_height { commands.entity(content).insert(crate::display::DesignHeight); }
        commands.entity(content).add_children(&top_level);
        apply_live_layout_bindings(commands, content, &screen.layout);
        return vec![content];
    }

    let mut panel_node = Node {
        width: screen.width.map(px).unwrap_or(percent(72.0)),
        max_width: percent(92.0),
        padding: UiRect::all(px(screen.padding.max(0.0))),
        border: UiRect::all(px(1.0)),
        border_radius: BorderRadius::all(px(18.0)),
        flex_direction: FlexDirection::Column,
        row_gap: px(screen.gap.max(0.0)),
        ..default()
    };
    apply_screen_layout(&mut panel_node, &screen.layout);
    let panel = commands
        .spawn((
            ScreenUiNode,
            Pickable::IGNORE,
            panel_node,
            BackgroundColor(
                screen
                    .background
                    .map(color_from_rgba)
                    .unwrap_or(ui_style.choice_panel_bg),
            ),
            BorderColor::all(
                screen
                    .border
                    .map(color_from_rgba)
                    .unwrap_or(ui_style.choice_button_border),
            ),
        ))
        .id();
    apply_live_layout_bindings_inner(commands, panel, &screen.layout, false);

    let mut panel_children = Vec::new();
    if let Some(title) = screen.title.as_ref() {
        panel_children.push(
            commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    Text::new(title.clone()),
                    ui_text_font(ui_fonts, 34.0),
                    TextColor(ui_style.speaker_color),
                    default_text_outline(),
                ))
                .id(),
        );
    }
    for child in &screen.children {
        panel_children.push(spawn_screen_node_entity(
            commands,
            root,
            asset_server,
            preview_cache.as_mut().map(|c| &mut **c),
            ui_fonts,
            ui_style,
            child,
            image_handles,
        ));
    }
    commands.entity(panel).add_children(&panel_children);

    top_level.push(panel);
    let content = commands
        .spawn((
            ScreenUiNode,
            Pickable::IGNORE,
            screen_content_root_node(screen),
            crate::display::DesignHeight,
            screen_overlay_background(screen),
        ))
        .id();
    commands.entity(content).add_children(&top_level);
    apply_layout_visibility(commands, content, &screen.layout);
    vec![content]
}

pub(crate) fn screen_root_node() -> Node {
    Node {
        position_type: PositionType::Absolute,
        width: percent(100.0),
        height: percent(100.0),
        left: px(0.0),
        right: px(0.0),
        top: px(0.0),
        bottom: px(0.0),
        justify_content: JustifyContent::Start,
        align_items: AlignItems::Start,
        ..default()
    }
}

pub(crate) fn screen_content_root_node(screen: &ScreenSpec) -> Node {
    Node {
        position_type: PositionType::Absolute,
        width: percent(100.0),
        height: percent(100.0),
        left: px(0.0),
        right: px(0.0),
        top: px(0.0),
        bottom: px(0.0),
        justify_content: if screen.panel {
            justify_from_align(screen.yalign)
        } else {
            JustifyContent::Start
        },
        align_items: if screen.panel {
            align_items_from_align(screen.xalign)
        } else {
            AlignItems::Start
        },
        padding: UiRect::all(px(if screen.panel { 24.0 } else { 0.0 })),
        ..default()
    }
}

pub(crate) fn screen_overlay_background(screen: &ScreenSpec) -> BackgroundColor {
    BackgroundColor(
        screen
            .overlay
            .map(color_from_rgba)
            .unwrap_or(Color::BLACK.with_alpha(0.35)),
    )
}

pub(crate) fn apply_screen_layout(node: &mut Node, layout: &ScreenLayout) {
    if layout.fit_content {
        node.width = Val::Auto;
        node.height = Val::Auto;
        node.flex_shrink = 0.0;
    }
    if layout.clip {
        node.overflow = Overflow::clip();
    }
    if let Some(width) = layout.width {
        node.width = px(width);
    }
    if let Some(width) = layout.width_percent {
        node.width = vw(width);
    }
    if let Some(height) = layout.height {
        node.height = px(height);
    }
    if let Some(height) = layout.height_percent {
        node.height = vh(height);
    }
    if let Some(min_width) = layout.min_width {
        node.min_width = px(min_width);
    }

    if layout.left.is_some()
        || layout.left_percent.is_some()
        || layout.right.is_some()
        || layout.right_percent.is_some()
        || layout.top.is_some()
        || layout.top_percent.is_some()
        || layout.bottom.is_some()
        || layout.bottom_percent.is_some()
    {
        node.position_type = PositionType::Absolute;
    }
    if let Some(left) = layout.left {
        node.left = px(left);
    }
    if let Some(left) = layout.left_percent {
        node.left = vw(left);
    }
    if let Some(right) = layout.right {
        node.right = px(right);
    }
    if let Some(right) = layout.right_percent {
        node.right = vw(right);
    }
    if let Some(top) = layout.top {
        node.top = px(top);
    }
    if let Some(top) = layout.top_percent {
        node.top = vh(top);
    }
    if let Some(bottom) = layout.bottom {
        node.bottom = px(bottom);
    }
    if let Some(bottom) = layout.bottom_percent {
        node.bottom = vh(bottom);
    }
    if let Some(frame) = layout.keyframes.first() {
        let (origin, u, v) = match *frame {
            crate::ui::UiKeyframe::Rect(_, x, y, w, h, _) => (
                Vec2::new(x as f32, y as f32),
                Vec2::new(w as f32, 0.0),
                Vec2::new(0.0, h as f32),
            ),
            crate::ui::UiKeyframe::Quad(_, x, y, ux, uy, vx, vy, _)
            | crate::ui::UiKeyframe::QuadStepAlpha(_, x, y, ux, uy, vx, vy, _) => (
                Vec2::new(x as f32, y as f32),
                Vec2::new(ux as f32, uy as f32),
                Vec2::new(vx as f32, vy as f32),
            ),
        };
        let (bounds, _, _) = crate::render::ui_quad::projection(origin, u, v);
        node.position_type = PositionType::Absolute;
        node.flex_shrink = 0.0;
        node.left = px(bounds.min.x);
        node.top = px(bounds.min.y);
        node.right = Val::Auto;
        node.bottom = Val::Auto;
        node.width = px(bounds.width());
        node.height = px(bounds.height());
    }
}

pub(crate) fn screen_text_font(ui_fonts: &UiFonts, size: f32, layout: &ScreenLayout) -> TextFont {
    let font = ui_text_font(ui_fonts, size);
    let font = match &layout.font_family {
        Some(family) => crate::fonts::with_family_fallback(font, family),
        None => font,
    };
    crate::fonts::with_explicit_weight_variation(font)
}

pub(crate) fn screen_text_initial(source: &str, layout: &ScreenLayout) -> String {
    if layout.text_reveal.is_some() || layout.reactive_text_reveal.is_some() {
        return String::new();
    }
    hiraku_text::parse(source)
        .ok()
        .filter(|document| {
            document.ruby.is_empty()
                && document.layout_breaks.is_empty()
                && document
                    .styles
                    .iter()
                    .all(|style| *style == hiraku_text::TextStyle::default())
        })
        .map_or_else(String::new, |document| document.text)
}

pub(crate) fn spawn_screen_node_entity(
    commands: &mut Commands,
    root: Entity,
    asset_server: &AssetServer,
    preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    node: &ScreenNode,
    image_handles: &mut Vec<Handle<Image>>,
) -> Entity {
    spawn_screen_node_in_container(
        commands,
        root,
        asset_server,
        preview_cache,
        ui_fonts,
        ui_style,
        node,
        image_handles,
        false,
    )
}

pub(crate) fn spawn_screen_node_in_container(
    commands: &mut Commands,
    root: Entity,
    asset_server: &AssetServer,
    mut preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    node: &ScreenNode,
    image_handles: &mut Vec<Handle<Image>>,
    fill_text_width: bool,
) -> Entity {
    match node {
        ScreenNode::Input(input) => crate::scene::widgets::spawn_input(
            commands,
            root,
            input,
            ui_fonts,
            asset_server,
            preview_cache,
            image_handles,
        ),
        ScreenNode::Text(TextNode {
            text,
            binding,
            reactive_text,
            size,
            color,
            align,
            layout,
        }) => {
            let mut node = Node {
                flex_shrink: 0.0,
                ..default()
            };
            apply_screen_layout(&mut node, layout);
            let fill_text_width = fill_text_width
                && !layout.fit_content
                && layout.width.is_none()
                && layout.width_percent.is_none();
            if fill_text_width {
                node.width = percent(100);
            }
            // Authored layout/visibility belongs to the wrapper. The text leaf
            // can hide during fitting without overriding .visible(...) or
            // removing its box from Bevy layout.
            let wrapper = commands
                .spawn((ScreenUiNode, Pickable::IGNORE, node.clone()))
                .id();
            if layout.text_fit {
                node = Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    width: percent(100),
                    height: percent(100),
                    min_width: px(0),
                    flex_shrink: 0.0,
                    ..default()
                };
            } else {
                let constrained =
                    fill_text_width || layout.width.is_some() || layout.width_percent.is_some();
                node = Node {
                    width: if constrained { percent(100) } else { Val::Auto },
                    min_width: if constrained { px(0) } else { Val::Auto },
                    flex_shrink: 0.0,
                    ..default()
                };
            }
            let entity = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    node,
                    Text::new(screen_text_initial(text, layout)),
                    screen_text_font(ui_fonts, *size, layout),
                    layout.line_height.map(bevy::text::LineHeight::Px).unwrap_or_default(),
                    TextLayout::new(
                        justify_text_from_align(align.unwrap_or(0.0)),
                        if layout.text_fit {
                            LineBreak::NoWrap
                        } else {
                            LineBreak::WordOrCharacter
                        },
                    ),
                    TextColor(color.map(color_from_rgba).unwrap_or(ui_style.line_color)),
                    if layout.text_shadow == Some(false) {
                        TextShadow {
                            offset: Vec2::ZERO,
                            color: Color::NONE,
                        }
                    } else {
                        default_text_outline()
                    },
                ))
                .id();
            commands.entity(entity).insert((
                crate::scene::rich_text::RichTextSource::new(text.clone(), layout),
                crate::scene::rich_text::RichGlyphs::default(),
            ));
            if layout.text_fit {
                commands.entity(entity).insert((
                    FitText {
                        maximum: *size,
                        align: align.unwrap_or(0.0).clamp(0.0, 1.0),
                        ..default()
                    },
                    Visibility::Hidden,
                ));
            }
            if let Some(template) = binding {
                commands.entity(entity).insert(UiTextBinding {
                    template: template.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(expression) = reactive_text {
                commands.entity(entity).insert(UiReactiveTextBinding {
                    expression: expression.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            commands.entity(wrapper).add_child(entity);
            if let Some(underline) = &layout.text_underline {
                let image = crate::scene::save_preview::load_image(
                    asset_server,
                    preview_cache,
                    &underline.texture.path,
                );
                image_handles.push(image.clone());
                let mut artwork = screen_image_node(image, underline.texture.rect, layout);
                artwork.image_mode = NodeImageMode::Stretch;
                let line = commands
                    .spawn((
                        ScreenUiNode,
                        TextUnderlineImage,
                        Pickable::IGNORE,
                        artwork,
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(underline.offset),
                            width: px(0),
                            height: px(underline.height),
                            ..default()
                        },
                    ))
                    .id();
                commands.entity(entity).add_child(line);
            }
            apply_live_layout_bindings(commands, wrapper, layout);
            wrapper
        }
        ScreenNode::Button(ButtonNode {
            hovered_when_disabled,
            children,
            hovered_content,
            pressed_content,
            text,
            value,
            on_click,
            enabled,
            enabled_binding,
            reactive_enabled,
            size,
            color,
            hovered_color,
            pressed_color,
            insensitive_color,
            background,
            border,
            hovered_background,
            pressed_background,
            background_texture,
            hovered_background_texture,
            hover_scale,
            press_scale,
            align,
            padding_x,
            padding_y,
            border_width,
            radius,
            layout,
        }) => {
            let callback = on_click.clone();
            let normal_texture = background_texture.as_ref().map(|texture| {
                crate::scene::save_preview::load_image(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    &texture.path,
                )
            });
            let hovered_texture = hovered_background_texture.as_ref().map(|texture| {
                crate::scene::save_preview::load_image(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    &texture.path,
                )
            });
            image_handles.extend(normal_texture.iter().cloned());
            image_handles.extend(hovered_texture.iter().cloned());
            // A textured button uses its image as the complete visual surface.
            // Keep the Bevy UI background transparent unless the script
            // explicitly layers a color behind it.
            let textured = background_texture.is_some();
            let normal_background = background.map(color_from_rgba).unwrap_or_else(|| {
                if textured {
                    Color::NONE
                } else {
                    ui_style.choice_button_bg
                }
            });
            let hovered_background = hovered_background.map(color_from_rgba).unwrap_or_else(|| {
                if textured {
                    Color::NONE
                } else {
                    ui_style.choice_button_hovered
                }
            });
            let pressed_background = pressed_background.map(color_from_rgba).unwrap_or_else(|| {
                if textured {
                    Color::NONE
                } else {
                    ui_style.choice_button_pressed
                }
            });
            let insensitive_background = normal_background;
            let normal_text_color = color
                .map(color_from_rgba)
                .unwrap_or(ui_style.choice_text_color);
            let hovered_text_color = hovered_color
                .map(color_from_rgba)
                .unwrap_or(normal_text_color);
            let pressed_text_color = pressed_color
                .map(color_from_rgba)
                .unwrap_or(hovered_text_color);
            let insensitive_text_color = insensitive_color
                .map(color_from_rgba)
                .unwrap_or(normal_text_color.with_alpha(0.45));
            let mut button_node = Node {
                width: percent(100.0),
                border: UiRect::all(px(border_width.unwrap_or(1.0).max(0.0))),
                padding: UiRect::axes(
                    px(padding_x.unwrap_or(18.0).max(0.0)),
                    px(padding_y.unwrap_or(14.0).max(0.0)),
                ),
                justify_content: justify_from_align(align.unwrap_or(0.5)),
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(radius.unwrap_or(14.0).max(0.0))),
                ..default()
            };
            apply_screen_layout(&mut button_node, layout);
            let initial_background = if *enabled {
                normal_background
            } else {
                insensitive_background
            };
            let initial_text_color = if *enabled {
                normal_text_color
            } else {
                insensitive_text_color
            };
            let label_source = if children.is_empty() {
                text.clone()
            } else {
                String::new()
            };
            let text = commands
                .spawn((
                    ScreenUiNode,
                    ScreenUiButtonText,
                    Pickable::IGNORE,
                    Text::new(screen_text_initial(&label_source, layout)),
                    screen_text_font(ui_fonts, *size, layout),
                    layout.line_height.map(bevy::text::LineHeight::Px).unwrap_or_default(),
                    TextColor(initial_text_color),
                    TextLayout {
                        justify: justify_text_from_align(align.unwrap_or(0.5)),
                        ..default()
                    },
                    if layout.text_shadow == Some(false) {
                        TextShadow {
                            offset: Vec2::ZERO,
                            color: Color::NONE,
                        }
                    } else {
                        default_text_outline()
                    },
                ))
                .id();
            commands.entity(text).insert((
                crate::scene::rich_text::RichTextSource::new(label_source, layout),
                crate::scene::rich_text::RichGlyphs::default(),
            ));
            let button = commands
                .spawn((
                    ScreenUiNode,
                    Button,
                    button_node,
                    UiTransform::IDENTITY,
                    BackgroundColor(initial_background),
                    BorderColor::all(border.map(color_from_rgba).unwrap_or_else(|| {
                        if textured {
                            Color::NONE
                        } else {
                            ui_style.choice_button_border
                        }
                    })),
                ))
                .id();
            if let Some(image) = normal_texture.clone() {
                commands.entity(button).insert(stretched_image_node(
                    image,
                    background_texture.as_ref().and_then(|texture| texture.rect),
                ));
            }
            commands.entity(button).insert(ScreenUiButton {
                hovered_when_disabled: *hovered_when_disabled,
                root,
                value: value.clone(),
                enabled: *enabled,
                text_entity: text,
                normal_background,
                hovered_background,
                pressed_background,
                insensitive_background,
                normal_text_color,
                hovered_text_color,
                pressed_text_color,
                insensitive_text_color,
                hover_scale: *hover_scale,
                press_scale: *press_scale,
                normal_texture: normal_texture.clone(),
                normal_atlas: None,
                normal_rect: background_texture
                    .as_ref()
                    .and_then(|texture| texture.rect)
                    .map(texture_rect),
                hovered_texture,
                hovered_atlas: None,
                hovered_rect: hovered_background_texture
                    .as_ref()
                    .and_then(|texture| texture.rect)
                    .map(texture_rect),
            });
            if let Some(signal) = enabled_binding {
                commands.entity(button).insert(UiEnabledBinding {
                    signal: signal.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(expression) = reactive_enabled {
                commands.entity(button).insert(UiReactiveEnabledBinding {
                    expression: expression.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(callback) = callback {
                commands.entity(button).insert(RuntimeMenuButton {
                    callback,
                    screen_root: Some(root),
                });
            }
            let has_states = hovered_content.is_some() || pressed_content.is_some();
            let normal_parent = if has_states {
                let group = commands
                    .spawn((ScreenUiNode, Pickable::IGNORE, Node::default()))
                    .id();
                commands.entity(button).add_child(group);
                group
            } else {
                button
            };
            commands.entity(normal_parent).add_child(text);
            for child in children {
                let child = spawn_screen_node_entity(
                    commands,
                    root,
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    ui_fonts,
                    ui_style,
                    child,
                    image_handles,
                );
                commands.entity(normal_parent).add_child(child);
            }
            if has_states {
                let mut states = [None, None];
                for (index, content) in [hovered_content, pressed_content].into_iter().enumerate() {
                    if let Some(content) = content.as_deref() {
                        let group = commands
                            .spawn((
                                ScreenUiNode,
                                Pickable::IGNORE,
                                Node {
                                    display: Display::None,
                                    ..default()
                                },
                            ))
                            .id();
                        let child = spawn_screen_node_entity(
                            commands,
                            root,
                            asset_server,
                            preview_cache.as_mut().map(|c| &mut **c),
                            ui_fonts,
                            ui_style,
                            content,
                            image_handles,
                        );
                        commands.entity(group).add_child(child);
                        commands.entity(button).add_child(group);
                        states[index] = Some(group);
                    }
                }
                commands.entity(button).insert(UiButtonContent {
                    normal: normal_parent,
                    hovered: states[0],
                    pressed: states[1],
                });
            }
            apply_live_layout_bindings(commands, button, layout);
            button
        }
        ScreenNode::Image(crate::scene::ScreenImageNode { texture, placeholder, layout }) => {
            let (image, rect, pending) = mount_texture(
                asset_server,
                preview_cache.as_mut().map(|c| &mut **c),
                texture,
                placeholder.as_ref(),
                image_handles,
            );
            let mut node = Node::default();
            apply_screen_layout(&mut node, layout);
            let mut image = screen_image_node(image, rect, layout);
            image.flip_x = layout.flip_x;
            let entity = commands
                .spawn((ScreenUiNode, Pickable::IGNORE, image, node))
                .id();
            if pending.is_some() {
                commands.entity(entity).insert(PendingImages([pending, None, None]));
            }
            apply_live_layout_bindings(commands, entity, layout);
            if let Some(track) = &layout.track {
                crate::scene::ui_tracks::mount(commands, asset_server, placeholder.is_none().then_some(root), entity, track, layout.repeat_keyframes);
            }
            if let Some(shader) = &layout.shader {
                let handle: Handle<Shader> = asset_server.load(shader.path.clone());
                if placeholder.is_none() {
                    let dependency = handle.clone();
                    commands.queue(move |world: &mut World| {
                        if let Ok(mut root) = world.get_entity_mut(root) {
                            if let Some(mut deps) = root.get_mut::<crate::render::ui_quad::UiShaderAssets>() {
                                deps.0.push(dependency);
                            } else {
                                root.insert(crate::render::ui_quad::UiShaderAssets(vec![dependency]));
                            }
                        }
                    });
                }
                let textures: Vec<_> = shader
                    .textures
                    .iter()
                    .map(|path| {
                        crate::scene::save_preview::load_image(
                            asset_server,
                            preview_cache.as_mut().map(|c| &mut **c),
                            path,
                        )
                    })
                    .collect();
                if placeholder.is_none() {
                    image_handles.extend(textures.iter().cloned());
                }
                commands
                    .entity(entity)
                    .insert(crate::render::ui_quad::UiShaderSource {
                        shader: handle,
                        textures,
                        keys: shader.keys.clone(),
                        blend: shader.blend,
                        alpha_blend: shader.alpha_blend,
                        custom_uniform: shader
                            .custom_uniform
                            .clone()
                            .map(crate::EffectUniform::from_bytes),
                    });
            }
            entity
        }
        ScreenNode::ImageButton(ScreenImageButtonNode {
            placeholders,
            pressed_texture,
            pressed_layout,
            texture,
            hovered_texture,
            hovered_layout,
            hover_scale,
            press_scale,
            value,
            on_click,
            enabled,
            enabled_binding,
            reactive_enabled,
            hovered_when_disabled,
            layout,
        }) => {
            let callback = on_click.clone();
            let mut targets = [None, None, None];
            let mut mount = |index: usize, texture: &crate::ui::ScreenTexture| {
                let placeholder = placeholders.as_ref().and_then(|states| states[index].as_ref());
                let (handle, rect, target) = mount_texture(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    texture,
                    placeholder,
                    image_handles,
                );
                targets[index] = target;
                (handle, rect)
            };
            let (image, rect) = mount(0, texture);
            let (hovered_image, hovered_rect) = hovered_texture.as_ref().map(|t| mount(1, t)).unzip();
            let (pressed_image, pressed_rect) = pressed_texture.as_ref().map(|t| mount(2, t)).unzip();
            let pressed_node = pressed_layout.as_ref().map(|layout| {
                let mut node = Node::default();
                apply_screen_layout(&mut node, layout);
                node
            });
            let mut node = Node::default();
            apply_screen_layout(&mut node, layout);
            let normal_node = node.clone();
            let hovered_node = hovered_layout.as_ref().map(|layout| {
                let mut node = Node::default();
                apply_screen_layout(&mut node, layout);
                node
            });
            let normal_rect = rect.map(texture_rect);
            let mut artwork = screen_image_node(image.clone(), rect, layout);
            artwork.flip_x = layout.flip_x;
            let entity = commands
                .spawn((
                    ScreenUiNode,
                    Button,
                    BackgroundColor(Color::NONE),
                    artwork,
                    node,
                    UiTransform::IDENTITY,
                    ScreenUiImageButton {
                        pressed_texture: pressed_image,
                        pressed_rect: pressed_rect.flatten().map(texture_rect),
                        pressed_node,
                        root,
                        value: value.clone(),
                        enabled: *enabled,
                        hovered_when_disabled: *hovered_when_disabled,
                        normal_rect,
                        normal_texture: image,
                        normal_atlas: None,
                        hovered_rect: hovered_rect.flatten().map(texture_rect),
                        hovered_texture: hovered_image,
                        hovered_atlas: None,
                        hovered_node,
                        normal_node,
                        hover_scale: *hover_scale,
                        press_scale: *press_scale,
                    },
                ))
                .id();
            if targets.iter().any(Option::is_some) {
                commands.entity(entity).insert(PendingImages(targets));
            }
            if let Some(callback) = callback {
                commands.entity(entity).insert(RuntimeMenuButton {
                    callback,
                    screen_root: Some(root),
                });
            }
            if let Some(signal) = enabled_binding {
                commands.entity(entity).insert(UiEnabledBinding {
                    signal: signal.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(expression) = reactive_enabled {
                commands.entity(entity).insert(UiReactiveEnabledBinding {
                    expression: expression.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            apply_live_layout_bindings(commands, entity, layout);
            entity
        }
        ScreenNode::Bar(BarNode {
            value,
            binding,
            reactive_value,
            min,
            max,
            width,
            height,
            background,
            fill,
            border,
            layout,
        }) => {
            let span = (*max - *min).max(f32::EPSILON);
            let progress = ((*value - *min) / span).clamp(0.0, 1.0);

            let mut bar_node = Node {
                width: px(*width),
                height: px(*height),
                border: UiRect::all(px(1.0)),
                align_items: AlignItems::Stretch,
                ..default()
            };
            apply_screen_layout(&mut bar_node, layout);
            let bar = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    bar_node,
                    BackgroundColor(
                        background
                            .map(color_from_rgba)
                            .unwrap_or(Color::BLACK.with_alpha(0.28)),
                    ),
                    BorderColor::all(
                        border
                            .map(color_from_rgba)
                            .unwrap_or(ui_style.choice_button_border),
                    ),
                ))
                .id();
            let fill = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    Node {
                        width: percent(progress * 100.0),
                        height: percent(100.0),
                        ..default()
                    },
                    BackgroundColor(
                        fill.map(color_from_rgba)
                            .unwrap_or(ui_style.choice_button_pressed),
                    ),
                ))
                .id();
            commands.entity(bar).add_child(fill);
            if let Some(signal) = binding {
                commands.entity(fill).insert(UiProgressBinding {
                    signal: signal.clone(),
                    min: *min,
                    max: *max,
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(expression) = reactive_value {
                commands.entity(fill).insert(UiReactiveProgressBinding {
                    expression: expression.clone(),
                    min: *min,
                    max: *max,
                    rendered_revision: u64::MAX,
                });
            }
            apply_live_layout_bindings(commands, bar, layout);
            bar
        }
        ScreenNode::Row(ContainerNode {
            gap,
            padding,
            background,
            border,
            justify,
            align_items,
            layout,
            children,
        }) => {
            let mut node = Node {
                width: percent(100.0),
                column_gap: px(*gap),
                padding: UiRect::all(px((*padding).max(0.0))),
                border: UiRect::all(px(if border.is_some() { 1.0 } else { 0.0 })),
                justify_content: justify_content_from_option(justify),
                align_items: align_items_from_option(align_items),
                ..default()
            };
            apply_screen_layout(&mut node, layout);
            let container = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    node,
                    BackgroundColor(
                        background
                            .map(color_from_rgba)
                            .unwrap_or(Color::BLACK.with_alpha(0.0)),
                    ),
                    BorderColor::all(
                        border
                            .map(color_from_rgba)
                            .unwrap_or(Color::BLACK.with_alpha(0.0)),
                    ),
                ))
                .id();
            let children = children
                .iter()
                .map(|child| {
                    spawn_screen_node_entity(
                        commands,
                        root,
                        asset_server,
                        preview_cache.as_mut().map(|c| &mut **c),
                        ui_fonts,
                        ui_style,
                        child,
                        image_handles,
                    )
                })
                .collect::<Vec<_>>();
            commands.entity(container).add_children(&children);
            apply_live_layout_bindings(commands, container, layout);
            container
        }
        ScreenNode::Column(ContainerNode {
            gap,
            padding,
            background,
            border,
            justify,
            align_items,
            layout,
            children,
        }) => {
            let mut node = Node {
                width: percent(100.0),
                flex_direction: FlexDirection::Column,
                row_gap: px(*gap),
                padding: UiRect::all(px((*padding).max(0.0))),
                border: UiRect::all(px(if border.is_some() { 1.0 } else { 0.0 })),
                justify_content: justify_content_from_option(justify),
                align_items: align_items_from_option(align_items),
                ..default()
            };
            apply_screen_layout(&mut node, layout);
            let container = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    node,
                    BackgroundColor(
                        background
                            .map(color_from_rgba)
                            .unwrap_or(Color::BLACK.with_alpha(0.0)),
                    ),
                    BorderColor::all(
                        border
                            .map(color_from_rgba)
                            .unwrap_or(Color::BLACK.with_alpha(0.0)),
                    ),
                ))
                .id();
            let children = children
                .iter()
                .map(|child| {
                    spawn_screen_node_entity(
                        commands,
                        root,
                        asset_server,
                        preview_cache.as_mut().map(|c| &mut **c),
                        ui_fonts,
                        ui_style,
                        child,
                        image_handles,
                    )
                })
                .collect::<Vec<_>>();
            commands.entity(container).add_children(&children);
            apply_live_layout_bindings(commands, container, layout);
            container
        }
        ScreenNode::Scrollable(scrollable) => {
            let mut node = Node {
                width: percent(100.0),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll_y(),
                ..default()
            };
            apply_screen_layout(&mut node, &scrollable.layout);
            let container = commands
                .spawn((
                    ScreenUiNode,
                    ScreenUiScrollable {
                        speed: scrollable.speed,
                    },
                    crate::ui::InitialScrollAnchor(scrollable.default_scroll_anchor),
                    ScrollPosition::default(),
                    node,
                ))
                .id();
            if let Some(origin) = scrollable.origin {
                commands.entity(container).insert(UiScrollOrigin(origin));
            }
            let children = scrollable
                .children
                .iter()
                .map(|child| {
                    spawn_screen_node_in_container(
                        commands,
                        root,
                        asset_server,
                        preview_cache.as_mut().map(|c| &mut **c),
                        ui_fonts,
                        ui_style,
                        child,
                        image_handles,
                        true,
                    )
                })
                .collect::<Vec<_>>();
            commands.entity(container).add_children(&children);
            apply_live_layout_bindings(commands, container, &scrollable.layout);
            container
        }
        ScreenNode::Toggle(toggle) => {
            let (unchecked_image, unchecked_rect, pending_off) = mount_texture(
                asset_server,
                preview_cache.as_mut().map(|c| &mut **c),
                &toggle.unchecked.texture,
                toggle.unchecked.placeholder.as_ref(),
                image_handles,
            );
            let (checked_image, checked_rect, pending_on) = mount_texture(
                asset_server,
                preview_cache,
                &toggle.checked.texture,
                toggle.checked.placeholder.as_ref(),
                image_handles,
            );
            let mut unchecked_node = Node::default();
            apply_screen_layout(&mut unchecked_node, &toggle.unchecked.layout);
            let mut checked_node = Node::default();
            apply_screen_layout(&mut checked_node, &toggle.checked.layout);
            let unchecked_atlas: Option<TextureAtlas> = None;
            let checked_atlas: Option<TextureAtlas> = None;
            let unchecked_rect = unchecked_rect.map(texture_rect);
            let checked_rect = checked_rect.map(texture_rect);
            let (initial_image, initial_atlas, initial_rect) = if toggle.value {
                (checked_image.clone(), checked_atlas.clone(), checked_rect)
            } else {
                (
                    unchecked_image.clone(),
                    unchecked_atlas.clone(),
                    unchecked_rect,
                )
            };
            let initial_node = if toggle.value {
                checked_node.clone()
            } else {
                unchecked_node.clone()
            };
            let mut image_node = ImageNode::new(initial_image).with_mode(NodeImageMode::Stretch);
            image_node.visual_box = VisualBox::BorderBox;
            image_node.texture_atlas = initial_atlas;
            image_node.rect = initial_rect;
            let entity = commands
                .spawn((
                    ScreenUiNode,
                    Button,
                    BackgroundColor(Color::NONE),
                    image_node,
                    initial_node,
                    ScreenUiToggle {
                        checked: toggle.value,
                        unchecked_node,
                        checked_node,
                        unchecked_texture: unchecked_image,
                        unchecked_atlas,
                        unchecked_rect,
                        checked_texture: checked_image,
                        checked_atlas,
                        checked_rect,
                    },
                ))
                .id();
            if pending_off.is_some() || pending_on.is_some() {
                commands.entity(entity).insert(PendingImages([pending_off, pending_on, None]));
            }
            apply_live_layout_bindings(commands, entity, &toggle.unchecked.layout);
            crate::scene::ui_hover::changes::attach_toggle_visuals(commands, entity, &toggle.visual_hover);
            commands
                .entity(entity)
                .insert(crate::scene::widgets::ToggleCallback {
                    root,
                    enabled: toggle.enabled,
                    enabled_binding: toggle.reactive_enabled.clone(),
                    callback: toggle.on_change.clone(),
                    binding: toggle.reactive_value.clone(),
                    revision: u64::MAX,
                    story_revision: None,
                    had_local_state: false,
                });
            if !toggle.enabled {
                commands
                    .entity(entity)
                    .insert(bevy::ui::InteractionDisabled);
            }
            entity
        }
        ScreenNode::Spacer(SpacerNode {
            width,
            height,
            layout,
        }) => {
            let mut node = Node {
                width: px(*width),
                height: px(*height),
                ..default()
            };
            apply_screen_layout(&mut node, layout);
            let entity = commands.spawn((ScreenUiNode, Pickable::IGNORE, node)).id();
            apply_live_layout_bindings(commands, entity, layout);
            entity
        }
    }
}

pub(crate) fn apply_layout_visibility(
    commands: &mut Commands,
    entity: Entity,
    layout: &ScreenLayout,
) {
    commands.entity(entity).insert(if layout.hidden {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    });
    if let Some(signal) = &layout.visible_binding {
        commands.entity(entity).insert(UiVisibilityBinding {
            signal: signal.clone(),
            rendered_revision: u64::MAX,
        });
    }
    if let Some(expression) = &layout.reactive_visibility {
        commands.entity(entity).insert(UiReactiveVisibilityBinding {
            expression: expression.clone(),
            rendered_revision: u64::MAX,
        });
    }
}

pub(crate) fn apply_live_layout_bindings(
    commands: &mut Commands,
    entity: Entity,
    layout: &ScreenLayout,
) {
    apply_live_layout_bindings_inner(commands, entity, layout, true);
}

pub(crate) fn apply_live_layout_bindings_inner(
    commands: &mut Commands,
    entity: Entity,
    layout: &ScreenLayout,
    visibility: bool,
) {
    let properties = [
        (true, layout.reactive_size.as_deref()),
        (false, layout.reactive_position.as_deref()),
    ]
    .into_iter()
    // Materialization already evaluated immutable geometry. Do not attach a
    // per-frame evaluator to every static artwork in a long history list.
    .filter_map(|(size, property)| {
        property
            .filter(|property| !property.dependencies.is_empty())
            .map(|property| (size, property.clone(), u64::MAX))
    })
    .collect::<Vec<_>>();
    if !properties.is_empty() {
        commands.entity(entity).insert(UiReactiveGeometry {
            properties,
            preserve_width: layout.size_width_override,
        });
    }
    if let Some(handler) = layout.on_hover_change.as_deref() {
        commands.entity(entity).insert(handler.clone());
    }
    if let Some(callback) = layout.on_pressed_change.as_deref() {
        commands
            .entity(entity)
            .insert(crate::scene::ui_timers::UiPressCallback(callback.clone()));
    }
    if let Some(factor) = layout.hover_brightness {
        commands
            .entity(entity)
            .insert(crate::scene::ui_visuals::HoverBrightness(factor));
    }
    commands.entity(entity).insert(UiTransform {
        rotation: Rot2::degrees(layout.rotation),
        ..default()
    });
    if visibility {
        apply_layout_visibility(commands, entity, layout);
    }
    if !layout.keyframes.is_empty() {
        commands.entity(entity).insert((
            crate::scene::ui_keyframes::UiKeyframes::new(&layout.keyframes, layout.repeat_keyframes),
            crate::scene::ui_keyframes::Opacity(0.0),
        ));
    } else {
        if let Some(alpha) = layout.opacity {
            commands
                .entity(entity)
                .insert(crate::scene::ui_keyframes::Opacity(alpha));
        }
        if let Some(expression) = &layout.reactive_opacity {
            commands.entity(entity).insert((
                crate::scene::ui_keyframes::Opacity(layout.opacity.unwrap_or(1.0)),
                crate::ui::UiReactiveOpacityBinding {
                    expression: expression.clone(),
                    rendered_revision: u64::MAX,
                },
            ));
        }
    }
    if layout.hover_offset.is_some() {
        let motion = crate::scene::ui_hover::HoverMotion::new(layout);
        commands.entity(entity).insert((motion.transform(), motion));
    } else if let Some(timeline) = &layout.phase_animation {
        commands.entity(entity).insert((
            UiTransform::IDENTITY,
            UiAnimationPlayer {
                spec: timeline.spec,
                elapsed: 0.0,
                phases: Some(timeline.phases.clone()),
                continuous_rotation: timeline.continuous_rotation,
            },
        ));
    } else if let Some(spec) = layout.animation {
        commands.entity(entity).insert((
            UiTransform::IDENTITY,
            UiAnimationPlayer {
                spec,
                elapsed: 0.0,
                phases: None,
                continuous_rotation: false,
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::text::{FontSource, FontVariationTag, FontVariations};

    #[test]
    fn screen_text_font_sets_explicit_wght_variation_and_keeps_handle_fallback() {
        let regular: Handle<Font> = Handle::default();
        let ui_fonts = UiFonts {
            regular: regular.clone(),
            _fonts: vec![regular.clone()],
        };

        let plain = screen_text_font(&ui_fonts, 30.0, &ScreenLayout::default());
        assert_eq!(plain.font, FontSource::Handle(regular.clone()));
        assert_eq!(plain.weight, FontWeight::NORMAL);
        assert_eq!(
            plain.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 400.0)
                .build()
        );

        let mut layout = ScreenLayout::default();
        layout.font_family = Some("Source Han Sans SC Regular".to_string());
        let named = screen_text_font(&ui_fonts, 30.0, &layout);
        assert_eq!(
            named.font,
            FontSource::List(vec![
                FontSource::Family("Source Han Sans SC Regular".into()),
                FontSource::Handle(regular),
            ])
        );
        assert_eq!(
            named.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 400.0)
                .build()
        );
    }
}
