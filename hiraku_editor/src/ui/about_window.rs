//! About Hiraku Editor window (native secondary OS window on desktop, centered modal on web/headless).
//!
//! Layout:
//! - Top row: two side-by-side boxes with no divider between them (`SpaceBetween`), elements
//!   left-aligned inside each box:
//!   - Left box: Logo (placeholder badge), `Version: <CARGO_PKG_VERSION>`, `Licensed under MIT OR Apache-2.0`
//!   - Right box: `GitHub` link button
//! - Bottom area: read-only scrollable license text viewer (currently MIT OR Apache-2.0).

use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{ButtonVariant, FeathersButton, FeathersToolButton},
    },
    input::mouse::{MouseScrollUnit, MouseWheel},
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::FontSourceTemplate,
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};

use crate::i18n::{LanguageState, LocalizedText, tr};
use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::theme::colors;
use crate::ui::multi_window::{
    DetachablePanel, DialogOpenUpdateSet, MultiWindowManager, dialog_backdrop_display,
};

const LICENSE_MIT_TEXT: &str = include_str!("../../../LICENSE-MIT");
const LICENSE_APACHE_TEXT: &str = include_str!("../../../LICENSE-APACHE");

fn combined_license_text() -> String {
    format!(
        "Hiraku Editor — Dual-licensed under MIT OR Apache-2.0\n\
         ================================================================================\n\n\
         [MIT License]\n\n\
         {}\n\n\
         ================================================================================\n\n\
         [Apache License, Version 2.0]\n\n\
         {}",
        LICENSE_MIT_TEXT.trim(),
        LICENSE_APACHE_TEXT.trim()
    )
}

#[derive(Message, Clone, Copy, Debug, Default)]
pub struct OpenAboutWindowRequest;

#[derive(Resource, Default)]
pub struct AboutWindowState {
    pub open: bool,
    pub dirty: bool,
    last_lang_revision: u64,
}

#[derive(Component, Default, Clone, Copy)]
pub struct AboutBackdrop;

#[derive(Component, Default, Clone, Copy)]
pub struct AboutFrame;

#[derive(Component, Default, Clone, Copy)]
pub struct AboutHeader;

#[derive(Component, Default, Clone, Copy)]
struct AboutVersionLabel;

#[derive(Component, Default, Clone, Copy)]
struct AboutLicenseScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct AboutLicenseContent;

pub struct AboutWindowPlugin;

impl Plugin for AboutWindowPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AboutWindowState>()
            .add_message::<OpenAboutWindowRequest>()
            .add_systems(
                Update,
                (
                    consume_open_about_requests,
                    handle_about_keyboard,
                    sync_about_window_ui,
                    handle_about_license_scroll,
                )
                    .chain()
                    .in_set(DialogOpenUpdateSet),
            );
    }
}

pub fn about_window_overlay_scene() -> impl Scene {
    let version_str = format!("{} {}", tr("about.version_prefix"), env!("CARGO_PKG_VERSION"));
    let license_body = combined_license_text();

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
            padding: UiRect::all(px(18)),
        }
        ZIndex(170)
        AboutBackdrop
        BackgroundColor({Color::srgba(0.02, 0.025, 0.035, 0.72)})
        Pickable::default()
        Children [
            Node {
                width: px(640),
                max_width: percent(92),
                height: px(500),
                max_height: percent(88),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                overflow: Overflow::clip(),
            }
            AboutFrame
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.55))
            Pickable::default()
            Children [
                // Modal Header (hidden automatically when detached into its own native OS window)
                Node {
                    width: percent(100),
                    height: px(38),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(14)),
                    border: UiRect::bottom(px(1)),
                    border_radius: BorderRadius::top(px(7)),
                }
                AboutHeader
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                    }
                    Children [
                        @{icons::icon(Icon::Info, 14.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("About Hiraku Editor")
                        LocalizedText("about.title")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(13.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 14.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Close (Esc)")
                    on(on_about_close_clicked)
                ]
                --
                // Main Content Body
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(18)),
                    row_gap: px(16),
                    overflow: Overflow::clip(),
                }
                Children [
                    // Top two-box row (left info box + right GitHub box, NO divider between them)
                    Node {
                        width: percent(100),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::FlexStart,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(16),
                    }
                    Children [
                        // Left Box: Logo, Version, License summary (all left-aligned)
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            align_items: AlignItems::FlexStart,
                            row_gap: px(6),
                        }
                        Children [
                            // Logo placeholder badge + product name
                            Node {
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(10),
                                margin: UiRect::bottom(px(4)),
                            }
                            Children [
                                Node {
                                    width: px(36),
                                    height: px(36),
                                    display: Display::Flex,
                                    justify_content: JustifyContent::Center,
                                    align_items: AlignItems::Center,
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(8)),
                                }
                                BackgroundColor({colors::ROW_SELECTED_BG})
                                BorderColor::all(colors::ROW_SELECTED_BORDER)
                                Children [
                                    @{icons::icon(Icon::Sparkles, 18.0, colors::ROW_SELECTED_BORDER)}
                                ]
                                --
                                Text("Hiraku Editor")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(18.0),
                                }
                                TextColor({colors::TEXT_PRIMARY})
                            ]
                            --
                            Text({version_str})
                            AboutVersionLabel
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            --
                            Text("Licensed under MIT OR Apache-2.0")
                            LocalizedText("about.license_summary")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                        ]
                        --
                        // Right Box: GitHub button (box aligned to the right, items left-aligned inside)
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            align_items: AlignItems::FlexStart,
                            flex_shrink: 0.0,
                            padding: UiRect::top(px(4)),
                        }
                        Children [
                            @FeathersButton {
                                @caption: bsn_list! {
                                    @{icons::button_icon(Icon::ExternalLink, 13.0)}
                                    --
                                    Node { margin: UiRect::left(px(6)) }
                                    Text("GitHub")
                                    LocalizedText("about.github")
                                    TextFont {
                                        font: FontSourceTemplate::Handle(fonts::BOLD),
                                        font_size: size::COMPACT_FONT,
                                    }
                                    Pickable::IGNORE
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_about_github_clicked)
                        ]
                    ]
                    --
                    // Read-only scrollable License Text Viewer
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(12)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(6)),
                        overflow: Overflow {
                            x: OverflowAxis::Clip,
                            y: OverflowAxis::Scroll,
                        },
                    }
                    AboutLicenseScrollArea
                    ScrollPosition::default()
                    BackgroundColor({colors::CODE_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Pickable::default()
                    Children [
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                        }
                        AboutLicenseContent
                        Children [
                            Text({license_body})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                        ]
                    ]
                ]
            ]
        ]
    }
}

