//! Project-authored custom effect shaders loaded from `effectsDir` (`*.effect.hson` + `.wesl`).
use std::collections::BTreeMap;

use bevy::prelude::*;
use hiraku_script::hson::HsonValue;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::effect::program::{EffectInstance, EffectShader, EffectUniform, LayerEffectShaders};
use crate::effect::std140::{MAX_CUSTOM_UNIFORM_BYTES, encode_hson_value};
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
            && params.len() > MAX_CUSTOM_UNIFORM_BYTES
        {
            return Err("shader effect parameters exceed maximum uniform size");
        }
        Ok(())
    }

    pub fn build_uniform(&self, default_params: &[u8], canvas_size: Vec2) -> EffectUniform {
        let user_bytes = self.params.as_deref().unwrap_or(default_params);
        let mut bytes = Vec::with_capacity(16 + user_bytes.len());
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
}

#[derive(Resource, Default, Clone, Debug)]
pub struct EffectCatalog {
    definitions: BTreeMap<String, EffectDefinition>,
    compiled: BTreeMap<String, EffectShader>,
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
        let uniform = state.build_uniform(&def.default_params, canvas_size);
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
        let default_params = match file.defaults {
            Some(defaults) => encode_hson_value(&defaults).map_err(|error| {
                EffectCatalogError::Data {
                    path: descriptor_path.clone(),
                    message: format!("invalid `defaults`: {error}"),
                }
            })?,
            None => Vec::new(),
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
            },
        );
    }

    Ok(EffectCatalog {
        definitions,
        compiled: BTreeMap::new(),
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
                commands.entity(entity).insert(resolved.clone());
            }
            (None, Some(_)) => {
                commands.entity(entity).remove::<LayerEffectShaders>();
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

    #[test]
    fn custom_effect_state_builds_timing_header_and_params_with_fallback() {
        let defaults = encode_hson_value(
            &hiraku_script::hson::parse(".{ center: (0.5, 0.5), amp: 0.02, freq: 24.0 }")
                .expect("parse defaults"),
        )
        .expect("encode defaults");
        let override_params = encode_hson_value(
            &hiraku_script::hson::parse(".{ center: (0.25, 0.75), amp: 0.05, freq: 32.0 }")
                .expect("parse override"),
        )
        .expect("encode override");

        let with_defaults = CustomEffectState {
            id: "ripple".into(),
            params: None,
            strength: 0.8,
            elapsed: 1.5,
        };
        assert!(with_defaults.validate().is_ok());
        let u_default = with_defaults.build_uniform(&defaults, Vec2::new(1920.0, 1080.0));
        assert_eq!(u_default.bytes().len(), 32);
        assert_eq!(read_f32(u_default.bytes(), 0), 1.5);
        assert_eq!(read_f32(u_default.bytes(), 4), 0.8);
        assert_eq!(read_f32(u_default.bytes(), 8), 1920.0);
        assert_eq!(read_f32(u_default.bytes(), 12), 1080.0);
        assert_eq!(&u_default.bytes()[16..32], defaults.as_slice());

        let with_override = CustomEffectState {
            id: "ripple".into(),
            params: Some(override_params.clone()),
            strength: 0.8,
            elapsed: 1.5,
        };
        assert!(with_override.validate().is_ok());
        let u_override = with_override.build_uniform(&defaults, Vec2::new(1920.0, 1080.0));
        assert_eq!(&u_override.bytes()[16..32], override_params.as_slice());

        let oversized = CustomEffectState {
            id: "ripple".into(),
            params: Some(vec![0u8; MAX_CUSTOM_UNIFORM_BYTES + 1]),
            strength: 1.0,
            elapsed: 0.0,
        };
        assert!(oversized.validate().is_err());
    }

    #[test]
    fn layer_shader_settings_round_trip_in_scene_snapshot() {
        let params = encode_hson_value(
            &hiraku_script::hson::parse(".{ center: (0.1, 0.2), amp: 0.005, freq: 18.0 }")
                .expect("parse params"),
        )
        .expect("encode params");
        let mut scene = crate::state::SceneSnapshot::default();
        scene.layer_shaders.scene = Some(CustomEffectState {
            id: "invert".into(),
            params: Some(params),
            strength: 1.0,
            elapsed: 0.25,
        });
        let decoded = crate::storage::roundtrip_scene(&scene).expect("valid snapshot");
        assert_eq!(decoded.layer_shaders, scene.layer_shaders);
        assert!(decoded.layer_shaders.validate().is_ok());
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
        assert_eq!(read_f32(&def.default_params, 0), 0.5);
        assert_eq!(read_f32(&def.default_params, 4), 0.5);
        assert_eq!(read_f32(&def.default_params, 8), 0.02);
        assert_eq!(read_f32(&def.default_params, 12), 24.0);

        let mut shaders = Assets::<Shader>::default();
        let state = CustomEffectState {
            id: "ripple".into(),
            params: None,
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
