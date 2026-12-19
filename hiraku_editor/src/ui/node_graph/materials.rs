use bevy::prelude::*;
use bevy::reflect::TypePath;
use bevy::render::render_resource::AsBindGroup;
use bevy::shader::ShaderRef;
use crate::theme::{color_to_linear_vec4, colors};
use super::MAX_WIRE_OCCLUDERS;
use super::components::GraphGridSurface;

#[derive(AsBindGroup, Asset, TypePath, Debug, Clone)]
pub struct ConnectionMaterial {
    #[uniform(0)]
    pub p0: Vec2,
    #[uniform(0)]
    pub p1: Vec2,
    #[uniform(0)]
    pub p2: Vec2,
    #[uniform(0)]
    pub p3: Vec2,
    #[uniform(0)]
    pub color: Vec4,
    #[uniform(0)]
    pub width: f32,
    #[uniform(0)]
    pub feather: f32,
    #[uniform(0)]
    pub dash_count: f32,
    #[uniform(0)]
    pub dash_ratio: f32,
    #[uniform(0)]
    pub dash_offset: f32,
    #[uniform(0)]
    pub fade_end: f32,
    #[uniform(0)]
    pub occluder_count: f32,
    #[uniform(0)]
    pub occluder_fade: f32,
    #[uniform(0)]
    pub occluder_extra: Vec4,
    #[uniform(0)]
    pub occluders: [Vec4; MAX_WIRE_OCCLUDERS],
}

impl Default for ConnectionMaterial {
    fn default() -> Self {
        Self {
            p0: Vec2::ZERO,
            p1: Vec2::ZERO,
            p2: Vec2::ZERO,
            p3: Vec2::ZERO,
            color: color_to_linear_vec4(colors::WIRE_DIRECT),
            width: 2.2,
            feather: 1.0,
            dash_count: 0.0,
            dash_ratio: 0.55,
            dash_offset: 0.0,
            fade_end: 0.0,
            occluder_count: 0.0,
            occluder_fade: 36.0,
            occluder_extra: Vec4::new(0.0, 36.0, 0.0, 0.0),
            occluders: [Vec4::ZERO; MAX_WIRE_OCCLUDERS],
        }
    }
}

impl UiMaterial for ConnectionMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://hiraku_editor/shaders/connection.wesl".into()
    }
}

#[derive(AsBindGroup, Asset, TypePath, Debug, Clone)]
pub struct GraphGridMaterial {
    #[uniform(0)]
    pub offset: Vec2,
    #[uniform(0)]
    pub zoom: f32,
    #[uniform(0)]
    pub spacing: f32,
    #[uniform(0)]
    pub bg_color: Vec4,
    #[uniform(0)]
    pub minor_color: Vec4,
    #[uniform(0)]
    pub major_color: Vec4,
}

impl Default for GraphGridMaterial {
    fn default() -> Self {
        Self {
            offset: Vec2::ZERO,
            zoom: 1.0,
            spacing: 24.0,
            bg_color: color_to_linear_vec4(colors::GRAPH_BG),
            minor_color: color_to_linear_vec4(colors::GRAPH_GRID_MINOR),
            major_color: color_to_linear_vec4(colors::GRAPH_GRID_MAJOR),
        }
    }
}

impl UiMaterial for GraphGridMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://hiraku_editor/shaders/graph_grid.wesl".into()
    }
}

pub(super) fn ensure_grid_material(
    q_grid: Query<Entity, (With<GraphGridSurface>, Without<MaterialNode<GraphGridMaterial>>)>,
    mut materials: ResMut<Assets<GraphGridMaterial>>,
    mut commands: Commands,
) {
    for entity in &q_grid {
        let handle = materials.add(GraphGridMaterial::default());
        commands.entity(entity).insert(MaterialNode(handle));
    }
}