fn on_about_close_clicked(_: On<Activate>, mut state: ResMut<AboutWindowState>) {
    state.open = false;
    state.dirty = true;
}

fn on_about_github_clicked(_: On<Activate>) {
    let url = env!("CARGO_PKG_REPOSITORY");
    open_external_url(url);
}

fn open_external_url(url: &str) {
    if url.trim().is_empty() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(target_arch = "wasm32")]
    {
        let escaped = url.replace('\\', "\\\\").replace('"', "\\\"");
        let _ = js_sys::eval(&format!("window.open(\"{escaped}\", \"_blank\", \"noopener\")"));
    }
}

fn consume_open_about_requests(
    mut requests: MessageReader<OpenAboutWindowRequest>,
    lang: Option<Res<LanguageState>>,
    mut state: ResMut<AboutWindowState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if requests.read().count() > 0 {
        state.open = true;
        state.dirty = true;
        redraw.write(RequestRedraw);
    }
    if let Some(lang) = lang.as_deref()
        && lang.revision != state.last_lang_revision
    {
        state.last_lang_revision = lang.revision;
        state.dirty = true;
        redraw.write(RequestRedraw);
    }
}

fn handle_about_keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<AboutWindowState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if state.open && keys.just_pressed(KeyCode::Escape) {
        state.open = false;
        state.dirty = true;
        redraw.write(RequestRedraw);
    }
}

fn sync_about_window_ui(
    multi: Option<Res<MultiWindowManager>>,
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    mut state: ResMut<AboutWindowState>,
    mut q_backdrop: Query<&mut Node, With<AboutBackdrop>>,
    mut q_ver: Query<&mut Text, With<AboutVersionLabel>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.dirty {
        return;
    }
    state.dirty = false;
    if let Ok(mut node) = q_backdrop.single_mut() {
        node.display = dialog_backdrop_display(
            state.open,
            DetachablePanel::About,
            multi.as_deref(),
            headless.is_some(),
        );
    }
    if let Ok(mut ver) = q_ver.single_mut() {
        ver.0 = format!("{} {}", tr("about.version_prefix"), env!("CARGO_PKG_VERSION"));
    }
    redraw.write(RequestRedraw);
}

fn handle_about_license_scroll(
    state: Res<AboutWindowState>,
    hover_map: Res<HoverMap>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<AboutLicenseScrollArea>,
    >,
    q_content: Query<&ComputedNode, (With<AboutLicenseContent>, Without<AboutLicenseScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.open {
        return;
    }
    let Ok((scroll_ent, scroll_comp, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 30.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }
    let hovered = hover_map.values().any(|map| {
        map.keys()
            .any(|&e| e == scroll_ent || parents.iter_ancestors(e).any(|a| a == scroll_ent))
    });
    if hovered {
        let vp_h = (scroll_comp.size().y * scroll_comp.inverse_scale_factor() - 24.0).max(1.0);
        let content_h = q_content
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_window_opens_on_request_and_embeds_dual_license_text() {
        let mut app = App::new();
        app.init_resource::<AboutWindowState>()
            .add_message::<OpenAboutWindowRequest>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, consume_open_about_requests);

        assert!(!app.world().resource::<AboutWindowState>().open);
        app.world_mut().write_message(OpenAboutWindowRequest);
        app.update();
        assert!(app.world().resource::<AboutWindowState>().open);

        let text = combined_license_text();
        assert!(text.contains("MIT License"));
        assert!(text.contains("Apache License"));
    }
}
