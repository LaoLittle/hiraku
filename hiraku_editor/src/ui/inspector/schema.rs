use std::collections::HashMap;

use hiraku_engine::authoring::AssetHint;

use crate::icons::{self, Icon};
use crate::model::command_list::semantic::SemanticStatement;
use crate::model::{
    AudioStopAction, CommandFields, CommandItem, DialogueMode, DurationUnit, EditorProject,
    parse_duration_expr, script_handles_for_type,
};
use crate::theme::command_accent;
use crate::ui::widgets::{
    BoolToggleStyle, InlineNoticeSpec, NoticeSeverity, PickerKind, PropertyControl, PropertyForm,
    PropertyRow, PropertySection, PropertyState, QuickPickItem, SegmentOption, ValidationState,
};

use super::fluent::build_fluent_call_sections;
use super::operations::{
    build_async_block_sections, build_await_task_sections, build_operation_sections,
    build_scoped_block_sections,
};
use super::persistence::{build_assignment_sections, build_variable_sections};
use super::state::{InspectorField, InspectorHeaderMeta, InspectorState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RgbaChannelSpec {
    pub(super) start_arg: usize,
    pub(super) has_alpha: bool,
    pub(super) is_byte_range: bool,
}

pub(super) const RGBA_CHANNEL_MASK_R: u8 = 0b0001;
pub(super) const RGBA_CHANNEL_MASK_G: u8 = 0b0010;
pub(super) const RGBA_CHANNEL_MASK_B: u8 = 0b0100;
pub(super) const RGBA_CHANNEL_MASK_A: u8 = 0b1000;
pub(super) const RGBA_CHANNEL_MASK_RGB: u8 =
    RGBA_CHANNEL_MASK_R | RGBA_CHANNEL_MASK_G | RGBA_CHANNEL_MASK_B;
pub(super) const RGBA_CHANNEL_MASK_RGBA: u8 = RGBA_CHANNEL_MASK_RGB | RGBA_CHANNEL_MASK_A;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum RgbaChannelKind {
    /// Editable numeric literal (`Int` or unitless finite `Float`, optionally unary-negated)
    /// parsed via `hiraku_script`'s HKS expression parser.
    Literal {
        value: f64,
        is_float_syntax: bool,
    },
    /// Runtime HKS expression (`fadeAlpha`, `calculateAlpha()`, `a * 0.5`, `theme.alpha`, etc.)
    /// that must remain strictly write-protected across color wheel, hex, and QuickPick edits.
    Expression(String),
    /// Empty / omitted trailing channel slot.
    Missing,
    /// Unparseable fragment (write-protected from preset clobbering).
    Invalid(String),
}

/// Classifies a single RGBA channel argument using `hiraku_script`'s HKS expression parser
/// rather than naive `f32::from_str` (which would misclassify identifiers like `inf` or `NaN`
/// as literals and provides no AST distinction between literals and runtime expressions).
pub(super) fn classify_rgba_channel_arg(raw: &str) -> RgbaChannelKind {
    use hiraku_script::ast::{ExprKind, NumberUnit, Stmt};

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return RgbaChannelKind::Missing;
    }
    let probe = format!("__hiraku_rgba_probe({trimmed})\n");
    let Ok(program) = hiraku_script::parse_program(&probe) else {
        return RgbaChannelKind::Invalid(trimmed.to_string());
    };
    if program.statements.len() != 1 {
        return RgbaChannelKind::Invalid(trimmed.to_string());
    }
    let Stmt::Expr(call_expr) = &program.statements[0] else {
        return RgbaChannelKind::Invalid(trimmed.to_string());
    };
    let ExprKind::Call {
        arguments,
        trailing_block: None,
        ..
    } = &call_expr.kind
    else {
        return RgbaChannelKind::Invalid(trimmed.to_string());
    };
    if arguments.len() != 1 {
        return RgbaChannelKind::Invalid(trimmed.to_string());
    }

    match &arguments[0].value.kind {
        ExprKind::Integer(n) => RgbaChannelKind::Literal {
            value: *n as f64,
            is_float_syntax: false,
        },
        ExprKind::Number {
            value,
            unit: NumberUnit::Scalar,
        } if value.is_finite() => RgbaChannelKind::Literal {
            value: *value,
            is_float_syntax: true,
        },
        ExprKind::UnaryMinus(inner) => match &inner.kind {
            ExprKind::Integer(n) => RgbaChannelKind::Literal {
                value: -(*n as f64),
                is_float_syntax: false,
            },
            ExprKind::Number {
                value,
                unit: NumberUnit::Scalar,
            } if value.is_finite() => RgbaChannelKind::Literal {
                value: -(*value),
                is_float_syntax: true,
            },
            _ => RgbaChannelKind::Expression(trimmed.to_string()),
        },
        _ => RgbaChannelKind::Expression(trimmed.to_string()),
    }
}

