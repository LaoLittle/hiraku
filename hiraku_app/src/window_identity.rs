//! Project identity (`name`, `id`, `icon` from `settings.hson`) and desktop window/taskbar icon
//! management for `hiraku-app`.
use std::{
    fs::File,
    io::{Cursor, Read},
    path::{Path, PathBuf},
};

use bevy::{ecs::system::NonSendMarker, prelude::*, window::PrimaryWindow};
use hiraku_engine::{HdpMetadata, RuntimeAssetMode, RuntimeLaunchConfig};
use hiraku_hdp::Archive;
use hiraku_hson::{HsonMap, HsonValue};

pub(crate) const DEFAULT_WINDOW_TITLE: &str = "Hiraku";
const MAX_SETTINGS_BYTES: usize = 4 * 1024 * 1024;
const MAX_DESCRIPTOR_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_ICON_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ICON_DIMENSION: u32 = 4096;
const MAX_ICON_PIXELS: u64 = (MAX_ICON_DIMENSION as u64) * (MAX_ICON_DIMENSION as u64);
const MAX_ICON_DECODE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
const KTX2_MAGIC: &[u8; 12] = b"\xabKTX 20\xbb\r\n\x1a\n";

/// Decoded RGBA8 window icon pixels ready to be applied to a desktop winit window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedWindowIcon {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Resolved project identity from `settings.hson` (loose directory or HDP archive).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProjectIdentity {
    pub(crate) name: Option<String>,
    pub(crate) id: Option<String>,
    pub(crate) icon: Option<DecodedWindowIcon>,
}

impl ProjectIdentity {
    pub(crate) fn window_title(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| DEFAULT_WINDOW_TITLE.to_string())
    }

    pub(crate) fn sanitized_storage_namespace(&self) -> Option<String> {
        self.id
            .as_deref()
            .map(crate::launcher::library::sanitize_identifier)
    }
}

/// Tracks the desired desktop window/taskbar icon for the primary window and whether it still
/// needs to be synchronized to `WINIT_WINDOWS`.
#[derive(Resource, Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct WindowIconState {
    pub(crate) desired: Option<DecodedWindowIcon>,
    pub(crate) pending_apply: bool,
}

impl WindowIconState {
    pub(crate) fn with_initial(icon: Option<DecodedWindowIcon>) -> Self {
        let pending_apply = icon.is_some();
        Self {
            desired: icon,
            pending_apply,
        }
    }

    pub(crate) fn set_icon(&mut self, icon: Option<DecodedWindowIcon>) {
        if self.desired != icon {
            self.desired = icon;
            self.pending_apply = true;
        }
    }

    pub(crate) fn clear(&mut self) {
        self.set_icon(None);
    }
}

