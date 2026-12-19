use super::*;
use super::observers::{
    on_close_new_modal_clicked, on_new_name_changed, on_browse_new_location_clicked,
    on_new_location_changed, on_new_custom_w_changed, on_new_custom_h_changed,
    on_modal_resolution_press, on_confirm_create_project_clicked,
};
use super::state::{
    HUB_ROW_BORDER, HUB_BLUE_ACCENT, HubNewProjectModal, HubNewNameInput, HubNewLocationInput,
    HubNewCustomCanvasRow, HubNewCustomWidthInput, HubNewCustomHeightInput, HubNewPreviewLabel,
    HubNewModalErrorLabel, ModalResolutionChip,
};

pub(super) fn new_project_modal_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
            display: Display::None,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
        }
        ZIndex(95)
        HubNewProjectModal
        BackgroundColor({Color::srgba(0.0, 0.0, 0.0, 0.62)})
        Pickable::default()
        Children [
            Node {
                width: px(548),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(22)),
                row_gap: px(14),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(10)),
            }
            BackgroundColor({colors::HUB_MODAL_BG})
            BorderColor::all(colors::HUB_MODAL_BORDER)
            Children [
                // Header
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                    }
                    Children [
                        @{icons::icon(Icon::FolderPlus, 16.0, HUB_BLUE_ACCENT)}
                        --
                        Text("New Hiraku Project")
                        LocalizedText("new_project.title")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(16.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 14.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Close (Esc)")
                    on(on_close_new_modal_clicked)
                ]
                --
                // Project Name input
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(5),
                }
                Children [
                    Text("Project Name")
                    LocalizedText("new_project.project_name")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    @FeathersTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(32),
                        align_items: AlignItems::Center,
                        padding: UiRect::horizontal(px(8)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        @FeathersTextInput
                        HubNewNameInput
                        InheritableFont {
                            font: fonts::REGULAR,
                            font_size: FontSize::Px(13.0),
                        }
                        on(on_new_name_changed)
                    ]
                ]
                --
                // Editable Location input + Browse button
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(5),
                }
                Children [
                    Text("Location")
                    LocalizedText("new_project.location")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                    }
                    Children [
                        @FeathersTextInputContainer
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_width: px(0),
                            height: px(32),
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(8)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            HubNewLocationInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: FontSize::Px(11.5),
                            }
                            on(on_new_location_changed)
                        ]
                        --
                        @FeathersButton {
                            @caption: bsn! {
                                Text("Browse...")
                                LocalizedText("settings.browse")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(12.0),
                                }
                                ~{PropagateOver::<TextFont>::default()}
                                ThemedText
                                Pickable::IGNORE
                            },
                            @variant: ButtonVariant::Normal,
                        }
                        on(on_browse_new_location_clicked)
                    ]
                ]
                --
                // Canvas Size presets (720p / 1080p / 2160p / Custom) + Custom W×H inputs
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(6),
                }
                Children [
                    Text("Canvas Size")
                    LocalizedText("new_project.canvas_size")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(6),
                        row_gap: px(6),
                    }
                    Children [
                        @modal_resolution_chip(CanvasSizePreset::P720, "720p (1280×720)", "new_project.preset_720p")
                        --
                        @modal_resolution_chip(CanvasSizePreset::P1080, "1080p (1920×1080)", "new_project.preset_1080p")
                        --
                        @modal_resolution_chip(CanvasSizePreset::P2160, "2160p (3840×2160)", "new_project.preset_2160p")
                        --
                        @modal_resolution_chip(CanvasSizePreset::Custom, "Custom", "new_project.preset_custom")
                    ]
                    --
                    Node {
                        width: percent(100),
                        display: Display::None,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                        margin: UiRect::top(px(4)),
                    }
                    HubNewCustomCanvasRow
                    Children [
                        Text("Width")
                        LocalizedText("new_project.width")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        @FeathersTextInputContainer
                        Node {
                            width: px(96),
                            height: px(28),
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            HubNewCustomWidthInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: FontSize::Px(12.0),
                            }
                            on(on_new_custom_w_changed)
                        ]
                        --
                        Text("×")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(12.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        Text("Height")
                        LocalizedText("new_project.height")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        @FeathersTextInputContainer
                        Node {
                            width: px(96),
                            height: px(28),
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            HubNewCustomHeightInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: FontSize::Px(12.0),
                            }
                            on(on_new_custom_h_changed)
                        ]
                    ]
                ]
                --
                // Directory layout preview box
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(10)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({colors::GRAPH_BG})
                BorderColor::all(HUB_ROW_BORDER)
                Children [
                    Text("")
                    HubNewPreviewLabel
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
                --
                // Error label (hidden unless non-empty)
                Node {
                    width: percent(100),
                    display: Display::None,
                }
                HubNewModalErrorLabel
                Children [
                    Text("")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::ERROR_RED})
                ]
                --
                // Action footer
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::FlexEnd,
                    column_gap: px(8),
                }
                Children [
                    @FeathersButton {
                        @caption: bsn! { @caption("Cancel") },
                        @variant: ButtonVariant::Normal,
                    }
                    on(on_close_new_modal_clicked)
                    --
                    @FeathersButton {
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::Plus, 13.5)}
                            --
                            Node { margin: UiRect::left(px(5)) }
                            @caption("Create project")
                        },
                        @variant: ButtonVariant::Primary,
                    }
                    on(on_confirm_create_project_clicked)
                ]
            ]
        ]
    }
}

