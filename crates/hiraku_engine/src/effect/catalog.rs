//! Project-authored custom effect shaders loaded from `effectsDir` (`*.effect.hson` + `.wesl`).
use std::collections::{BTreeMap, BTreeSet};

use bevy::prelude::*;
use hiraku_script::hson::HsonValue;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::effect::program::{EffectInstance, EffectShader, EffectUniform, LayerEffectShaders};
use crate::effect::std140::{
    MAX_EFFECT_PARAM_BYTES, TIMING_HEADER_BYTES, encode_hson_effect_params,
    is_valid_layout_fingerprint,
};
use crate::render::camera::WorldCamera;
use crate::state::SceneSharedState;
use crate::script::story::CameraEffectScope;
use crate::vfs::{HdpVfs, VfsError};

/// Serializable runtime state for a custom shader attached to a layer or picture.
///
/// Every custom shader declares `@group(EFFECT_BINDING_GROUP) @binding(7) var<uniform> fx: MyUniform;`
/// where offset `0..16` is the engine-managed `timing: vec4<f32>`
/// (`(elapsed_seconds, strength, canvas_width, canvas_height)`), followed immediately at offset `16`
/// by the `std140`-encoded user parameter bytes (`params` or effect `default_params`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomEffectState {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params_layout: Option<String>,
    #[serde(default = "default_strength")]
    pub strength: f32,
    #[serde(default)]
    pub elapsed: f32,
}

fn default_strength() -> f32 {
    1.0
}

impl CustomEffectState {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.id.trim().is_empty() {
            return Err("shader effect id must not be empty");
        }
        if !self.strength.is_finite() || !(0.0..=1.0).contains(&self.strength) {
            return Err("shader effect strength must be finite and in 0..=1");
        }
        if !self.elapsed.is_finite() || self.elapsed < 0.0 {
            return Err("shader effect elapsed time must be finite and non-negative");
        }
        if let Some(params) = &self.params
            && params.len() > MAX_EFFECT_PARAM_BYTES
        {
            return Err("shader effect parameters exceed maximum uniform size");
        }
        // Legacy saves may carry parameters without a fingerprint. Only the
        // catalog can decide whether that override is safe for the shader.
        if let Some(fp) = &self.params_layout {
            if self.params.is_none() {
                return Err("shader effect parameter layout requires parameters");
            }
            if !is_valid_layout_fingerprint(fp) {
                return Err("invalid shader effect parameter layout fingerprint");
            }
        }
        Ok(())
    }

    pub fn build_uniform(&self, default_params: &[u8], canvas_size: Vec2) -> EffectUniform {
        self.build_uniform_with_params(
            self.params.as_deref().unwrap_or(default_params),
            canvas_size,
        )
    }

    pub fn build_uniform_with_params(&self, user_bytes: &[u8], canvas_size: Vec2) -> EffectUniform {
        let mut bytes = Vec::with_capacity(TIMING_HEADER_BYTES + user_bytes.len());
        for component in [
            self.elapsed,
            self.strength,
            canvas_size.x.max(1.0),
            canvas_size.y.max(1.0),
        ] {
            bytes.extend_from_slice(&component.to_le_bytes());
        }
        bytes.extend_from_slice(user_bytes);
        EffectUniform::from_bytes(bytes)
    }
}

/// Serializable per-scope custom layer shader assignments stored in `SceneSnapshot`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LayerShaderSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<CustomEffectState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<CustomEffectState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<CustomEffectState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<CustomEffectState>,
}

impl LayerShaderSettings {
    pub fn validate(&self) -> Result<(), &'static str> {
        for slot in [&self.background, &self.scene, &self.ui, &self.canvas] {
            if let Some(effect) = slot {
                effect.validate()?;
            }
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.background.is_none()
            && self.scene.is_none()
            && self.ui.is_none()
            && self.canvas.is_none()
    }

    pub fn layer_mut(&mut self, scope: CameraEffectScope) -> &mut Option<CustomEffectState> {
        match scope {
            CameraEffectScope::Background => &mut self.background,
            CameraEffectScope::World => &mut self.scene,
            CameraEffectScope::Ui => &mut self.ui,
            CameraEffectScope::Canvas => &mut self.canvas,
        }
    }

    pub fn advance(&mut self, delta: f32) -> bool {
        let mut active = false;
        for slot in [
            &mut self.background,
            &mut self.scene,
            &mut self.ui,
            &mut self.canvas,
        ] {
            if let Some(effect) = slot {
                effect.elapsed += delta;
                active = true;
            }
        }
        active
    }
}