enum IconSource<'a> {
    Directory(&'a Path),
    Archive(&'a Archive),
}

/// Builds a base [`RuntimeLaunchConfig`] for a CLI path argument (directory or `.hdp` file).
/// Returns `None` if `path` is neither an existing directory nor an existing file.
pub fn launch_config_for_cli_path(path: &Path) -> Option<RuntimeLaunchConfig> {
    if path.is_dir() {
        let mut config = RuntimeLaunchConfig::directory(path.to_string_lossy().into_owned());
        config.window_title = DEFAULT_WINDOW_TITLE.to_string();
        return Some(config);
    }
    if path.is_file() {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("main.hdp");
        let asset_root = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
        let mut config = RuntimeLaunchConfig::default();
        config.asset_root = asset_root;
        config.settings_path = format!("hdp://{file_name}/settings.hson");
        config.default_startup_script = format!("hdp://{file_name}/startup.hks");
        config.window_title = DEFAULT_WINDOW_TITLE.to_string();
        return Some(config);
    }
    None
}

/// Resolves `settings.hson` metadata (`name`, `id`, `icon`) for a standalone/CLI launch config,
/// applying `name` -> `config.window_title` (fallback `"Hiraku"`) and `id` ->
/// `config.storage_namespace`, and returning any decoded window icon.
pub(crate) fn resolve_and_apply_launch_identity(
    config: &mut RuntimeLaunchConfig,
) -> Option<DecodedWindowIcon> {
    let identity = match config.asset_mode {
        RuntimeAssetMode::Directory => {
            resolve_directory_identity(Path::new(&config.asset_root), &config.settings_path)
        }
        RuntimeAssetMode::Hdp => {
            resolve_hdp_identity_from_config(&config.asset_root, &config.settings_path)
        }
    };

    if let Some(name) = &identity.name {
        config.window_title = name.clone();
    } else if config.window_title.trim().is_empty()
        || config.window_title.eq_ignore_ascii_case(DEFAULT_WINDOW_TITLE)
    {
        config.window_title = DEFAULT_WINDOW_TITLE.to_string();
    }

    if let Some(namespace) = identity.sanitized_storage_namespace() {
        config.storage_namespace = namespace;
    }

    identity.icon
}

/// Resolves `settings.hson` metadata (`name`, `id`, `icon`) from an already-opened HDP archive.
pub(crate) fn resolve_hdp_identity(archive: &Archive) -> ProjectIdentity {
    resolve_hdp_identity_at(archive, "settings.hson")
}

fn resolve_hdp_identity_from_config(asset_root: &str, settings_path: &str) -> ProjectIdentity {
    let Some((archive_name, settings_entry)) = parse_hdp_settings_path(settings_path) else {
        return ProjectIdentity::default();
    };
    let archive_path = Path::new(asset_root).join(archive_name);
    match Archive::open(&archive_path) {
        Ok(archive) => resolve_hdp_identity_at(&archive, settings_entry),
        Err(error) => {
            warn!(
                "Failed to open HDP archive `{}` while reading project identity: {error}",
                archive_path.display()
            );
            ProjectIdentity::default()
        }
    }
}

fn resolve_hdp_identity_at(archive: &Archive, settings_entry: &str) -> ProjectIdentity {
    let normalized_settings =
        normalize_project_relative_path(settings_entry).unwrap_or_else(|| "settings.hson".into());
    let meta = match read_bounded_from_archive(archive, &normalized_settings, MAX_SETTINGS_BYTES) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(source) => parse_settings_metadata(&source),
            Err(error) => {
                warn!("Invalid UTF-8 in archive `{normalized_settings}`: {error}");
                HdpMetadata::default()
            }
        },
        Err(_) => HdpMetadata::default(),
    };
    let icon = meta
        .icon
        .as_deref()
        .and_then(|path| load_window_icon(IconSource::Archive(archive), path));
    ProjectIdentity {
        name: meta.name,
        id: meta.id,
        icon,
    }
}

pub(crate) fn resolve_directory_identity(root: &Path, settings_path: &str) -> ProjectIdentity {
    let normalized_settings =
        normalize_project_relative_path(settings_path).unwrap_or_else(|| "settings.hson".into());
    let meta = match read_bounded_from_directory(root, &normalized_settings, MAX_SETTINGS_BYTES) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(source) => parse_settings_metadata(&source),
            Err(error) => {
                warn!(
                    "Invalid UTF-8 in `{}`: {error}",
                    root.join(&normalized_settings).display()
                );
                HdpMetadata::default()
            }
        },
        Err(_) => HdpMetadata::default(),
    };
    let icon = meta
        .icon
        .as_deref()
        .and_then(|path| load_window_icon(IconSource::Directory(root), path));
    ProjectIdentity {
        name: meta.name,
        id: meta.id,
        icon,
    }
}

/// Applies `identity`'s window title and icon state to the live primary window.
pub(crate) fn apply_identity_to_world(world: &mut World, identity: &ProjectIdentity) {
    let title = identity.window_title();
    let mut query = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    for mut window in query.iter_mut(world) {
        if window.title != title {
            window.title = title.clone();
        }
    }
    if let Some(mut icon_state) = world.get_resource_mut::<WindowIconState>() {
        icon_state.set_icon(identity.icon.clone());
    } else {
        world.insert_resource(WindowIconState::with_initial(identity.icon.clone()));
    }
}

/// Clears any custom game window icon when returning from a game back to the Launcher.
pub(crate) fn reset_window_icon_for_launcher(world: &mut World) {
    if let Some(mut icon_state) = world.get_resource_mut::<WindowIconState>() {
        icon_state.clear();
    }
}