/// Computes the writable channel bitmask (`0b0001` R, `0b0010` G, `0b0100` B, `0b1000` A)
/// for `spec` against `args`. Any channel driven by a runtime HKS expression (`fadeAlpha`,
/// `calculateAlpha()`, `a * 0.5`, etc.) has its bit cleared (`0`) and is write-protected.
pub(super) fn rgba_writable_channel_mask(spec: RgbaChannelSpec, args: &[String]) -> u8 {
    let count = if spec.has_alpha { 4 } else { 3 };
    let mut mask = 0u8;
    for i in 0..count {
        let raw = args
            .get(spec.start_arg + i)
            .map(String::as_str)
            .unwrap_or("");
        if matches!(
            classify_rgba_channel_arg(raw),
            RgbaChannelKind::Literal { .. } | RgbaChannelKind::Missing
        ) {
            mask |= 1u8 << i;
        }
    }
    mask
}

/// Resolves a schema-driven RGBA/RGB composite projection (`ArgProjection::Composite` +
/// `ValueDomain::Color`) from `universal_schema_bundle` and harvested project schemas — zero
/// hardcoded method-name string matching (Astra §4.6, §7.3).
#[cfg(test)]
pub(super) fn rgba_channel_spec(
    callee_or_method: &str,
    args: &[String],
) -> Option<RgbaChannelSpec> {
    super::universal_bridge::schema_color_composite_spec(None, None, callee_or_method, args)
}

pub(super) fn rgba_channel_spec_with_context(
    project: Option<&EditorProject>,
    receiver_type: Option<&str>,
    callee_or_method: &str,
    args: &[String],
) -> Option<RgbaChannelSpec> {
    super::universal_bridge::schema_color_composite_spec(
        project,
        receiver_type,
        callee_or_method,
        args,
    )
}

pub(super) fn parse_rgba_preview_with_mask(
    spec: RgbaChannelSpec,
    args: &[String],
) -> ([f32; 4], String, u8) {
    let parse_ch = |idx: usize, default_val: f32| -> f32 {
        let Some(raw) = args.get(idx).map(String::as_str) else {
            return default_val;
        };
        let RgbaChannelKind::Literal { value, .. } = classify_rgba_channel_arg(raw) else {
            return default_val;
        };
        let v = value as f32;
        if spec.is_byte_range {
            (v / 255.0).clamp(0.0, 1.0)
        } else {
            v.clamp(0.0, 1.0)
        }
    };
    let r = parse_ch(spec.start_arg, 1.0);
    let g = parse_ch(spec.start_arg + 1, 1.0);
    let b = parse_ch(spec.start_arg + 2, 1.0);
    let a = if spec.has_alpha {
        parse_ch(spec.start_arg + 3, 1.0)
    } else {
        1.0
    };
    let rb = (r * 255.0).round() as u8;
    let gb = (g * 255.0).round() as u8;
    let bb = (b * 255.0).round() as u8;
    let hex = if spec.has_alpha {
        let ab = (a * 255.0).round() as u8;
        format!("#{rb:02X}{gb:02X}{bb:02X}{ab:02X}")
    } else {
        format!("#{rb:02X}{gb:02X}{bb:02X}")
    };
    let mask = rgba_writable_channel_mask(spec, args);
    ([r, g, b, a], hex, mask)
}

#[cfg(test)]
pub(super) fn parse_rgba_preview(spec: RgbaChannelSpec, args: &[String]) -> ([f32; 4], String) {
    let (rgba, hex, _mask) = parse_rgba_preview_with_mask(spec, args);
    (rgba, hex)
}

pub(super) fn format_rgba_channel(val: f32, is_byte_range: bool) -> String {
    if is_byte_range {
        ((val * 255.0).round() as i32).clamp(0, 255).to_string()
    } else {
        let clamped = val.clamp(0.0, 1.0);
        let s = format!("{clamped:.3}");
        let trimmed = s.trim_end_matches('0');
        if trimmed.ends_with('.') {
            format!("{trimmed}0")
        } else {
            trimmed.to_string()
        }
    }
}

fn seg(id: &str, label: &str) -> SegmentOption {
    SegmentOption {
        id: id.to_string(),
        label: label.to_string(),
        ..Default::default()
    }
}

fn row(
    key: InspectorField,
    label: impl Into<String>,
    control: PropertyControl,
) -> PropertyRow<InspectorField> {
    PropertyRow {
        key,
        label: label.into(),
        control,
        state: PropertyState::default(),
        quick_picks: Vec::new(),
        notice: None,
    }
}

fn quick_strings(candidates: &[String], _current: &str) -> Vec<QuickPickItem> {
    candidates
        .iter()
        .take(6)
        .map(|s| QuickPickItem {
            label: s.rsplit('/').next().unwrap_or(s).to_string(),
            value: s.clone(),
            badge: None,
        })
        .collect()
}

fn dialogue_mode_id(mode: DialogueMode) -> &'static str {
    match mode {
        DialogueMode::Speak => "speak",
        DialogueMode::Continue => "continue",
        DialogueMode::Narrate => "narrate",
        DialogueMode::ActorSpeak => "actorSpeak",
        DialogueMode::SayWithReading => "sayReading",
        DialogueMode::SayLineWithReading => "sayLineReading",
        DialogueMode::PresentWithReading => "presentReading",
    }
}

