use super::*;

fn preset_icon(preset: NewCommandPreset) -> Icon {
    match preset {
        NewCommandPreset::Dialogue => Icon::MessageSquare,
        NewCommandPreset::ContinueDialogue => Icon::CornerDownRight,
        NewCommandPreset::Narration => Icon::Type,
        NewCommandPreset::Choice => Icon::GitBranch,
        NewCommandPreset::Comment => Icon::Hash,
        NewCommandPreset::Background => Icon::Image,
        NewCommandPreset::Cg => Icon::Star,
        NewCommandPreset::Character => Icon::User,
        NewCommandPreset::Picture => Icon::Layers,
        NewCommandPreset::TransformPicture => Icon::Maximize,
        NewCommandPreset::HidePicture | NewCommandPreset::HideCharacters => Icon::X,
        NewCommandPreset::TintPicture => Icon::Sparkles,
        NewCommandPreset::NoisePicture => Icon::Grid3x3,
        NewCommandPreset::ClipRect => Icon::Square,
        NewCommandPreset::CaptureComp => Icon::Copy,
        NewCommandPreset::RevealComp => Icon::Monitor,
        NewCommandPreset::Curtain => Icon::Square,
        NewCommandPreset::Shake | NewCommandPreset::StartShake => Icon::Repeat,
        NewCommandPreset::StopShake => Icon::X,
        NewCommandPreset::ClearPictures => Icon::Trash2,
        NewCommandPreset::Video => Icon::Film,
        NewCommandPreset::Movie => Icon::MonitorPlay,
        NewCommandPreset::StopMovie => Icon::X,
        NewCommandPreset::Camera => Icon::Crosshair,
        NewCommandPreset::StageOpen => Icon::Box,
        NewCommandPreset::PostProcess => Icon::Sparkles,
        NewCommandPreset::Audio | NewCommandPreset::Sfx => Icon::Music,
        NewCommandPreset::Voice => Icon::Mic,
        NewCommandPreset::StopAudio => Icon::X,
        NewCommandPreset::AudioVolume => Icon::SlidersHorizontal,
        NewCommandPreset::Wait => Icon::Clock,
        NewCommandPreset::Countdown => Icon::Hourglass,
        NewCommandPreset::Parallel => Icon::Layers,
        NewCommandPreset::Sequence => Icon::List,
        NewCommandPreset::AwaitTask => Icon::Hourglass,
        NewCommandPreset::ClickSkip => Icon::MousePointerClick,
        NewCommandPreset::WithInput => Icon::SlidersHorizontal,
        NewCommandPreset::Navigate => Icon::ArrowRight,
        NewCommandPreset::Call => Icon::CornerDownRight,
        NewCommandPreset::If => Icon::GitFork,
        NewCommandPreset::While => Icon::Repeat,
        NewCommandPreset::SceneTitles => Icon::FileText,
        NewCommandPreset::BindUi | NewCommandPreset::WithUiRole => Icon::LayoutPanelTop,
        NewCommandPreset::OpenUi | NewCommandPreset::MountUi => Icon::ExternalLink,
        NewCommandPreset::PrinterHide | NewCommandPreset::PrinterClear => Icon::LayoutPanelTop,
        NewCommandPreset::WaitForReveal => Icon::Hourglass,
        NewCommandPreset::Variable
        | NewCommandPreset::GlobalVariable
        | NewCommandPreset::Assign => Icon::SlidersHorizontal,
        NewCommandPreset::ProfileWrite => Icon::Save,
        NewCommandPreset::StorageSuspend => Icon::Package,
        NewCommandPreset::ActionCall => Icon::Sparkles,
        NewCommandPreset::RawCode => Icon::Code,
        NewCommandPreset::CastActor => Icon::User,
        NewCommandPreset::ModuleImport => Icon::Link2,
        NewCommandPreset::Function => Icon::Code,
    }
}

fn preset_accent(preset: NewCommandPreset) -> Color {
    match preset {
        NewCommandPreset::Call => colors::CALL_CYAN,
        _ => command_accent(preset.command_kind()),
    }
}

pub(super) fn on_command_picker_filter_changed(
    _: On<TextEditChange>,
    q_input: Query<&EditableText, With<CommandPickerFilterInput>>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(menu) = ctx_menu.open.as_mut() else {
        return;
    };
    if menu.pending_focus {
        return;
    }
    let Ok(editable) = q_input.single() else {
        return;
    };
    let val = editable.value().to_string();
    if menu.filter != val {
        menu.filter = val;
        menu.list_dirty = true;
        redraw.write(RequestRedraw);
    }
}