/// Synchronizes [`WindowIconState`] onto the primary desktop winit window on the main thread.
pub(crate) fn sync_window_icon(
    mut state: ResMut<WindowIconState>,
    primary: Query<Entity, With<PrimaryWindow>>,
    _non_send: NonSendMarker,
) {
    if !state.pending_apply {
        return;
    }
    let Ok(primary_entity) = primary.single() else {
        return;
    };
    if apply_platform_window_icon(primary_entity, state.desired.as_ref()) {
        state.pending_apply = false;
    }
}

#[cfg(all(
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
fn apply_platform_window_icon(
    primary_window: Entity,
    icon: Option<&DecodedWindowIcon>,
) -> bool {
    let winit_icon = match icon {
        Some(decoded) => match winit::window::Icon::from_rgba(
            decoded.rgba.clone(),
            decoded.width,
            decoded.height,
        ) {
            Ok(icon) => Some(icon),
            Err(error) => {
                warn!("Failed to build desktop window icon from RGBA pixels: {error}");
                return true;
            }
        },
        None => None,
    };

    bevy::winit::WINIT_WINDOWS.with_borrow(|winit_windows| {
        let Some(winit_window) = winit_windows.get_window(primary_window) else {
            return false;
        };
        winit_window.set_window_icon(winit_icon.clone());
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowExtWindows;
            winit_window.set_taskbar_icon(winit_icon);
        }
        true
    })
}

#[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
fn apply_platform_window_icon(
    _primary_window: Entity,
    _icon: Option<&DecodedWindowIcon>,
) -> bool {
    true
}