#[derive(Clone, Debug)]
pub struct EffectDefinition {
    pub name: String,
    pub shader_path: String,
    pub shader_source: String,
    pub default_params: Vec<u8>,
    pub default_params_layout: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Error)]
pub enum EffectParamLayoutError {
    #[error("effect {effect_id} has no parameter layout fingerprint, expected {expected_layout}")]
    MissingLayoutFingerprint {
        effect_id: String,
        expected_layout: String,
    },
    #[error(
        "effect {effect_id} parameter layout mismatch, expected {expected_layout} ({expected_bytes} bytes), got {actual_layout} ({actual_bytes} bytes)"
    )]
    LayoutMismatch {
        effect_id: String,
        expected_layout: String,
        actual_layout: String,
        expected_bytes: usize,
        actual_bytes: usize,
    },
}

impl EffectDefinition {
    pub fn resolve_params<'a>(
        &'a self,
        state: &'a CustomEffectState,
    ) -> Result<&'a [u8], EffectParamLayoutError> {
        let Some(bytes) = state.params.as_deref() else {
            return Ok(&self.default_params);
        };
        let Some(expected) = &self.default_params_layout else {
            return Ok(bytes);
        };
        let Some(actual) = &state.params_layout else {
            return Err(EffectParamLayoutError::MissingLayoutFingerprint {
                effect_id: state.id.clone(),
                expected_layout: expected.clone(),
            });
        };
        if actual != expected || bytes.len() != self.default_params.len() {
            return Err(EffectParamLayoutError::LayoutMismatch {
                effect_id: state.id.clone(),
                expected_layout: expected.clone(),
                actual_layout: actual.clone(),
                expected_bytes: self.default_params.len(),
                actual_bytes: bytes.len(),
            });
        }
        Ok(bytes)
    }
}

#[derive(Resource, Default, Clone, Debug)]
pub struct EffectCatalog {
    definitions: BTreeMap<String, EffectDefinition>,
    compiled: BTreeMap<String, EffectShader>,
    warned_param_mismatches: BTreeSet<EffectParamLayoutError>,
}

impl EffectCatalog {
    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.definitions.contains_key(id)
    }

    pub fn get(&self, id: &str) -> Option<&EffectDefinition> {
        self.definitions.get(id)
    }

    /// Check the parameter contract when a definition is available.
    pub fn validate_state(&self, state: &CustomEffectState) -> Result<(), EffectParamLayoutError> {
        if let Some(def) = self.get(&state.id) {
            def.resolve_params(state)?;
        }
        Ok(())
    }

    /// Compiles and caches all loaded project `.wesl` sources in `Assets<Shader>`.
    pub fn register_shaders(&mut self, shaders: &mut Assets<Shader>) {
        for (name, def) in &self.definitions {
            self.compiled
                .entry(name.clone())
                .or_insert_with(|| EffectShader::from_wesl(shaders, def.shader_source.clone()));
        }
    }

    /// Instantiates a live `EffectInstance` for `state`, compiling the shader on demand if needed.
    pub fn instantiate(
        &mut self,
        state: &CustomEffectState,
        canvas_size: Vec2,
        shaders: &mut Assets<Shader>,
    ) -> Option<EffectInstance> {
        let def = self.definitions.get(&state.id)?;
        let shader = self
            .compiled
            .entry(state.id.clone())
            .or_insert_with(|| EffectShader::from_wesl(shaders, def.shader_source.clone()))
            .clone();
        let user_bytes = match def.resolve_params(state) {
            Ok(bytes) => bytes,
            Err(err) => {
                if self.warned_param_mismatches.insert(err.clone()) {
                    warn!("{err}, using effect defaults");
                }
                &def.default_params
            }
        };
        let uniform = state.build_uniform_with_params(user_bytes, canvas_size);
        Some(EffectInstance { shader, uniform })
    }
}