pub(super) fn parse_dialogue_mode_id(id: &str) -> Option<DialogueMode> {
    Some(match id {
        "speak" => DialogueMode::Speak,
        "continue" => DialogueMode::Continue,
        "narrate" => DialogueMode::Narrate,
        "actorSpeak" => DialogueMode::ActorSpeak,
        "sayReading" => DialogueMode::SayWithReading,
        "sayLineReading" => DialogueMode::SayLineWithReading,
        "presentReading" => DialogueMode::PresentWithReading,
        _ => return None,
    })
}

fn audio_stop_action_id(action: AudioStopAction) -> &'static str {
    match action {
        AudioStopAction::StopBgm => "stopBgm",
        AudioStopAction::StopNamed => "stopNamed",
        AudioStopAction::StopVoice => "stopVoice",
        AudioStopAction::PauseVoice => "pauseVoice",
        AudioStopAction::ResumeVoice => "resumeVoice",
    }
}

pub(super) fn parse_audio_stop_action_id(id: &str) -> Option<AudioStopAction> {
    Some(match id {
        "stopBgm" => AudioStopAction::StopBgm,
        "stopNamed" => AudioStopAction::StopNamed,
        "stopVoice" => AudioStopAction::StopVoice,
        "pauseVoice" => AudioStopAction::PauseVoice,
        "resumeVoice" => AudioStopAction::ResumeVoice,
        _ => return None,
    })
}

fn duration_or_text_control(raw: &str, placeholder: &str) -> PropertyControl {
    if raw.trim().is_empty() {
        PropertyControl::Text {
            value: String::new(),
            mono: true,
            placeholder: placeholder.into(),
            autocomplete: None,
        }
    } else if let Some((mag, unit)) = parse_duration_expr(raw) {
        PropertyControl::DurationField {
            magnitude: mag,
            unit,
        }
    } else {
        PropertyControl::Text {
            value: raw.to_string(),
            mono: true,
            placeholder: placeholder.into(),
            autocomplete: None,
        }
    }
}

fn apply_invalid_draft_overrides(
    form: &mut PropertyForm<InspectorField>,
    invalid_drafts: &HashMap<InspectorField, (String, ValidationState)>,
) {
    if invalid_drafts.is_empty() {
        return;
    }
    for section in &mut form.sections {
        for r in &mut section.rows {
            let Some((draft_text, validation)) = invalid_drafts.get(&r.key) else {
                continue;
            };
            r.state.validation = validation.clone();
            match &mut r.control {
                PropertyControl::Text { value, .. }
                | PropertyControl::MultilineText { value, .. } => {
                    value.clone_from(draft_text);
                }
                PropertyControl::Number { raw_text, .. } => {
                    raw_text.clone_from(draft_text);
                }
                PropertyControl::DurationField { magnitude, .. } => {
                    magnitude.clone_from(draft_text);
                }
                PropertyControl::ExprOrLiteral { raw_expr, .. } => {
                    raw_expr.clone_from(draft_text);
                }
                _ => {}
            }
        }
    }
}

