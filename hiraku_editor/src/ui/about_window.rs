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
    picking::{cursor::EntityCursor, events::PointerClick},
    prelude::*,
    text::FontSourceTemplate,
    ui_widgets::{Activate, ScrollArea},
    window::{RequestRedraw, SystemCursorIcon},
};

use crate::i18n::{LanguageState, LocalizedText, tr};
use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::theme::colors;
use crate::ui::multi_window::{DetachablePanel, DialogOpenUpdateSet};
use crate::ui::widgets::{
    DialogCloseReason, DialogCloseRequested, DialogHost, DialogShell, sync_dialog_shells,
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

/// Shell for the About backdrop: `widgets::sync_dialog_shells` owns the backdrop's
/// `Node::display` (kept hidden under the primary root until detached on desktop) and
/// `widgets::dialog_shell` routes Escape through [`DialogCloseRequested`].
fn about_dialog_shell() -> DialogShell {
    DialogShell {
        host: DialogHost::Detachable(DetachablePanel::About),
        open: false,
        // The backdrop becomes the detached window's panel root, so backdrop clicks never close.
        close_on_backdrop: false,
        close_on_escape: true,
    }
}

pub struct AboutWindowPlugin;

impl Plugin for AboutWindowPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AboutWindowState>()
            .add_message::<OpenAboutWindowRequest>()
            .add_systems(
                Update,
                (
                    consume_open_about_requests,
                    sync_about_dialog_shell,
                    sync_about_window_ui,
                )
                    .chain()
                    .in_set(DialogOpenUpdateSet)
                    .before(sync_dialog_shells),
            )
            .add_observer(on_about_close_requested);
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
        ~{about_dialog_shell()}
        on(on_about_backdrop_clicked)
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
                    ScrollArea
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

fn on_about_backdrop_clicked(
    mut ev: On<PointerClick>,
    dialogs: Query<&DialogShell, With<AboutBackdrop>>,
    mut commands: Commands,
) {
    ev.propagate(false);
    if ev.original_event_target() == ev.entity
        && dialogs
            .get(ev.entity)
            .is_ok_and(|s| s.open && s.close_on_backdrop)
    {
        commands.trigger(DialogCloseRequested {
            entity: ev.entity,
            reason: DialogCloseReason::BackdropClick,
        });
    }
}

fn on_about_close_clicked(
    _: On<Activate>,
    q_backdrop: Query<Entity, With<AboutBackdrop>>,
    mut commands: Commands,
) {
    if let Ok(entity) = q_backdrop.single() {
        commands.trigger(DialogCloseRequested {
            entity,
            reason: DialogCloseReason::CloseButton,
        });
    }
}

/// Single close path for the close button, Escape (`widgets::dialog_shell::escape_dialogs`,
/// after `OverlayStack` gives open overlays priority) and programmatic requests.
fn on_about_close_requested(
    ev: On<DialogCloseRequested>,
    mut q_shell: Query<&mut DialogShell, With<AboutBackdrop>>,
    mut state: ResMut<AboutWindowState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(mut shell) = q_shell.get_mut(ev.entity) else {
        return;
    };
    shell.open = false;
    state.open = false;
    state.dirty = true;
    redraw.write(RequestRedraw);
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

/// Mirrors `AboutWindowState::open` (also written by `multi_window` when the detached window is
/// closed) into the shell before `sync_dialog_shells` computes the backdrop display.
fn sync_about_dialog_shell(
    state: Res<AboutWindowState>,
    mut q_shell: Query<&mut DialogShell, With<AboutBackdrop>>,
) {
    for mut shell in &mut q_shell {
        if shell.open != state.open {
            shell.open = state.open;
        }
    }
}

fn sync_about_window_ui(
    mut state: ResMut<AboutWindowState>,
    mut q_ver: Query<&mut Text, With<AboutVersionLabel>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.dirty {
        return;
    }
    state.dirty = false;
    if let Ok(mut ver) = q_ver.single_mut() {
        ver.0 = format!("{} {}", tr("about.version_prefix"), env!("CARGO_PKG_VERSION"));
    }
    redraw.write(RequestRedraw);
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

    fn about_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .init_resource::<ButtonInput<KeyCode>>()
        .add_message::<RequestRedraw>()
        .add_plugins((crate::ui::widgets::EditorWidgetsPlugin, AboutWindowPlugin));
        let backdrop = app
            .world_mut()
            .spawn_scene(about_window_overlay_scene())
            .expect("spawn about overlay scene")
            .id();
        (app, backdrop)
    }

    fn press_escape(app: &mut App) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    }

    fn open_about(app: &mut App) {
        app.world_mut().write_message(OpenAboutWindowRequest);
        app.update();
        assert!(app.world().resource::<AboutWindowState>().open);
    }

    fn display(app: &App, entity: Entity) -> Option<Display> {
        app.world().get::<Node>(entity).map(|n| n.display)
    }

    #[test]
    fn about_shell_owns_backdrop_display_and_close_requests_close_it() {
        let (mut app, backdrop) = about_app();
        let shell = *app.world().get::<DialogShell>(backdrop).expect("DialogShell");
        assert_eq!(shell.host, DialogHost::Detachable(DetachablePanel::About));
        assert!(!shell.open);
        let world = app.world_mut();
        let scroll = world
            .query_filtered::<Entity, With<AboutLicenseScrollArea>>()
            .single(world)
            .unwrap();
        assert!(world.get::<ScrollArea>(scroll).is_some());
        assert!(world.get::<ScrollPosition>(scroll).is_some());
        assert!(
            world
                .get::<crate::ui::widgets::ScrollContainer>(scroll)
                .is_none()
        );

        app.update();
        assert_eq!(display(&app, backdrop), Some(Display::None));
        open_about(&mut app);
        assert!(app.world().get::<DialogShell>(backdrop).unwrap().open);
        assert_eq!(display(&app, backdrop), Some(Display::Flex));

        app.world_mut().trigger(DialogCloseRequested {
            entity: backdrop,
            reason: DialogCloseReason::EscapeKey,
        });
        assert!(!app.world().resource::<AboutWindowState>().open);
        app.update();
        assert_eq!(display(&app, backdrop), Some(Display::None));

        open_about(&mut app);
        press_escape(&mut app);
        assert!(!app.world().resource::<AboutWindowState>().open);
        assert!(!app.world().get::<DialogShell>(backdrop).unwrap().open);
        assert_eq!(display(&app, backdrop), Some(Display::None));
    }

    #[test]
    fn open_overlay_takes_escape_priority_over_about_dialog() {
        let (mut app, backdrop) = about_app();
        open_about(&mut app);
        let overlay = app.world_mut().spawn(Node::default()).id();
        app.world_mut()
            .resource_mut::<crate::ui::widgets::OverlayStack>()
            .push(overlay, None);

        press_escape(&mut app);
        assert!(app.world().get_entity(overlay).is_err(), "first Escape dismisses the overlay");
        assert!(app.world().resource::<AboutWindowState>().open);
        assert_eq!(display(&app, backdrop), Some(Display::Flex));

        press_escape(&mut app);
        assert!(!app.world().resource::<AboutWindowState>().open);
        assert_eq!(display(&app, backdrop), Some(Display::None));
    }
}