fn on_command_picker_category_press(
    mut press: On<PointerPress>,
    q_btns: Query<&CommandPickerCategoryBtn>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    if let Some(menu) = ctx_menu.open.as_mut() {
        menu.category = btn.category;
        menu.list_dirty = true;
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sync_command_picker_list_ui(
    mut commands: Commands,
    mut focus: ResMut<InputFocus>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut q_input: Query<(Entity, &mut EditableText), With<CommandPickerFilterInput>>,
    q_cat_bar: Query<Entity, With<CommandPickerCategoryBar>>,
    mut q_scroll: Query<&mut ScrollPosition, With<CommandPickerScrollArea>>,
    q_list: Query<Entity, With<CommandPickerListContainer>>,
) {
    let Some(menu) = ctx_menu.open.as_mut() else {
        return;
    };
    if menu.mode == CommandMenuMode::Actions {
        return;
    }

    if menu.pending_focus
        && let Ok((input_e, mut editable)) = q_input.single_mut()
    {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(menu.filter.clone().into()));
        focus.set(input_e, FocusCause::Navigated);
        menu.pending_focus = false;
    }

    if !menu.list_dirty {
        return;
    }
    let Ok(list_ent) = q_list.single() else {
        return;
    };
    menu.list_dirty = false;

    if let Ok(mut scroll) = q_scroll.single_mut() {
        scroll.y = 0.0;
    }

    // Rebuild category tab bar active highlight
    if let Ok(cat_bar_ent) = q_cat_bar.single() {
        commands.entity(cat_bar_ent).despawn_children();
        let tabs: Vec<(Option<CommandCategory>, &str)> = std::iter::once((None, "All"))
            .chain(CommandCategory::ALL.into_iter().map(|c| (Some(c), c.short_label())))
            .collect();
        for (cat_opt, lbl) in tabs {
            let active = menu.category == cat_opt;
            let pill = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.55) }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    CommandPickerCategoryBtn { category: {cat_opt} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_command_picker_category_press)
                    Children [
                        Text({lbl})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(cat_bar_ent).add_child(pill);
        }
    }

    // Rebuild filtered, categorized preset grid
    commands.entity(list_ent).despawn_children();
    let mode = menu.mode;
    let cmd_id = menu.cmd_id;
    let query = menu.filter.trim().to_ascii_lowercase();
    let active_cat = menu.category;

    let categories_to_show: Vec<CommandCategory> = if let Some(cat) = active_cat {
        if query.is_empty() {
            vec![cat]
        } else {
            CommandCategory::ALL.to_vec()
        }
    } else {
        CommandCategory::ALL.to_vec()
    };

    let mut total_matches = 0usize;
    for cat in categories_to_show {
        let presets: Vec<NewCommandPreset> = NewCommandPreset::ALL
            .into_iter()
            .filter(|p| {
                if active_cat.is_some() && query.is_empty() && p.category() != cat {
                    return false;
                }
                if p.category() != cat {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                p.label().to_ascii_lowercase().contains(&query)
                    || p.snippet().to_ascii_lowercase().contains(&query)
                    || cat.label().to_ascii_lowercase().contains(&query)
            })
            .collect();
        if presets.is_empty() {
            continue;
        }
        total_matches += presets.len();

        let header = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect {
                        left: px(4),
                        right: px(4),
                        top: px(3),
                        bottom: px(1),
                    },
                }
                Children [
                    Text({cat.label()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(list_ent).add_child(header);

        let grid = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(2),
                    row_gap: px(2),
                }
            })
            .id();
        for preset in presets {
            let glyph = preset_icon(preset);
            let col = preset_accent(preset);
            let label = preset.label();
            let action = match mode {
                CommandMenuMode::InsertInside => {
                    CommandContextMenuItem::InsertInsidePreset { cmd_id, preset }
                }
                CommandMenuMode::InsertAfter => {
                    CommandContextMenuItem::InsertAfterPreset { cmd_id, preset }
                }
                CommandMenuMode::Append => CommandContextMenuItem::AppendPreset { preset },
                CommandMenuMode::Actions => unreachable!(),
            };
            let cell = commands
                .spawn_scene(bsn! {
                    Node {
                        width: px(143),
                        height: px(24),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                        padding: UiRect::axes(px(6), px(2)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({Color::NONE})
                    action
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_command_ctx_menu_item_over)
                    on(on_command_ctx_menu_item_out)
                    on(on_command_ctx_menu_item_press)
                    Children [
                        @{icons::icon(glyph, 11.5, col)}
                        --
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(grid).add_child(cell);
        }
        commands.entity(list_ent).add_child(grid);
    }

    if total_matches == 0 {
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(10)),
                    justify_content: JustifyContent::Center,
                }
                Children [
                    Text("No matching commands")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(list_ent).add_child(empty);
    }
}

pub(super) fn handle_command_picker_scroll(
    hover_map: Res<HoverMap>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<CommandPickerScrollArea>,
    >,
    q_list: Query<&ComputedNode, (With<CommandPickerListContainer>, Without<CommandPickerScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((scroll_ent, scroll_comp, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == scroll_ent || parents.iter_ancestors(ent).any(|a| a == scroll_ent)
        })
    });
    if !hovered {
        return;
    }
    let vp_h = (scroll_comp.size().y * scroll_comp.inverse_scale_factor()).max(1.0);
    let content_h = q_list
        .single()
        .ok()
        .map(|c| c.size().y * c.inverse_scale_factor())
        .unwrap_or(0.0);
    let max_scroll = (content_h - vp_h).max(0.0);
    let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
    if (next_y - scroll_pos.y).abs() > 0.01 {
        scroll_pos.y = next_y;
        redraw.write(RequestRedraw);
    }
}
