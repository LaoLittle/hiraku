use super::*;

// ---------------------------------------------------------------------------
// Compact Texture Preview Lightbox Scene (for PreviewRequest::Texture)
// ---------------------------------------------------------------------------

pub fn texture_preview_lightbox_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
            display: Display::None,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
        }
        ZIndex(95)
        TexturePreviewLightbox
        BackgroundColor({Color::srgba(0.03, 0.035, 0.045, 0.68)})
        Pickable::default()
        on(on_lightbox_backdrop_press)
        Children [
            Node {
                width: px(LIGHTBOX_W),
                height: px(LIGHTBOX_H),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.75))
            Pickable::default()
            on(on_absorb_press)
            Children [
                // Header
                Node {
                    width: percent(100),
                    height: px(34),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(10)),
                    border: UiRect::bottom(px(1)),
                    border_radius: BorderRadius::top(px(7)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(7),
                    }
                    Children [
                        @{icons::icon(Icon::Image, 13.5, colors::PAUSE_AMBER)}
                        --
                        Text("Texture Preview")
                        LightboxTitleLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::LayoutGrid, 12.5)} },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Cycle Backdrop (Checker / Dark / Light)")
                        on(on_cycle_backdrop)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::X, 13.5)} },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Close Texture Preview (Esc)")
                        on(on_close_lightbox)
                    ]
                ]
                --
                // Image stage
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    padding: UiRect::all(px(10)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({colors::WORKSPACE_BG})
                Children [
                    Node {
                        width: px(0),
                        height: px(0),
                        display: Display::None,
                    }
                    ImageNode::default()
                    LightboxImageNode
                    Pickable::IGNORE
                    --
                    Text("Loading texture...")
                    LightboxEmptyLabel
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
                --
                // Footer with path/dimensions + Copy/Insert HKS
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(10)),
                    row_gap: px(6),
                    border: UiRect::top(px(1)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Text("")
                    LightboxMetaLabel
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(8),
                    }
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            padding: UiRect::axes(px(8), px(5)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                            overflow: Overflow::clip(),
                        }
                        BackgroundColor({colors::WORKSPACE_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            Text("")
                            LightboxSnippetLabel
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::CALL_CYAN})
                        ]
                        --
                        @PetalsButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::Copy, 12.5)}
                                --
                                Node { margin: UiRect::left(px(5)) }
                                @petals_caption("Copy HKS")
                                LightboxCopyBtnLabel
                            },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        on(on_copy_lightbox_snippet)
                        --
                        @PetalsButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::Plus, 12.5)}
                                --
                                Node { margin: UiRect::left(px(5)) }
                                @petals_caption("Insert")
                            },
                            @variant: PetalsButtonVariant::Primary,
                        }
                        on(on_insert_lightbox_snippet)
                    ]
                ]
            ]
        ]
    }
}

