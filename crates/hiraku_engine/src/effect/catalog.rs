//! Project-authored custom effect shaders loaded from `effectsDir` (`*.effect.hson` + `.wesl`).
use std::collections::BTreeMap;

use bevy::prelude::*;
use bevy::render::render_resource::ShaderType;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::effect::program::{EffectInstance, EffectShader, LayerEffectShaders};
use crate::render::camera::WorldCamera;
use crate::state::SceneSharedState;
use crate::script::story::CameraEffectScope;
use crate::vfs::{HdpVfs, VfsError};

/// Standard uniform block shared by all script-invoked custom `.wesl` effect shaders
/// at `@group(EFFECT_BINDING_GROUP) @binding(7)`.
#[derive(Clone, Copy, Debug, PartialEq, ShaderType)]
pub struct CustomEffectUniform {
    pub p0: Vec4,
    pub p1: Vec4,
    pub p2: Vec4,
    /// `(elapsed_seconds, strength, canvas_width, canvas_height)`.
    pub timing: Vec4,
}

/// Serializable runtime state for a custom shader attached to a layer or picture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomEffectState {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p0: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p1: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p2: Option<[f32; 4]>,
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
        for bank in [self.p0, self.p1, self.p2].into_iter().flatten() {
            if !bank.into_iter().all(f32::is_finite) {
                return Err("shader effect parameters must be finite");
            }
        }
        Ok(())
    }

    pub fn uniform(&self, defaults: [f32; 12], canvas_size: Vec2) -> CustomEffectUniform {
        let p0 = self
            .p0
            .unwrap_or([defaults[0], defaults[1], defaults[2], defaults[3]]);
        let p1 = self
            .p1
            .unwrap_or([defaults[4], defaults[5], defaults[6], defaults[7]]);
        let p2 = self
            .p2
            .unwrap_or([defaults[8], defaults[9], defaults[10], defaults[11]]);
        CustomEffectUniform {
            p0: Vec4::from_array(p0),
            p1: Vec4::from_array(p1),
            p2: Vec4::from_array(p2),
            timing: Vec4::new(
                self.elapsed,
                self.strength,
                canvas_size.x.max(1.0),
                canvas_size.y.max(1.0),
            ),
        }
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
    pub defaults: [f32; 12],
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
        let defaults = def.defaults;
        let shader = self
            .compiled
            .entry(state.id.clone())
            .or_insert_with(|| EffectShader::from_wesl(shaders, def.shader_source.clone()))
            .clone();
        let uniform = state.uniform(defaults, canvas_size);
        shader.instance(&uniform).ok()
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
    defaults: Vec<f32>,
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
        if file.defaults.len() > 12 || !file.defaults.iter().all(|v| v.is_finite()) {
            return Err(EffectCatalogError::Data {
                path: descriptor_path,
                message: "`defaults` must contain at most 12 finite numbers".into(),
            });
        }
        let mut defaults = [0.0_f32; 12];
        for (dst, src) in defaults.iter_mut().zip(file.defaults.iter().copied()) {
            *dst = src;
        }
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
                defaults,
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

    #[test]
    fn custom_effect_state_merges_defaults_and_overrides_banks() {
        let defaults = [
            0.5, 0.5, 0.02, 24.0, 6.0, 1.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        ];
        let state = CustomEffectState {
            id: "ripple".into(),
            p0: Some([0.25, 0.75, 0.05, 32.0]),
            p1: None,
            p2: None,
            strength: 0.8,
            elapsed: 1.5,
        };
        assert!(state.validate().is_ok());
        let u = state.uniform(defaults, Vec2::new(1920.0, 1080.0));
        assert_eq!(u.p0, Vec4::new(0.25, 0.75, 0.05, 32.0));
        assert_eq!(u.p1, Vec4::new(6.0, 1.2, 0.0, 0.0));
        assert_eq!(u.timing, Vec4::new(1.5, 0.8, 1920.0, 1080.0));
    }

    #[test]
    fn layer_shader_settings_round_trip_in_scene_snapshot() {
        let mut scene = crate::state::SceneSnapshot::default();
        scene.layer_shaders.scene = Some(CustomEffectState {
            id: "invert".into(),
            p0: Some([0.1, 1.02, 0.005, 0.0]),
            p1: None,
            p2: None,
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
            effects.join("invert.effect.hson"),
            r#".{ name: "invert", shader: "invert.wesl", defaults: [0.25, 1.0, 0.0, 0.0] }"#,
        )
        .unwrap();
        std::fs::write(
            effects.join("invert.wesl"),
            "import constants::EFFECT_BINDING_GROUP;\n// fixture\n",
        )
        .unwrap();
        let vfs = HdpVfs::new_with_config(&dir, "settings.hson", "startup.hks");
        let mut catalog = load_effect_catalog(&vfs).expect("load effect catalog");
        let def = catalog.get("invert").expect("invert effect registered");
        assert_eq!(def.defaults[0], 0.25);
        assert_eq!(def.defaults[1], 1.0);
        let mut shaders = Assets::<Shader>::default();
        let state = CustomEffectState {
            id: "invert".into(),
            p0: None,
            p1: None,
            p2: None,
            strength: 0.5,
            elapsed: 1.0,
        };
        let instance = catalog
            .instantiate(&state, Vec2::new(1920.0, 1080.0), &mut shaders)
            .expect("instantiate shader");
        assert!(shaders.contains(instance.shader.source()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
