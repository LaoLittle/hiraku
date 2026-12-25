//! Text-only skip freezes the presented world, not the script, transition graph or UI.
use bevy::{core_pipeline::schedule::Core3d, prelude::*, render::{RenderApp,
    extract_resource::{ExtractResource, ExtractResourcePlugin},
    renderer::{RenderContext, ViewQuery}, view::ViewTarget}};
use crate::{effect::stage_composition::{FrozenStage, StageCompositionPass, StageUiBoundary},
    render::camera::WorldCamera, scene::playback::FastForward, script::story::{RuntimeGeneration, ScriptRuntimeState}};

#[derive(Default, Clone, Copy, PartialEq, Eq, Resource, ExtractResource)]
#[extract_app(RenderApp)]
struct Hold(Option<RuntimeGeneration>);

pub(crate) fn clear_world(world: &mut World) {
    if let Some(mut hold) = world.get_resource_mut::<Hold>() {
        *hold = Hold::default();
    }
}

pub(crate) fn install(app: &mut App) {
    if app.get_sub_app(RenderApp).is_none() { return; }
    app.init_resource::<Hold>().add_plugins(ExtractResourcePlugin::<Hold>::default())
        .add_systems(PostUpdate, publish.in_set(crate::HirakuRuntimeSystems));
    app.sub_app_mut(RenderApp).add_systems(Core3d, freeze.after(StageCompositionPass).before(StageUiBoundary));
}

fn publish(pacing: Res<FastForward>, runtime: Res<ScriptRuntimeState>, mut hold: ResMut<Hold>) {
    hold.set_if_neq(Hold((pacing.text_only && !runtime.restore_pending && !runtime.is_failed())
        .then(|| runtime.generation())));
}

fn freeze(view: ViewQuery<(Entity, &ViewTarget), With<WorldCamera>>, hold: Res<Hold>, mut ctx: RenderContext,
    mut frozen: Local<Option<(RuntimeGeneration, Entity, FrozenStage)>>) {
    let Some(generation) = hold.0 else { *frozen = None; return };
    let (entity, target) = view.into_inner();
    if let Some((owner, camera, image)) = frozen.as_ref() && (*owner, *camera) == (generation, entity)
        && image.hold(target, &mut ctx).is_ok() { return; }
    // A resized canvas or a new story starts a fresh capture; never reuse pixels across sessions.
    *frozen = match FrozenStage::capture(target, &mut ctx) {
        Ok(image) => Some((generation, entity, image)),
        Err(error) => { error_once!("text-only skip cannot freeze stage: {error}"); None }
    };
}