pub(super) fn sync_texture_lightbox_ui(
    project: Res<EditorProject>,
    mut state: ResMut<CharacterPreviewState>,
    mut images: ResMut<Assets<Image>>,
    mut q_modal: Query<&mut Node, With<TexturePreviewLightbox>>,
    mut q_img: Query<
        (&mut ImageNode, &mut Node),
        (With<LightboxImageNode>, Without<TexturePreviewLightbox>),
    >,
    mut q_empty: Query<
        (&mut Text, &mut Node),
        (
            With<LightboxEmptyLabel>,
            Without<TexturePreviewLightbox>,
            Without<LightboxImageNode>,
            Without<LightboxTitleLabel>,
            Without<LightboxMetaLabel>,
            Without<LightboxSnippetLabel>,
            Without<LightboxCopyBtnLabel>,
        ),
    >,
    mut q_title: Query<
        &mut Text,
        (
            With<LightboxTitleLabel>,
            Without<LightboxEmptyLabel>,
            Without<LightboxMetaLabel>,
            Without<LightboxSnippetLabel>,
            Without<LightboxCopyBtnLabel>,
        ),
    >,
    mut q_meta: Query<
        &mut Text,
        (
            With<LightboxMetaLabel>,
            Without<LightboxEmptyLabel>,
            Without<LightboxTitleLabel>,
            Without<LightboxSnippetLabel>,
            Without<LightboxCopyBtnLabel>,
        ),
    >,
    mut q_snippet: Query<
        &mut Text,
        (
            With<LightboxSnippetLabel>,
            Without<LightboxEmptyLabel>,
            Without<LightboxTitleLabel>,
            Without<LightboxMetaLabel>,
            Without<LightboxCopyBtnLabel>,
        ),
    >,
    mut q_copy: Query<
        &mut Text,
        (
            With<LightboxCopyBtnLabel>,
            Without<LightboxEmptyLabel>,
            Without<LightboxTitleLabel>,
            Without<LightboxMetaLabel>,
            Without<LightboxSnippetLabel>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if state.lightbox_copied_frames > 0 {
        state.lightbox_copied_frames -= 1;
        if state.lightbox_copied_frames == 0 {
            state.lightbox_dirty = true;
        }
    }

    let mut catalog_memo = TextureCatalogStampMemo::new();
    if state.texture_lightbox_open {
        if state.last_assets_revision != project.assets_revision
            || state.last_blend_space != project.blend_space
        {
            state.last_assets_revision = project.assets_revision;
            state.last_blend_space = project.blend_space;
            state.catalog = None;
            state.image_cache.clear();
            state.lightbox_dirty = true;
        }
        state.check_lightbox_freshness_with_memo(&project, &mut catalog_memo);
    }

    if !state.lightbox_dirty {
        return;
    }
    state.lightbox_dirty = false;
    redraw.write(RequestRedraw);

    if let Ok(mut modal_node) = q_modal.single_mut() {
        modal_node.display = if state.texture_lightbox_open {
            Display::Flex
        } else {
            Display::None
        };
    }
    if !state.texture_lightbox_open {
        return;
    }

    if let Some(tex_id) = state.selected_texture.clone() {
        let backdrop = state.backdrop;
        state.texture_snippet = format_texture_hks_snippet(&tex_id);
        let catalog_res = state
            .ensure_catalog(&project.root, &project.psd_overlay)
            .cloned();
        match catalog_res {
            Ok(catalog) => match catalog.resolve_texture(&tex_id) {
                Ok(spec) => {
                    state.texture_meta_path = spec.virtual_path.clone();
                    state.lightbox_dependency_stamps = collect_texture_preview_dependency_stamps(
                        &spec,
                        &project.root,
                        Some(&project.psd_overlay),
                    );
                    state.lightbox_catalog_stamp = None;
                    match render_texture_preview_image(
                        &spec,
                        backdrop,
                        &mut state.image_cache,
                        Some(&project.root),
                        Some(&project.psd_overlay),
                        project.assets_revision,
                        project.blend_space,
                    ) {
                        Ok((img, src_size)) => {
                            let out_size = img.size();
                            let handle = images.add(img);
                            if let Some(old) = state.texture_handle.replace(handle) {
                                images.remove(&old);
                            }
                            state.texture_size = out_size;
                            state.texture_source_size = src_size;
                            state.texture_error = None;
                        }
                        Err(err) => {
                            state.lightbox_catalog_stamp = Some(
                                catalog_memo.get(&project.root, Some(&project.psd_overlay)),
                            );
                            state.texture_error = Some(err);
                        }
                    }
                }
                Err(err) => {
                    state.lightbox_dependency_stamps.clear();
                    state.lightbox_catalog_stamp =
                        Some(catalog_memo.get(&project.root, Some(&project.psd_overlay)));
                    state.texture_error = Some(err);
                }
            },
            Err(err) => {
                state.lightbox_dependency_stamps.clear();
                state.lightbox_catalog_stamp =
                    Some(catalog_memo.get(&project.root, Some(&project.psd_overlay)));
                state.texture_error = Some(err);
            }
        }
    }

    if let Ok(mut title) = q_title.single_mut() {
        title.0 = format!(
            "Texture Preview — {}",
            state.selected_texture.as_deref().unwrap_or("")
        );
    }
    if let Ok(mut meta) = q_meta.single_mut() {
        meta.0 = if let Some(err) = state.texture_error.as_ref() {
            format!("Error: {err}")
        } else {
            format!(
                "{}×{} · {}",
                state.texture_source_size.x, state.texture_source_size.y, state.texture_meta_path
            )
        };
    }
    if let Ok(mut snippet) = q_snippet.single_mut() {
        snippet.0 = state.texture_snippet.clone();
    }
    if let Ok(mut copy_lbl) = q_copy.single_mut() {
        copy_lbl.0 = if state.lightbox_copied_frames > 0 {
            "Copied!".to_string()
        } else {
            "Copy HKS".to_string()
        };
    }
    if let Ok((mut img_node, mut img_style)) = q_img.single_mut() {
        if let Some(handle) = state.texture_handle.clone()
            && state.texture_size.x > 0
            && state.texture_size.y > 0
            && state.texture_error.is_none()
        {
            let (dw, dh) = compute_display_dimensions(
                state.texture_size,
                Vec2::new(LIGHTBOX_STAGE_W, LIGHTBOX_STAGE_H),
                true,
                1.0,
            );
            img_node.image = handle;
            img_style.display = Display::Flex;
            img_style.width = px(dw);
            img_style.height = px(dh);
        } else {
            img_style.display = Display::None;
        }
    }
    if let Ok((mut empty_txt, mut empty_style)) = q_empty.single_mut() {
        if let Some(err) = state.texture_error.as_ref() {
            empty_txt.0 = err.clone();
            empty_style.display = Display::Flex;
        } else if state.texture_handle.is_none() {
            empty_txt.0 = "No texture loaded.".to_string();
            empty_style.display = Display::Flex;
        } else {
            empty_style.display = Display::None;
        }
    }
}