fn modal_resolution_chip(
    preset: CanvasSizePreset,
    label: &'static str,
    i18n_key: &'static str,
) -> impl Scene {
    bsn! {
        Node {
            padding: UiRect::axes(px(10), px(5)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(5)),
        }
        ModalResolutionChip(preset)
        BackgroundColor({colors::GRAPH_PORT_BG})
        BorderColor::all(colors::PANEL_BORDER)
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_modal_resolution_press)
        Children [
            Text({label})
            LocalizedText(i18n_key)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::MONO),
                font_size: FontSize::Px(11.5),
            }
            TextColor({colors::TEXT_PRIMARY})
            Pickable::IGNORE
        ]
    }
}

pub(super) fn create_new_project_from_hub(
    hub: &mut HubState,
    open_writer: &mut MessageWriter<OpenProjectRequest>,
) {
    let name = hub.new_name.trim().to_string();
    let location = hub.new_location.clone();
    let canvas = match hub.new_canvas_preset.dimensions() {
        Some(dims) => dims,
        None => match validate_canvas_dimensions(&hub.new_custom_w, &hub.new_custom_h) {
            Ok(dims) => dims,
            Err(err) => {
                hub.set_error(err);
                return;
            }
        },
    };
    hub.new_canvas = canvas;
    match scaffold_new_project(&location, &name, canvas) {
        Ok(created_root) => {
            hub.new_modal_open = false;
            hub.status_message = None;
            hub.config.default_projects_dir = location;
            hub.config.register_project(&created_root);
            let _ = hub.config.save();
            hub.bump();
            open_writer.write(OpenProjectRequest {
                dir: created_root,
                initial_script: None,
            });
        }
        Err(err) => {
            hub.set_error(err);
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn seed_new_project_name_input(
    mut hub: ResMut<HubState>,
    mut focus: ResMut<InputFocus>,
    mut q_name: Query<
        (Entity, &mut EditableText),
        (
            With<HubNewNameInput>,
            Without<HubNewLocationInput>,
            Without<HubNewCustomWidthInput>,
            Without<HubNewCustomHeightInput>,
        ),
    >,
    mut q_loc: Query<
        &mut EditableText,
        (
            With<HubNewLocationInput>,
            Without<HubNewNameInput>,
            Without<HubNewCustomWidthInput>,
            Without<HubNewCustomHeightInput>,
        ),
    >,
    mut q_cw: Query<
        &mut EditableText,
        (
            With<HubNewCustomWidthInput>,
            Without<HubNewNameInput>,
            Without<HubNewLocationInput>,
            Without<HubNewCustomHeightInput>,
        ),
    >,
    mut q_ch: Query<
        &mut EditableText,
        (
            With<HubNewCustomHeightInput>,
            Without<HubNewNameInput>,
            Without<HubNewLocationInput>,
            Without<HubNewCustomWidthInput>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !hub.new_modal_open {
        return;
    }
    if hub.pending_name_seed
        && let Ok((entity, mut editable)) = q_name.single_mut()
    {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(hub.new_name.clone().into()));
        focus.set(entity, FocusCause::Navigated);
        hub.pending_name_seed = false;
        redraw.write(RequestRedraw);
    }
    if hub.pending_location_seed
        && let Ok(mut editable) = q_loc.single_mut()
    {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(
            hub.new_location.to_string_lossy().into_owned().into(),
        ));
        hub.pending_location_seed = false;
        redraw.write(RequestRedraw);
    }
    if hub.pending_custom_canvas_seed {
        let mut seeded = false;
        if let Ok(mut editable) = q_cw.single_mut() {
            editable.queue_edit(TextEdit::SelectAll);
            editable.queue_edit(TextEdit::Insert(hub.new_custom_w.clone().into()));
            seeded = true;
        }
        if let Ok(mut editable) = q_ch.single_mut() {
            editable.queue_edit(TextEdit::SelectAll);
            editable.queue_edit(TextEdit::Insert(hub.new_custom_h.clone().into()));
            seeded = true;
        }
        if seeded {
            hub.pending_custom_canvas_seed = false;
            redraw.write(RequestRedraw);
        }
    }
}

pub(super) fn next_available_project_name(parent_dir: &Path, base_name: &str) -> String {
    let base = base_name.trim();
    let base = if base.is_empty() {
        "My Visual Novel"
    } else {
        base
    };
    if !parent_dir.join(preview_slug(base)).exists() {
        return base.to_string();
    }
    for idx in 2..=999 {
        let candidate = format!("{base} {idx}");
        if !parent_dir.join(preview_slug(&candidate)).exists() {
            return candidate;
        }
    }
    base.to_string()
}

pub(super) fn preview_slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_whitespace() && !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "hiraku_project".to_string()
    } else {
        trimmed.to_string()
    }
}