fn parse_settings_metadata(source: &str) -> HdpMetadata {
    let mut data = match hiraku_hson::from_str::<HsonMap>(source) {
        Ok(map) => map,
        Err(error) => {
            warn!("Failed to parse settings.hson metadata: {error}");
            return HdpMetadata::default();
        }
    };
    let take = |map: &mut HsonMap, key: &str| match map.shift_remove(key) {
        Some(HsonValue::String(value)) => {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    };
    HdpMetadata {
        name: take(&mut data, "name"),
        icon: take(&mut data, "icon"),
        id: take(&mut data, "id"),
    }
}

fn parse_hdp_settings_path(settings_path: &str) -> Option<(&str, &str)> {
    let rest = settings_path.strip_prefix("hdp://")?;
    let (archive_name, entry_path) = rest.split_once('/')?;
    if archive_name.is_empty() || entry_path.is_empty() {
        return None;
    }
    Some((archive_name, entry_path))
}

fn normalize_project_relative_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed
        .strip_prefix("res://")
        .or_else(|| trimmed.strip_prefix("res:/"))
        .unwrap_or(trimmed);
    let mut parts: Vec<&str> = Vec::new();
    for segment in stripped.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => {
                if parts.is_empty() && other.ends_with(':') {
                    return None;
                }
                parts.push(other);
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn resolve_relative_to_descriptor(descriptor_path: &str, image_ref: &str) -> Option<String> {
    let trimmed = image_ref.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("res://") || trimmed.starts_with("res:/") || trimmed.starts_with('/') {
        return normalize_project_relative_path(trimmed);
    }
    if let Some((parent, _)) = descriptor_path.rsplit_once('/') {
        normalize_project_relative_path(&format!("{parent}/{trimmed}"))
    } else {
        normalize_project_relative_path(trimmed)
    }
}

fn is_texture_descriptor(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".texture.hson")
}

fn load_window_icon(source: IconSource<'_>, raw_icon_path: &str) -> Option<DecodedWindowIcon> {
    let Some(normalized) = normalize_project_relative_path(raw_icon_path) else {
        warn!("Ignoring invalid project icon path `{raw_icon_path}`");
        return None;
    };

    let image_path = if is_texture_descriptor(&normalized) {
        let descriptor_bytes =
            match read_bounded_from_source(&source, &normalized, MAX_DESCRIPTOR_BYTES) {
                Ok(bytes) => bytes,
                Err(error) => {
                    warn!("Failed to read icon texture descriptor `{normalized}`: {error}");
                    return None;
                }
            };
        let descriptor_text = match String::from_utf8(descriptor_bytes) {
            Ok(text) => text,
            Err(error) => {
                warn!("Invalid UTF-8 in icon texture descriptor `{normalized}`: {error}");
                return None;
            }
        };
        let mut map = match hiraku_hson::from_str::<HsonMap>(&descriptor_text) {
            Ok(map) => map,
            Err(error) => {
                warn!("Failed to parse icon texture descriptor `{normalized}`: {error}");
                return None;
            }
        };
        if map.contains_key("layers") {
            warn!(
                "Composite `.texture.hson` descriptor `{normalized}` is not supported as a window icon"
            );
            return None;
        }
        let Some(HsonValue::String(image_ref)) = map.shift_remove("image") else {
            warn!("Icon texture descriptor `{normalized}` has no single `image` path");
            return None;
        };
        let Some(resolved) = resolve_relative_to_descriptor(&normalized, &image_ref) else {
            warn!(
                "Icon texture descriptor `{normalized}` points to invalid image path `{image_ref}`"
            );
            return None;
        };
        if is_texture_descriptor(&resolved) {
            warn!("Ignoring nested `.texture.hson` icon reference `{resolved}`");
            return None;
        }
        resolved
    } else {
        normalized
    };

    let bytes = match read_bounded_from_source(&source, &image_path, MAX_ICON_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(error) => {
            warn!("Failed to read project window icon `{image_path}`: {error}");
            return None;
        }
    };

    match decode_window_icon_rgba(&bytes) {
        Ok(decoded) => Some(decoded),
        Err(error) => {
            warn!("Failed to decode project window icon `{image_path}`: {error}");
            None
        }
    }
}

fn read_bounded_from_source(
    source: &IconSource<'_>,
    normalized_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    match source {
        IconSource::Directory(root) => read_bounded_from_directory(root, normalized_path, max_bytes),
        IconSource::Archive(archive) => {
            read_bounded_from_archive(archive, normalized_path, max_bytes)
        }
    }
}

fn read_bounded_from_directory(
    root: &Path,
    normalized_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut path = PathBuf::from(root);
    for segment in normalized_path.split('/') {
        path.push(segment);
    }
    let file = File::open(&path).map_err(|e| format!("failed to open `{}`: {e}", path.display()))?;
    if let Ok(meta) = file.metadata()
        && meta.len() > max_bytes as u64
    {
        return Err(format!(
            "file size {} exceeds maximum {} bytes",
            meta.len(),
            max_bytes
        ));
    }
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    if buf.len() > max_bytes {
        return Err(format!("file exceeds maximum {max_bytes} bytes"));
    }
    Ok(buf)
}

fn read_bounded_from_archive(
    archive: &Archive,
    normalized_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let Some(entry) = archive.index().files.get(normalized_path) else {
        return Err(format!("entry `{normalized_path}` not found in HDP archive"));
    };
    if entry.decoded_size > max_bytes as u64 {
        return Err(format!(
            "archive entry `{normalized_path}` size {} exceeds maximum {} bytes",
            entry.decoded_size, max_bytes
        ));
    }
    let bytes = archive
        .read_file(normalized_path)
        .map_err(|e| format!("failed to read archive entry `{normalized_path}`: {e}"))?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "archive entry `{normalized_path}` exceeds maximum {max_bytes} bytes"
        ));
    }
    Ok(bytes)
}