#[derive(Debug, Error)]
pub(crate) enum EffectCatalogError {
    #[error("{0}")]
    Vfs(#[from] VfsError),
    #[error("invalid effect descriptor `{path}`: {message}")]
    Data { path: String, message: String },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EffectFile {
    #[serde(default)]
    name: Option<String>,
    shader: String,
    #[serde(default)]
    defaults: Option<HsonValue>,
}

pub(crate) fn load_effect_catalog(vfs: &HdpVfs) -> Result<EffectCatalog, EffectCatalogError> {
    let directory = vfs.load_effects_dir_path()?;
    let mut descriptor_paths = match vfs.list_files_recursive(&directory) {
        Ok(paths) => paths,
        Err(VfsError::NotFound(_)) => return Ok(EffectCatalog::default()),
        Err(error) => return Err(error.into()),
    };
    descriptor_paths.retain(|path| path.ends_with(".effect.hson"));
    descriptor_paths.sort();

    let mut definitions = BTreeMap::new();
    for descriptor_path in descriptor_paths {
        let source = vfs.read_text(&descriptor_path)?;
        let file: EffectFile =
            hiraku_script::hson::from_str(&source).map_err(|error| EffectCatalogError::Data {
                path: descriptor_path.clone(),
                message: error.render_with_options(
                    &descriptor_path,
                    &source,
                    hiraku_script::RenderOptions::terminal(),
                ),
            })?;
        let name = match file.name {
            Some(explicit) if !explicit.trim().is_empty() => explicit.trim().to_owned(),
            Some(_) => {
                return Err(EffectCatalogError::Data {
                    path: descriptor_path,
                    message: "`name` must not be empty".into(),
                });
            }
            None => default_effect_name(&directory, &descriptor_path),
        };
        if file.shader.trim().is_empty() {
            return Err(EffectCatalogError::Data {
                path: descriptor_path,
                message: "`shader` must not be empty".into(),
            });
        }
        let (default_params, default_params_layout) = match file.defaults {
            Some(defaults) => {
                let encoded = encode_hson_effect_params(&defaults).map_err(|error| {
                    EffectCatalogError::Data {
                        path: descriptor_path.clone(),
                        message: format!("invalid `defaults`: {error}"),
                    }
                })?;
                (encoded.bytes, Some(encoded.layout_fingerprint))
            }
            None => (Vec::new(), None),
        };
        let shader_path = vfs.resolve_path(Some(&descriptor_path), &file.shader);
        let shader_source = vfs.read_text(&shader_path)?;
        if definitions.contains_key(&name) {
            return Err(EffectCatalogError::Data {
                path: descriptor_path,
                message: format!("duplicate effect name `{name}`"),
            });
        }
        definitions.insert(
            name.clone(),
            EffectDefinition {
                name,
                shader_path,
                shader_source,
                default_params,
                default_params_layout,
            },
        );
    }

    Ok(EffectCatalog {
        definitions,
        compiled: BTreeMap::new(),
        warned_param_mismatches: BTreeSet::new(),
    })
}

fn default_effect_name(directory: &str, descriptor_path: &str) -> String {
    let stripped = descriptor_path
        .strip_prefix(directory)
        .unwrap_or(descriptor_path)
        .trim_start_matches('/');
    stripped
        .strip_suffix(".effect.hson")
        .unwrap_or(stripped)
        .to_owned()
}

/// Advances active layer custom shaders on the story clock and synchronizes
/// `LayerEffectShaders` on the world camera.
pub(crate) fn sync_layer_shaders(
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    canvas: crate::display::SceneCanvas,
    mut redraw: crate::redraw::Redraw,
    mut shared: Option<ResMut<SceneSharedState>>,
    mut catalog: Option<ResMut<EffectCatalog>>,
    mut shaders: Option<ResMut<Assets<Shader>>>,
    mut cameras: Query<(Entity, Option<&mut LayerEffectShaders>), With<WorldCamera>>,
) {
    let Some(shared) = shared.as_mut() else {
        return;
    };
    let active = shared.0.layer_shaders.advance(time.delta_secs());
    if active {
        redraw.request();
    }
    let size = canvas
        .output_size()
        .map_or(Vec2::new(1920.0, 1080.0), |s| s.as_vec2())
        .max(Vec2::ONE);

    let next = if shared.0.layer_shaders.is_empty() {
        None
    } else if let (Some(catalog), Some(shaders)) = (catalog.as_deref_mut(), shaders.as_deref_mut()) {
        let resolved = LayerEffectShaders {
            background: shared
                .0
                .layer_shaders
                .background
                .as_ref()
                .and_then(|s| catalog.instantiate(s, size, shaders)),
            scene: shared
                .0
                .layer_shaders
                .scene
                .as_ref()
                .and_then(|s| catalog.instantiate(s, size, shaders)),
            ui: shared
                .0
                .layer_shaders
                .ui
                .as_ref()
                .and_then(|s| catalog.instantiate(s, size, shaders)),
            canvas: shared
                .0
                .layer_shaders
                .canvas
                .as_ref()
                .and_then(|s| catalog.instantiate(s, size, shaders)),
        };
        if resolved.background.is_some()
            || resolved.scene.is_some()
            || resolved.ui.is_some()
            || resolved.canvas.is_some()
        {
            Some(resolved)
        } else {
            None
        }
    } else {
        None
    };

    for (entity, existing) in &mut cameras {
        match (&next, existing) {
            (Some(resolved), Some(mut current)) => {
                *current = resolved.clone();
            }
            (Some(resolved), None) => {
                commands.entity(entity).try_insert(resolved.clone());
            }
            (None, Some(_)) => {
                commands.entity(entity).try_remove::<LayerEffectShaders>();
            }
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_f32(bytes: &[u8], offset: usize) -> f32 {
        f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    fn ripple_state(params: &str) -> CustomEffectState {
        let encoded =
            encode_hson_effect_params(&hiraku_script::hson::parse(params).unwrap()).unwrap();
        CustomEffectState {
            id: "ripple".into(),
            params: Some(encoded.bytes),
            params_layout: Some(encoded.layout_fingerprint),
            strength: 0.8,
            elapsed: 1.5,
        }
    }

    fn ripple_catalog(defaults: &str) -> EffectCatalog {
        let state = ripple_state(defaults);
        let mut catalog = EffectCatalog::default();
        catalog.definitions.insert(
            state.id.clone(),
            EffectDefinition {
                name: state.id,
                shader_path: "ripple.wesl".into(),
                shader_source: "// fixture".into(),
                default_params: state.params.unwrap(),
                default_params_layout: state.params_layout,
            },
        );
        catalog
    }

    fn instantiate(catalog: &mut EffectCatalog, state: &CustomEffectState) -> EffectUniform {
        catalog
            .instantiate(state, Vec2::new(1920.0, 1080.0), &mut Assets::default())
            .expect("instantiate ripple")
            .uniform
    }

    #[test]
    fn custom_effect_state_builds_timing_header_and_params_with_fallback() {
        let mut catalog = ripple_catalog(".{ center: (0.5, 0.5), amp: 0.02, freq: 24.0 }");
        let state = ripple_state(".{ center: (0.25, 0.75), amp: 0.05, freq: 32.0 }");
        let defaults = catalog.get(&state.id).unwrap().default_params.clone();
        let with_defaults = CustomEffectState {
            params: None,
            params_layout: None,
            ..state.clone()
        };
        assert!(with_defaults.validate().is_ok());
        let u_default = instantiate(&mut catalog, &with_defaults);
        assert_eq!(u_default.bytes().len(), 32);
        assert_eq!(read_f32(u_default.bytes(), 0), 1.5);
        assert_eq!(read_f32(u_default.bytes(), 4), 0.8);
        assert_eq!(read_f32(u_default.bytes(), 8), 1920.0);
        assert_eq!(read_f32(u_default.bytes(), 12), 1080.0);
        assert_eq!(
            &u_default.bytes()[TIMING_HEADER_BYTES..],
            defaults.as_slice()
        );

        state.validate().unwrap();
        catalog.validate_state(&state).unwrap();
        let def = catalog.get(&state.id).unwrap();
        let params = state.params.as_deref().unwrap();
        assert_ne!(params, defaults.as_slice());
        assert_eq!(def.resolve_params(&state).unwrap(), params);
        let uniform = instantiate(&mut catalog, &state);
        assert_eq!(&uniform.bytes()[TIMING_HEADER_BYTES..], params);
        assert_eq!(
            uniform,
            state.build_uniform(&defaults, Vec2::new(1920.0, 1080.0))
        );
    }

    #[test]
    fn changed_layout_or_byte_count_rejects_override_and_uploads_defaults() {
        let mut catalog = ripple_catalog(".{ amp: 0.02, freq: 24.0, count: 1.0 }");
        let mut wrong_size = ripple_state(".{ amp: 0.5, freq: 8.0, count: 2.0 }");
        wrong_size.params.as_mut().unwrap().resize(32, 0);
        let swapped = ripple_state(".{ freq: 8.0, amp: 0.5, count: 2.0 }");
        let retyped = ripple_state(".{ amp: 0.5, freq: 8.0, count: 2 }");
        let def = catalog.get("ripple").unwrap();
        assert_eq!(wrong_size.params_layout, def.default_params_layout);
        assert_ne!(swapped.params_layout, def.default_params_layout);
        assert_ne!(retyped.params_layout, def.default_params_layout);
        for (state, actual_bytes) in [(swapped, 16), (retyped, 16), (wrong_size, 32)] {
            let def = catalog.get(&state.id).unwrap();
            let defaults = def.default_params.clone();
            let expected_layout = def.default_params_layout.clone().unwrap();
            let actual_layout = state.params_layout.clone().unwrap();
            let error = EffectParamLayoutError::LayoutMismatch {
                effect_id: state.id.clone(),
                expected_layout,
                actual_layout,
                expected_bytes: 16,
                actual_bytes,
            };
            assert_eq!(def.resolve_params(&state), Err(error.clone()));
            assert_eq!(catalog.validate_state(&state), Err(error));
            let uniform = instantiate(&mut catalog, &state);
            assert_eq!(&uniform.bytes()[TIMING_HEADER_BYTES..], defaults.as_slice());
        }
    }

    #[test]
    fn legacy_unfingerprinted_params_decode_but_require_fallback_with_a_schema() {
        let mut scene = crate::state::SceneSnapshot::default();
        let mut legacy = ripple_state(".{ amp: 0.5 }");
        legacy.params_layout = None; // Omitted on the wire, as in v0.3.
        scene.layer_shaders.scene = Some(legacy.clone());
        let decoded = crate::storage::roundtrip_scene(&scene).unwrap();
        let state = decoded.layer_shaders.scene.clone().unwrap();
        assert_eq!(state, legacy);
        state.validate().unwrap();

        let mut catalog = ripple_catalog(".{ amp: 0.02 }");
        let def = catalog.get(&state.id).unwrap();
        let defaults = def.default_params.clone();
        let error = EffectParamLayoutError::MissingLayoutFingerprint {
            effect_id: state.id.clone(),
            expected_layout: def.default_params_layout.clone().unwrap(),
        };
        assert_eq!(def.resolve_params(&state), Err(error.clone()));
        assert_eq!(catalog.validate_state(&state), Err(error));
        let uniform = instantiate(&mut catalog, &state);
        assert_eq!(&uniform.bytes()[TIMING_HEADER_BYTES..], defaults.as_slice());

        let def = catalog.definitions.get_mut(&state.id).unwrap();
        def.default_params.clear();
        def.default_params_layout = None;
        assert_eq!(
            def.resolve_params(&state).unwrap(),
            state.params.as_deref().unwrap()
        );
        catalog.validate_state(&state).unwrap();
    }

    #[test]
    fn mismatch_warning_is_deduplicated_per_distinct_error() {
        let mut catalog = ripple_catalog(".{ amp: 0.02, freq: 24.0 }");
        let defaults = catalog.get("ripple").unwrap().default_params.clone();
        let swapped = ripple_state(".{ freq: 24.0, amp: 0.02 }");
        let mut legacy = ripple_state(".{ amp: 0.5, freq: 12.0 }");
        legacy.params_layout = None;

        for _ in 0..5 {
            let uniform = instantiate(&mut catalog, &swapped);
            assert_eq!(&uniform.bytes()[TIMING_HEADER_BYTES..], defaults.as_slice());
        }
        assert_eq!(catalog.warned_param_mismatches.len(), 1);

        for _ in 0..5 {
            let uniform = instantiate(&mut catalog, &legacy);
            assert_eq!(&uniform.bytes()[TIMING_HEADER_BYTES..], defaults.as_slice());
        }
        assert_eq!(catalog.warned_param_mismatches.len(), 2);
    }

    #[test]
    fn layer_shader_settings_round_trip_in_scene_snapshot() {
        let mut scene = crate::state::SceneSnapshot::default();
        let state = ripple_state(".{ center: (0.1, 0.2), amp: 0.005, freq: 18.0 }");
        scene.layer_shaders.scene = Some(state.clone());
        let decoded = crate::storage::roundtrip_scene(&scene).expect("valid snapshot");
        assert_eq!(decoded.layer_shaders, scene.layer_shaders);
        assert!(decoded.layer_shaders.validate().is_ok());

        for invalid in [
            CustomEffectState {
                params_layout: Some("v1:bad".into()),
                ..state.clone()
            },
            CustomEffectState {
                params: Some(vec![0; MAX_EFFECT_PARAM_BYTES + 1]),
                ..state.clone()
            },
            CustomEffectState {
                params: None,
                ..state
            },
        ] {
            assert!(invalid.validate().is_err());
            scene.layer_shaders.scene = Some(invalid);
            assert!(crate::storage::roundtrip_scene(&scene).is_err());
        }
    }

    #[test]
    fn scene_decode_validates_picture_shaders_including_outgoing_layers() {
        use crate::scene::pictures::{PictureCommand, apply_picture_command};

        let mut scene = crate::state::SceneSnapshot::default();
        apply_picture_command(
            &mut scene.pictures,
            PictureCommand::Show {
                id: "glow".into(),
                path: "fx/glow".into(),
                shader: Some(ripple_state(".{ amp: 0.5 }")),
                view: Default::default(),
                ease: Default::default(),
                blend_mode: Default::default(),
                screen_space: false,
                replace: false,
                dissolve: None,
                video: None,
                post_process: None,
                size: None,
                slice: None,
                color: None,
                rect: None,
                position: [0.0; 2],
                scale: [1.0; 2],
                rotation: 0.0,
                layer: 0.0,
                seconds: 0.0,
            },
        )
        .unwrap();
        let decoded = crate::storage::roundtrip_scene(&scene).unwrap();
        assert_eq!(decoded.pictures, scene.pictures);
        for depth in 0..=2 {
            let mut picture = decoded.pictures["glow"].clone();
            picture.shader.as_mut().unwrap().params_layout = Some("bad".into());
            for _ in 0..depth {
                let mut parent = decoded.pictures["glow"].clone();
                parent.previous.push(picture);
                picture = parent;
            }
            scene.pictures.insert("glow".into(), picture);
            assert!(crate::storage::roundtrip_scene(&scene).is_err());
        }
    }

    #[test]
    fn effect_catalog_loads_manifests_and_wesl_sources_from_vfs() {
        let dir = std::env::temp_dir().join(format!("hiraku_fx_test_{}", uuid::Uuid::new_v4()));
        let effects = dir.join("effects");
        std::fs::create_dir_all(&effects).unwrap();
        std::fs::write(
            dir.join("settings.hson"),
            r#".{ startup: "startup.hks", effectsDir: "effects" }"#,
        )
        .unwrap();
        std::fs::write(
            effects.join("ripple.effect.hson"),
            r#".{ name: "ripple", shader: "ripple.wesl", defaults: .{ center: (0.5, 0.5), amp: 0.02, freq: 24.0 } }"#,
        )
        .unwrap();
        std::fs::write(
            effects.join("ripple.wesl"),
            "import constants::EFFECT_BINDING_GROUP;\n// fixture\n",
        )
        .unwrap();
        let vfs = HdpVfs::new_with_config(&dir, "settings.hson", "startup.hks");
        let mut catalog = load_effect_catalog(&vfs).expect("load effect catalog");
        let def = catalog.get("ripple").expect("ripple effect registered");
        assert_eq!(def.default_params.len(), 16);
        assert_eq!(
            def.default_params_layout,
            ripple_state(".{ center: (0.1, 0.2), amp: 0.005, freq: 18.0 }").params_layout
        );
        assert_eq!(read_f32(&def.default_params, 0), 0.5);
        assert_eq!(read_f32(&def.default_params, 4), 0.5);
        assert_eq!(read_f32(&def.default_params, 8), 0.02);
        assert_eq!(read_f32(&def.default_params, 12), 24.0);

        let mut shaders = Assets::<Shader>::default();
        let state = CustomEffectState {
            id: "ripple".into(),
            params: None,
            params_layout: None,
            strength: 0.5,
            elapsed: 1.0,
        };
        let instance = catalog
            .instantiate(&state, Vec2::new(1920.0, 1080.0), &mut shaders)
            .expect("instantiate shader");
        assert!(shaders.contains(instance.shader.source()));
        assert_eq!(instance.uniform.bytes().len(), 32);
        assert_eq!(read_f32(instance.uniform.bytes(), 0), 1.0);
        assert_eq!(read_f32(instance.uniform.bytes(), 4), 0.5);
        assert_eq!(read_f32(instance.uniform.bytes(), 16), 0.5);
        assert_eq!(read_f32(instance.uniform.bytes(), 24), 0.02);
        assert_eq!(read_f32(instance.uniform.bytes(), 28), 24.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