pub(super) fn build_command_inspector_schema(
    item: &CommandItem,
    draft: &CommandFields,
    semantic: Option<&SemanticStatement>,
    state: &InspectorState,
    project: &EditorProject,
) -> (InspectorHeaderMeta, PropertyForm<InspectorField>) {
    let default_header = InspectorHeaderMeta {
        title: item.kind.label().to_string(),
        subtitle: None,
        badge: None,
        icon: icons::command_icon(item.kind),
        accent: command_accent(item.kind),
    };

    let (header, sections) = match draft {
        CommandFields::Comment { text } => (
            default_header,
            vec![PropertySection {
                id: "comment",
                title: None,
                collapsible: None,
                rows: vec![row(
                    InspectorField::CommentText,
                    "Comment",
                    PropertyControl::Text {
                        value: text.clone(),
                        mono: false,
                        placeholder: "Authoring note...".into(),
                        autocomplete: None,
                    },
                )],
            }],
        ),
        CommandFields::Dialogue {
            mode,
            speaker,
            speaker_is_ident,
            text,
            reading,
            language,
            reading_summary,
        } => {
            let mut rows = vec![row(
                InspectorField::DialogueMode,
                "Mode",
                PropertyControl::SegmentedEnum {
                    selected: dialogue_mode_id(*mode).into(),
                    options: DialogueMode::ALL
                        .into_iter()
                        .map(|m| seg(dialogue_mode_id(m), m.label()))
                        .collect(),
                },
            )];
            if mode.uses_speaker() {
                if mode.is_actor_chain() {
                    let mut r = row(
                        InspectorField::DialogueSpeaker,
                        "Actor Chain",
                        PropertyControl::Text {
                            value: speaker.clone(),
                            mono: true,
                            placeholder: "actor.pose(\"smile\")".into(),
                            autocomplete: None,
                        },
                    );
                    if let Some(doc) = project.active_doc() {
                        let actors =
                            script_handles_for_type(&doc.source, "Actor", Some(item.line));
                        r.quick_picks = quick_strings(&actors, speaker.trim());
                    }
                    rows.push(r);
                } else {
                    rows.push(row(
                        InspectorField::DialogueSpeaker,
                        "Speaker",
                        PropertyControl::Text {
                            value: speaker.clone(),
                            mono: *speaker_is_ident,
                            placeholder: "Speaker name...".into(),
                            autocomplete: None,
                        },
                    ));
                    rows.push(row(
                        InspectorField::DialogueSpeakerKind,
                        "Speaker Kind",
                        PropertyControl::SegmentedEnum {
                            selected: if *speaker_is_ident { "ident" } else { "string" }.into(),
                            options: vec![
                                seg("string", "String"),
                                seg("ident", "Actor Ident"),
                            ],
                        },
                    ));
                    if !project.assets.engine_catalog.characters.is_empty() {
                        rows.push(row(
                            InspectorField::DialogueSpeakerPicker,
                            "Cast",
                            PropertyControl::Picker {
                                current: speaker.clone(),
                                placeholder: "Pick character...".into(),
                                kind: PickerKind::Asset(AssetHint::Character),
                            },
                        ));
                    }
                }
            }
            rows.push(row(
                InspectorField::DialogueText,
                "Dialogue",
                PropertyControl::MultilineText {
                    value: text.clone(),
                    max_visible_lines: 3,
                    placeholder: "Spoken line...".into(),
                },
            ));
            if mode.has_reading() {
                rows.push(row(
                    InspectorField::DialogueReading,
                    "Reading",
                    PropertyControl::Text {
                        value: reading.clone(),
                        mono: false,
                        placeholder: "Phonetic reading...".into(),
                        autocomplete: None,
                    },
                ));
                let mut lang_row = row(
                    InspectorField::DialogueLanguage,
                    "Locale",
                    PropertyControl::Text {
                        value: language.clone(),
                        mono: true,
                        placeholder: "ja".into(),
                        autocomplete: None,
                    },
                );
                lang_row.quick_picks = ["ja", "zh", "en"]
                    .into_iter()
                    .map(|l| QuickPickItem {
                        label: l.into(),
                        value: l.into(),
                        badge: None,
                    })
                    .collect();
                rows.push(lang_row);
                rows.push(row(
                    InspectorField::DialogueSummary,
                    "Summary",
                    PropertyControl::Text {
                        value: reading_summary.clone(),
                        mono: false,
                        placeholder: "Optional summary...".into(),
                        autocomplete: None,
                    },
                ));
            }
            (
                default_header,
                vec![PropertySection {
                    id: "dialogue",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        CommandFields::Background {
            asset,
            transition,
            duration,
            frame,
            extra_chain,
            awaited,
        } => {
            let mut asset_row = row(
                InspectorField::BackgroundAsset,
                "Asset ID",
                PropertyControl::Text {
                    value: asset.clone(),
                    mono: true,
                    placeholder: "bg/room".into(),
                    autocomplete: None,
                },
            );
            if !asset.trim().is_empty()
                && (!project.assets.engine_catalog.textures.is_empty()
                    || project.assets.engine_catalog.warnings.is_empty())
                && !project.assets.has_texture_id(asset.trim())
            {
                asset_row.notice = Some(InlineNoticeSpec {
                    severity: NoticeSeverity::Warning,
                    title: None,
                    message: format!("Texture `{}` is not defined in this project.", asset.trim()),
                });
            }
            let tex_query = if project.assets.has_texture_id(asset.trim()) {
                ""
            } else {
                asset.trim()
            };
            let tex_ids: Vec<String> = project
                .assets
                .matching_texture_ids(tex_query, 6)
                .into_iter()
                .map(str::to_string)
                .collect();
            asset_row.quick_picks = quick_strings(&tex_ids, asset);

            let current_frame_mode = if frame.trim().is_empty() {
                "fit"
            } else if frame.trim() == "50, 50, 1.125, 0, 1" {
                "cover"
            } else {
                "custom"
            };
            let mut framing_opts = vec![
                seg("fit", "Fit (Full)"),
                seg("cover", "Cover (16:9)"),
            ];
            if current_frame_mode == "custom" {
                framing_opts.push(seg("custom", "Custom"));
            }

            let mut await_row = row(
                InspectorField::BackgroundAwait,
                "Await (.await())",
                PropertyControl::BoolToggle {
                    checked: *awaited,
                    style: BoolToggleStyle::PillSwitch,
                },
            );
            if !extra_chain.trim().is_empty() {
                await_row.notice = Some(InlineNoticeSpec {
                    severity: NoticeSeverity::Info,
                    title: None,
                    message: format!("Preserved modifiers: {}", extra_chain.trim()),
                });
            }

            let rows = vec![
                asset_row,
                row(
                    InspectorField::BackgroundAssetPicker,
                    "Browse Textures",
                    PropertyControl::Picker {
                        current: asset.clone(),
                        placeholder: "Pick background texture...".into(),
                        kind: PickerKind::Asset(AssetHint::Texture),
                    },
                ),
                row(
                    InspectorField::BackgroundFraming,
                    "Framing",
                    PropertyControl::SegmentedEnum {
                        selected: current_frame_mode.into(),
                        options: framing_opts,
                    },
                ),
                row(
                    InspectorField::BackgroundFrame,
                    "Frame",
                    PropertyControl::Text {
                        value: frame.clone(),
                        mono: true,
                        placeholder: "Default fit".into(),
                        autocomplete: None,
                    },
                ),
                row(
                    InspectorField::BackgroundTransition,
                    "Transition",
                    PropertyControl::Text {
                        value: transition.clone(),
                        mono: true,
                        placeholder: ".fade".into(),
                        autocomplete: None,
                    },
                ),
                row(
                    InspectorField::BackgroundTransitionPicker,
                    "Transition Enum",
                    PropertyControl::Picker {
                        current: transition.clone(),
                        placeholder: "Pick PictureTransition...".into(),
                        kind: PickerKind::EnumVariants {
                            enum_names: vec!["PictureTransition".into()],
                        },
                    },
                ),
                row(
                    InspectorField::BackgroundDuration,
                    "Duration",
                    duration_or_text_control(duration, "Default"),
                ),
                await_row,
            ];
            (
                default_header,
                vec![PropertySection {
                    id: "background",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        CommandFields::Character {
            name,
            pose,
            slot,
            visibility,
            duration,
            awaited,
        } => {
            let char_query = if project.assets.has_character_id(name.trim()) {
                ""
            } else {
                name.trim()
            };
            let char_ids: Vec<String> = project
                .assets
                .matching_character_ids(char_query, 6)
                .into_iter()
                .map(str::to_string)
                .collect();
            let mut name_row = row(
                InspectorField::CharacterName,
                "Character",
                PropertyControl::Text {
                    value: name.clone(),
                    mono: true,
                    placeholder: "Hero".into(),
                    autocomplete: None,
                },
            );
            name_row.quick_picks = quick_strings(&char_ids, name);

            let vis_sel = match visibility.as_str() {
                "show" => "show",
                "hide" => "hide",
                _ => "keep",
            };
            let mut pos_row = row(
                InspectorField::CharacterPosition,
                "Position",
                PropertyControl::Text {
                    value: slot.clone(),
                    mono: true,
                    placeholder: ".center".into(),
                    autocomplete: None,
                },
            );
            if is_static_compact_position_draft(slot) {
                pos_row.quick_picks = [".left", ".center", ".right"]
                    .into_iter()
                    .map(|p| QuickPickItem {
                        label: p.into(),
                        value: p.into(),
                        badge: None,
                    })
                    .collect();
            }

            let mut rows = vec![
                name_row,
                row(
                    InspectorField::CharacterVisibility,
                    "Visibility",
                    PropertyControl::SegmentedEnum {
                        selected: vis_sel.into(),
                        options: vec![
                            seg("keep", "Keep"),
                            seg("show", "Show"),
                            seg("hide", "Hide"),
                        ],
                    },
                ),
                row(
                    InspectorField::CharacterPose,
                    "Pose",
                    PropertyControl::Text {
                        value: pose.clone(),
                        mono: true,
                        placeholder: "neutral".into(),
                        autocomplete: None,
                    },
                ),
                pos_row,
                row(
                    InspectorField::CharacterDuration,
                    "Duration",
                    duration_or_text_control(duration, "Default"),
                ),
                row(
                    InspectorField::CharacterAwait,
                    "Await (.await())",
                    PropertyControl::BoolToggle {
                        checked: *awaited,
                        style: BoolToggleStyle::PillSwitch,
                    },
                ),
            ];
            if !project.assets.engine_catalog.characters.is_empty() {
                rows.insert(
                    1,
                    row(
                        InspectorField::CharacterNamePicker,
                        "Browse Cast",
                        PropertyControl::Picker {
                            current: name.clone(),
                            placeholder: "Pick character...".into(),
                            kind: PickerKind::Asset(AssetHint::Character),
                        },
                    ),
                );
            }
            (
                default_header,
                vec![PropertySection {
                    id: "character",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        CommandFields::Audio {
            kind,
            track,
            channel,
            volume,
            duration,
            looped,
            awaited,
        } => {
            let mut track_row = row(
                InspectorField::AudioTrack,
                "Track ID",
                PropertyControl::Text {
                    value: track.clone(),
                    mono: true,
                    placeholder: "theme".into(),
                    autocomplete: None,
                },
            );
            if !track.trim().is_empty()
                && (!project.assets.engine_catalog.music.is_empty()
                    || !project.assets.engine_catalog.sfx.is_empty()
                    || !project.assets.engine_catalog.voices.is_empty()
                    || !project.assets.engine_catalog.warnings.is_empty())
                && !project.assets.has_audio_id(kind.trim(), track.trim())
            {
                track_row.notice = Some(InlineNoticeSpec {
                    severity: NoticeSeverity::Warning,
                    title: None,
                    message: format!(
                        "{} `{}` is not defined in this project.",
                        kind.trim(),
                        track.trim()
                    ),
                });
            }
            let audio_query = if project.assets.has_audio_id(kind.trim(), track.trim()) {
                ""
            } else {
                track.trim()
            };
            let audio_ids: Vec<String> = match kind.trim() {
                "sfx" => project.assets.matching_sfx_ids(audio_query, 6),
                "voice" => project.assets.matching_voice_ids(audio_query, 6),
                _ => project.assets.matching_music_ids(audio_query, 6),
            }
            .into_iter()
            .map(str::to_string)
            .collect();
            track_row.quick_picks = quick_strings(&audio_ids, track);

            let hint = match kind.trim() {
                "sfx" => AssetHint::Sfx,
                "voice" => AssetHint::Voice,
                _ => AssetHint::Music,
            };

            let mut rows = vec![
                row(
                    InspectorField::AudioKind,
                    "Audio Channel",
                    PropertyControl::SegmentedEnum {
                        selected: kind.clone(),
                        options: vec![
                            seg("bgm", "BGM"),
                            seg("sfx", "SFX"),
                            seg("voice", "Voice"),
                        ],
                    },
                ),
                track_row,
                row(
                    InspectorField::AudioTrackPicker,
                    "Browse Audio",
                    PropertyControl::Picker {
                        current: track.clone(),
                        placeholder: "Pick audio track...".into(),
                        kind: PickerKind::Asset(hint),
                    },
                ),
                row(
                    InspectorField::AudioChannel,
                    "Bus / Slot",
                    PropertyControl::Text {
                        value: channel.clone(),
                        mono: true,
                        placeholder: "Default".into(),
                        autocomplete: None,
                    },
                ),
                row(
                    InspectorField::AudioVolume,
                    "Volume",
                    if !volume.trim().is_empty() && volume.trim().parse::<f64>().is_ok() {
                        PropertyControl::Number {
                            raw_text: volume.clone(),
                            allow_float: true,
                            min: Some(0.0),
                            max: Some(2.0),
                            step: Some(0.05),
                        }
                    } else {
                        PropertyControl::Text {
                            value: volume.clone(),
                            mono: true,
                            placeholder: "1.0".into(),
                            autocomplete: None,
                        }
                    },
                ),
            ];
            if kind != "voice" {
                rows.push(row(
                    InspectorField::AudioDuration,
                    "Fade Time",
                    duration_or_text_control(duration, "0s"),
                ));
                let loop_sel = match looped {
                    None => "default",
                    Some(true) => "true",
                    Some(false) => "false",
                };
                rows.push(row(
                    InspectorField::AudioLooped,
                    "Looped",
                    PropertyControl::SegmentedEnum {
                        selected: loop_sel.into(),
                        options: vec![
                            seg("default", "Default"),
                            seg("true", "Loop On"),
                            seg("false", "Loop Off"),
                        ],
                    },
                ));
            }
            rows.push(row(
                InspectorField::AudioAwait,
                "Await (.await())",
                PropertyControl::BoolToggle {
                    checked: *awaited,
                    style: BoolToggleStyle::PillSwitch,
                },
            ));
            (
                default_header,
                vec![PropertySection {
                    id: "audio",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        CommandFields::AudioStop {
            action,
            channel,
            duration,
            awaited,
        } => {
            let mut rows = vec![row(
                InspectorField::AudioStopAction,
                "Action",
                PropertyControl::SegmentedEnum {
                    selected: audio_stop_action_id(*action).into(),
                    options: AudioStopAction::ALL
                        .into_iter()
                        .map(|a| seg(audio_stop_action_id(a), a.label()))
                        .collect(),
                },
            )];
            if action.uses_channel() {
                rows.push(row(
                    InspectorField::AudioStopChannel,
                    "Channel",
                    PropertyControl::Text {
                        value: channel.clone(),
                        mono: true,
                        placeholder: "se1".into(),
                        autocomplete: None,
                    },
                ));
            }
            if action.supports_fade_and_await() {
                rows.push(row(
                    InspectorField::AudioStopDuration,
                    "Fade Time",
                    duration_or_text_control(duration, "0s"),
                ));
                rows.push(row(
                    InspectorField::AudioStopAwait,
                    "Await (.await())",
                    PropertyControl::BoolToggle {
                        checked: *awaited,
                        style: BoolToggleStyle::PillSwitch,
                    },
                ));
            }
            (
                default_header,
                vec![PropertySection {
                    id: "audio_stop",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        CommandFields::Choice {
            prompt,
            prompt_is_expr,
            prompt_span,
            has_dynamic_prompt_branch,
        } => {
            let mut prompt_row = row(
                InspectorField::ChoicePrompt,
                if *prompt_is_expr {
                    "Prompt (Expr)"
                } else {
                    "Prompt"
                },
                PropertyControl::Text {
                    value: prompt.clone(),
                    mono: *prompt_is_expr,
                    placeholder: if *has_dynamic_prompt_branch && prompt_span.is_none() {
                        "Conditional prompt in branch (edit inside branch)".into()
                    } else {
                        "Optional choice prompt...".into()
                    },
                    autocomplete: None,
                },
            );
            if *has_dynamic_prompt_branch && prompt_span.is_none() {
                prompt_row.state.read_only = true;
            }
            (
                default_header,
                vec![PropertySection {
                    id: "choice",
                    title: None,
                    collapsible: None,
                    rows: vec![prompt_row],
                }],
            )
        }
        CommandFields::ChoiceOption {
            label,
            enable,
            params,
        } => {
            let param_req = project.detect_choice_param_requirement();
            let param_label = param_req
                .as_ref()
                .map(|r| format!("{} ({})", r.name, r.type_name))
                .unwrap_or_else(|| "UI Params".to_string());
            let mut params_row = row(
                InspectorField::ChoiceOptionParams,
                param_label,
                PropertyControl::Text {
                    value: params.clone(),
                    mono: true,
                    placeholder: "Optional .params(...)".into(),
                    autocomplete: None,
                },
            );
            if let Some(req) = &param_req {
                params_row.notice = Some(if params.trim().is_empty() {
                    InlineNoticeSpec {
                        severity: NoticeSeverity::Warning,
                        title: None,
                        message: format!(
                            "Missing `.params(...)` — `{}` requires `{}: {}`.",
                            req.ui_path, req.name, req.type_name
                        ),
                    }
                } else {
                    InlineNoticeSpec {
                        severity: NoticeSeverity::Info,
                        title: None,
                        message: format!(
                            "Choice UI `{}` expects `{}: {}`.",
                            req.ui_path, req.name, req.type_name
                        ),
                    }
                });
                if req.type_name == "Bool" {
                    params_row.quick_picks = [("", "Unset"), ("true", "True"), ("false", "False")]
                        .into_iter()
                        .map(|(v, l)| QuickPickItem {
                            label: l.into(),
                            value: v.into(),
                            badge: None,
                        })
                        .collect();
                }
            }
            let rows = vec![
                row(
                    InspectorField::ChoiceOptionLabel,
                    "Summary",
                    PropertyControl::Text {
                        value: label.clone(),
                        mono: false,
                        placeholder: "Option label...".into(),
                        autocomplete: None,
                    },
                ),
                row(
                    InspectorField::ChoiceOptionEnable,
                    "Enable When",
                    PropertyControl::Text {
                        value: enable.clone(),
                        mono: true,
                        placeholder: "Always enabled".into(),
                        autocomplete: None,
                    },
                ),
                params_row,
            ];
            (
                default_header,
                vec![PropertySection {
                    id: "choice_option",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        CommandFields::If { .. } | CommandFields::While { .. } | CommandFields::Else => {
            (default_header, Vec::new())
        }
        CommandFields::Wait {
            duration,
            unscaled,
            interruptible,
            awaited,
        } => {
            let dur_ctrl = if let Some((mag, unit)) = parse_duration_expr(duration) {
                PropertyControl::DurationField {
                    magnitude: mag,
                    unit,
                }
            } else if duration.trim().is_empty() {
                PropertyControl::DurationField {
                    magnitude: "0.5".into(),
                    unit: DurationUnit::Sec,
                }
            } else {
                PropertyControl::Text {
                    value: duration.clone(),
                    mono: true,
                    placeholder: "0.5s".into(),
                    autocomplete: None,
                }
            };
            let rows = vec![
                row(InspectorField::WaitDuration, "Duration", dur_ctrl),
                row(
                    InspectorField::WaitUnscaled,
                    "Unscaled Time",
                    PropertyControl::BoolToggle {
                        checked: *unscaled,
                        style: BoolToggleStyle::PillSwitch,
                    },
                ),
                row(
                    InspectorField::WaitInterruptible,
                    "Interruptible",
                    PropertyControl::BoolToggle {
                        checked: *interruptible,
                        style: BoolToggleStyle::PillSwitch,
                    },
                ),
                row(
                    InspectorField::WaitAwait,
                    "Await (.await())",
                    PropertyControl::BoolToggle {
                        checked: *awaited,
                        style: BoolToggleStyle::PillSwitch,
                    },
                ),
            ];
            (
                default_header,
                vec![PropertySection {
                    id: "wait",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        CommandFields::Navigate {
            is_call,
            target,
            reset,
        } => {
            let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
            let story_scripts: Vec<String> = project
                .documents
                .keys()
                .filter(|p| !project.is_ui_script(p))
                .map(|p| EditorProject::format_relative_script_target(active_script, p))
                .collect();
            let mut target_row = row(
                InspectorField::NavigateTarget,
                "Target Script",
                PropertyControl::Text {
                    value: target.clone(),
                    mono: true,
                    placeholder: "@next_scene".into(),
                    autocomplete: None,
                },
            );
            target_row.quick_picks = quick_strings(&story_scripts, target);

            let mut opt_row = row(
                InspectorField::NavigateOptions,
                "Options",
                PropertyControl::Text {
                    value: reset.clone(),
                    mono: true,
                    placeholder: "Default".into(),
                    autocomplete: None,
                },
            );
            if !*is_call {
                opt_row.quick_picks = [
                    ("", "Default"),
                    (".{ reset: .session }", "reset: .session"),
                    (".{ reset: .presentation }", "reset: .presentation"),
                    (".{ preload: false }", "preload: false"),
                    (
                        ".{ reset: .session, preload: false }",
                        "session + no preload",
                    ),
                ]
                .into_iter()
                .map(|(v, l)| QuickPickItem {
                    label: l.into(),
                    value: v.into(),
                    badge: None,
                })
                .collect();
            }

            let rows = vec![
                row(
                    InspectorField::NavigateIsCall,
                    "Call (Gosub)",
                    PropertyControl::BoolToggle {
                        checked: *is_call,
                        style: BoolToggleStyle::PillSwitch,
                    },
                ),
                target_row,
                row(
                    InspectorField::NavigateTargetPicker,
                    "Browse Scripts",
                    PropertyControl::Picker {
                        current: target.clone(),
                        placeholder: "Pick story script...".into(),
                        kind: PickerKind::ScriptModule { include_ui: false },
                    },
                ),
                opt_row,
            ];
            (
                default_header,
                vec![PropertySection {
                    id: "navigate",
                    title: None,
                    collapsible: None,
                    rows,
                }],
            )
        }
        CommandFields::Variable {
            global,
            mutable,
            name,
            type_annotation,
            expr,
        } => {
            let sem_var = match semantic {
                Some(SemanticStatement::Variable(v)) => Some(v),
                _ => None,
            };
            build_variable_sections(
                *global,
                *mutable,
                name,
                type_annotation,
                expr,
                sem_var,
                state,
                project,
            )
        }
        CommandFields::Assign { target, expr } => {
            let sem_assign = match semantic {
                Some(SemanticStatement::Assign(a)) => Some(a),
                _ => None,
            };
            build_assignment_sections(target, expr, sem_assign, state, project)
        }
        CommandFields::AsyncBlock {
            is_par,
            exec_mode,
            handle_name,
        } => build_async_block_sections(*is_par, *exec_mode, handle_name),
        CommandFields::ScopedBlock(scoped) => build_scoped_block_sections(scoped, project),
        CommandFields::AwaitTask { handle, is_cancel } => {
            build_await_task_sections(item.id, handle, *is_cancel, project)
        }
        CommandFields::Invoke(inv) => {
            let effective_inv = match semantic {
                Some(SemanticStatement::Invoke(sem_inv)) => sem_inv,
                _ => inv,
            };
            build_operation_sections(effective_inv, state, project)
        }
        CommandFields::FluentCall {
            root_callee,
            receiver_is_var,
            builder_type,
            root_args,
            modifiers,
            handle_name,
        } => build_fluent_call_sections(
            item.kind,
            item.line,
            root_callee,
            *receiver_is_var,
            builder_type,
            root_args,
            modifiers,
            handle_name,
            project,
        ),
        CommandFields::Raw { code } => {
            let ctrl = if code.contains('\n') {
                PropertyControl::ReadOnly {
                    text: "Multi-line HKS block — edit its nested statements below or open in the Script tab.".into(),
                    mono: false,
                }
            } else {
                PropertyControl::Text {
                    value: code.clone(),
                    mono: true,
                    placeholder: "HKS statement...".into(),
                    autocomplete: None,
                }
            };
            (
                InspectorHeaderMeta {
                    icon: Icon::Code,
                    ..default_header
                },
                vec![PropertySection {
                    id: "raw_code",
                    title: None,
                    collapsible: None,
                    rows: vec![row(InspectorField::RawCode, "HKS Source", ctrl)],
                }],
            )
        }
    };

    let mut form = PropertyForm { sections };
    apply_invalid_draft_overrides(&mut form, &state.invalid_drafts);
    (header, form)
}

pub(super) fn is_static_compact_position_draft(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || matches!(trimmed, ".left" | ".center" | ".right") {
        return true;
    }
    let probe = format!("let __pos = {trimmed}\n");
    let Ok(program) = hiraku_script::parse_program(&probe) else {
        return false;
    };
    let Some(hiraku_script::ast::Stmt::Let { value, .. }) = program.statements.first() else {
        return false;
    };
    match &value.kind {
        hiraku_script::ast::ExprKind::Symbol(s) => matches!(s.as_str(), "left" | "center" | "right"),
        hiraku_script::ast::ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } if matches!(&callee.kind, hiraku_script::ast::ExprKind::Symbol(s) if matches!(s.as_str(), "rel" | "abs"))
            && arguments.len() == 2 =>
        {
            arguments.iter().all(|a| {
                a.label.is_none()
                    && match &a.value.kind {
                        hiraku_script::ast::ExprKind::Integer(_)
                        | hiraku_script::ast::ExprKind::Number { .. } => true,
                        hiraku_script::ast::ExprKind::UnaryMinus(inner) => matches!(
                            inner.kind,
                            hiraku_script::ast::ExprKind::Integer(_)
                                | hiraku_script::ast::ExprKind::Number { .. }
                        ),
                        _ => false,
                    }
            })
        }
        _ => false,
    }
}