/// Decodes raster (`PNG`, `JPEG`, `WebP`) or `.uastc.ktx2` bytes into validated RGBA8 window icon
/// pixels, rejecting empty, corrupt, or oversized payloads safely.
pub(crate) fn decode_window_icon_rgba(bytes: &[u8]) -> Result<DecodedWindowIcon, String> {
    if bytes.is_empty() {
        return Err("icon payload is empty".to_string());
    }
    if bytes.len() > MAX_ICON_FILE_BYTES {
        return Err(format!(
            "icon payload size {} exceeds limit {} bytes",
            bytes.len(),
            MAX_ICON_FILE_BYTES
        ));
    }

    if bytes.starts_with(KTX2_MAGIC) {
        let image = hiraku_uastc::decode_uastc_ktx2_base_mip(
            bytes,
            MAX_ICON_DIMENSION,
            MAX_ICON_PIXELS,
        )
        .map_err(|e| format!("invalid UASTC KTX2 icon: {e}"))?;
        let width = image.width();
        let height = image.height();
        let rgba = image
            .data
            .ok_or_else(|| "decoded UASTC icon has no pixel buffer".to_string())?;
        return validate_rgba_buffer(rgba, width, height);
    }

    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("failed to detect icon format: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_ICON_DIMENSION);
    limits.max_image_height = Some(MAX_ICON_DIMENSION);
    limits.max_alloc = Some(MAX_ICON_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let dynamic = reader
        .decode()
        .map_err(|e| format!("failed to decode icon image: {e}"))?;
    let rgba = dynamic.to_rgba8();
    let (width, height) = rgba.dimensions();
    validate_rgba_buffer(rgba.into_raw(), width, height)
}

fn validate_rgba_buffer(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
) -> Result<DecodedWindowIcon, String> {
    if width == 0 || height == 0 {
        return Err("icon dimensions must be non-zero".to_string());
    }
    if width > MAX_ICON_DIMENSION || height > MAX_ICON_DIMENSION {
        return Err(format!(
            "icon dimensions {width}x{height} exceed limit {MAX_ICON_DIMENSION}"
        ));
    }
    let pixels = (width as u64).saturating_mul(height as u64);
    if pixels > MAX_ICON_PIXELS {
        return Err(format!(
            "icon pixel count {pixels} exceeds limit {MAX_ICON_PIXELS}"
        ));
    }
    let expected_len = (pixels as usize).saturating_mul(4);
    if rgba.len() != expected_len {
        return Err(format!(
            "RGBA byte length {} does not match {width}x{height}x4 ({expected_len})",
            rgba.len()
        ));
    }
    Ok(DecodedWindowIcon {
        rgba,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    use hiraku_hdp::{PackOptions, PackageBuilder};

    fn temp_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "hiraku-window-identity-{tag}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_png_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn directory_launch_reads_settings_name_id_and_icon_and_falls_back_when_omitted() {
        let root = temp_dir("dir");
        let full_dir = root.join("full");
        std::fs::create_dir_all(full_dir.join("ui")).unwrap();
        let png = make_png_bytes(4, 4, [10, 20, 30, 255]);
        std::fs::write(full_dir.join("ui/app_icon.png"), &png).unwrap();
        std::fs::write(
            full_dir.join("settings.hson"),
            r#".{ name: "Sakura Chronicles", id: "Sakura.Chronicles 01", icon: "ui/app_icon.png" }"#,
        )
        .unwrap();

        let mut config = launch_config_for_cli_path(&full_dir).expect("directory config");
        let icon = resolve_and_apply_launch_identity(&mut config).expect("decoded icon");
        assert_eq!(config.window_title, "Sakura Chronicles");
        assert_eq!(config.storage_namespace, "sakura_chronicles_01");
        assert_eq!((icon.width, icon.height), (4, 4));
        assert_eq!(&icon.rgba[..4], &[10, 20, 30, 255]);

        // Omitted fields fall back cleanly to `"Hiraku"`, default `"hiraku"` namespace, no icon.
        let bare_dir = root.join("bare");
        std::fs::create_dir_all(&bare_dir).unwrap();
        std::fs::write(bare_dir.join("settings.hson"), r#".{ name: "   " }"#).unwrap();

        let mut bare_config = launch_config_for_cli_path(&bare_dir).expect("bare dir config");
        let bare_icon = resolve_and_apply_launch_identity(&mut bare_config);
        assert_eq!(bare_config.window_title, "Hiraku");
        assert_eq!(bare_config.storage_namespace, "hiraku");
        assert!(bare_icon.is_none());

        // Single-image `.texture.hson` alias works cleanly too.
        let alias_dir = root.join("alias");
        std::fs::create_dir_all(alias_dir.join("textures")).unwrap();
        std::fs::write(alias_dir.join("textures/logo.png"), &png).unwrap();
        std::fs::write(
            alias_dir.join("textures/logo.texture.hson"),
            r#".{ name: "logo", image: "logo.png" }"#,
        )
        .unwrap();
        std::fs::write(
            alias_dir.join("settings.hson"),
            r#".{ name: "Alias Game", icon: "textures/logo.texture.hson" }"#,
        )
        .unwrap();
        let mut alias_config = launch_config_for_cli_path(&alias_dir).expect("alias dir config");
        let alias_icon = resolve_and_apply_launch_identity(&mut alias_config).expect("alias icon");
        assert_eq!(alias_config.window_title, "Alias Game");
        assert_eq!((alias_icon.width, alias_icon.height), (4, 4));

        // Path traversal in `icon` is rejected safely without reading outside project root.
        let escape_png = root.join("secret.png");
        std::fs::write(&escape_png, &png).unwrap();
        let trav_dir = root.join("trav");
        std::fs::create_dir_all(&trav_dir).unwrap();
        std::fs::write(
            trav_dir.join("settings.hson"),
            r#".{ name: "Traversal Test", icon: "../secret.png" }"#,
        )
        .unwrap();
        let mut trav_config = launch_config_for_cli_path(&trav_dir).expect("trav dir config");
        assert!(resolve_and_apply_launch_identity(&mut trav_config).is_none());
        assert_eq!(trav_config.window_title, "Traversal Test");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hdp_archive_launch_reads_settings_name_id_and_icon() {
        let root = temp_dir("hdp");
        let png = make_png_bytes(8, 6, [200, 100, 50, 255]);

        let mut builder = PackageBuilder::new();
        builder
            .add_file(
                "settings.hson",
                br#".{ name: "Winter Archive", id: "Winter-Archive", icon: "icons/game.png" }"#,
            )
            .unwrap();
        builder.add_file("icons/game.png", png.as_slice()).unwrap();
        let pkg = builder.build(PackOptions::default()).unwrap();
        let hdp_path = root.join("winter.hdp");
        std::fs::write(&hdp_path, &pkg.volumes[0]).unwrap();

        let mut config = launch_config_for_cli_path(&hdp_path).expect("hdp config");
        let icon = resolve_and_apply_launch_identity(&mut config).expect("hdp icon");
        assert_eq!(config.window_title, "Winter Archive");
        assert_eq!(config.storage_namespace, "winter-archive");
        assert_eq!((icon.width, icon.height), (8, 6));
        assert_eq!(&icon.rgba[..4], &[200, 100, 50, 255]);

        // Also test direct archive resolution used by Launcher launches.
        let archive = Archive::open(&hdp_path).unwrap();
        let identity = resolve_hdp_identity(&archive);
        assert_eq!(identity.window_title(), "Winter Archive");
        assert_eq!(
            identity.sanitized_storage_namespace().as_deref(),
            Some("winter-archive")
        );
        assert_eq!(identity.icon, Some(icon));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn decode_window_icon_rgba_validates_png_and_rejects_oversized_or_corrupt_bytes() {
        let png = make_png_bytes(2, 3, [1, 2, 3, 255]);
        let decoded = decode_window_icon_rgba(&png).expect("valid PNG decodes");
        assert_eq!((decoded.width, decoded.height), (2, 3));
        assert_eq!(decoded.rgba.len(), 2 * 3 * 4);
        assert_eq!(&decoded.rgba[..4], &[1, 2, 3, 255]);

        assert!(decode_window_icon_rgba(&[]).is_err());
        assert!(decode_window_icon_rgba(b"not-a-valid-image").is_err());

        let oversized = vec![0u8; MAX_ICON_FILE_BYTES + 1];
        assert!(decode_window_icon_rgba(&oversized).is_err());
    }

    #[test]
    fn launcher_return_resets_window_title_and_icon_state() {
        let mut world = World::new();
        let primary = world
            .spawn((
                Window {
                    title: "Hiraku".to_string(),
                    ..default()
                },
                PrimaryWindow,
            ))
            .id();
        world.insert_resource(WindowIconState::default());

        let icon = decode_window_icon_rgba(&make_png_bytes(4, 4, [9, 8, 7, 255])).unwrap();
        let identity = ProjectIdentity {
            name: Some("Novel One".to_string()),
            id: Some("novel_one".to_string()),
            icon: Some(icon.clone()),
        };

        apply_identity_to_world(&mut world, &identity);
        assert_eq!(world.get::<Window>(primary).unwrap().title, "Novel One");
        {
            let state = world.resource::<WindowIconState>();
            assert_eq!(state.desired, Some(icon));
            assert!(state.pending_apply);
        }

        // Pretend the desktop icon was synchronized, then return to launcher.
        world.resource_mut::<WindowIconState>().pending_apply = false;
        crate::display::reset_window_for_launcher(&mut world);

        assert_eq!(world.get::<Window>(primary).unwrap().title, "Hiraku");
        let state = world.resource::<WindowIconState>();
        assert!(state.desired.is_none());
        assert!(
            state.pending_apply,
            "returning from a game with a custom icon must mark the cleared icon pending_apply"
        );
    }
}
