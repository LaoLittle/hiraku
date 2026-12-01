//! Opt-in GPU test: no window, audio device, story runner or profile. Read back
//! the camera's real final texture, downstream of the production Core3d pass.
use super::{CompositionGpu, CompositionGpuStatus as Status};
use crate::{effect::post_process::{PostProcessPlugin, PostProcessSettings}, render::camera::WorldCamera};
use bevy::{app::PluginsState, asset::RenderAssetUsages, camera::{CameraMainTextureUsages, RenderTarget, ScalingMode}, core_pipeline::tonemapping::Tonemapping, prelude::*, render::{gpu_readback::{Readback, ReadbackComplete}, render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages}, renderer::RenderAdapterInfo}, window::ExitCondition};
use std::time::{Duration, Instant};

const W: usize = 64; // RGBA row is exactly wgpu's 256-byte copy alignment.
const H: usize = 32;
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const GREEN: [u8; 3] = [0, 255, 0];
const WHITE: [u8; 3] = [255; 3];
const YELLOW: [u8; 3] = [255, 255, 0];
const CYAN: [u8; 3] = [0, 255, 255];

#[derive(Resource, Default)]
struct Frame(Vec<u8>);

fn expected(x: usize, y: usize, dest: bool) -> [u8; 3] {
    if y < 4 { if dest { CYAN } else { YELLOW } }
    else if (16..48).contains(&x) && (8..24).contains(&y) { if dest { GREEN } else { WHITE } }
    else if dest { BLUE } else { RED }
}

fn frame(app: &mut App, label: &str, status: Status, pixel: impl Fn(usize, usize) -> [u8; 3]) {
    // Readback events travel asynchronously from the render world, so discard
    // older frames until both the host receipt and all pixels agree.
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        app.update();
        let actual = app.world().resource::<CompositionGpu>().status();
        assert!(!matches!(actual, Status::Failed(_)), "{label}: {actual:?}");
        let bytes = &app.world().resource::<Frame>().0;
        let matches = bytes.chunks_exact(4).enumerate().filter(|(i, rgba)| {
            rgba[3] == 255 && rgba[..3].iter().zip(pixel(i % W, i / W)).all(|(a,b)| a.abs_diff(b) <= 2)
        }).count();
        if matches == W * H && bytes.len() == W * H * 4 && actual == status {
            eprintln!("{label}: {actual:?}, {matches}/{} pixels", W * H);
            return;
        }
        assert!(Instant::now() < deadline, "{label}: {actual:?}, {matches}/{} pixels; samples top/edge/center: {:?}", W*H,
            [0, 16*W+2, 16*W+32].map(|i| bytes.get(4*i..4*i+4)));
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
#[ignore = "requires a real graphics adapter; offscreen, no audio or window"]
fn stage_composition_gpu_pixels() {
    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
        .disable::<bevy::winit::WinitPlugin>()
        .disable::<bevy::audio::AudioPlugin>()
        .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>())
        .add_plugins((hiraku_sprite3d::Sprite3dPlugin, PostProcessPlugin)).init_resource::<Frame>();
    while app.plugins_state() == PluginsState::Adding { bevy::tasks::tick_global_task_pools_on_main_thread(); }
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    let adapter = world.resource::<RenderAdapterInfo>();
    eprintln!("stage pixel probe: {}, {:?}", adapter.name, adapter.backend);
    let mut target = Image::new_target_texture(W as u32, H as u32, TextureFormat::Rgba8UnormSrgb, None);
    target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = world.resource_mut::<Assets<Image>>().add(target);
    let mut projection = OrthographicProjection::default_3d();
    projection.scaling_mode = ScalingMode::FixedVertical { viewport_height: H as f32 };
    let camera = world.spawn((Camera3d::default(), Camera { clear_color: ClearColorConfig::Custom(Color::BLACK), ..default() },
        Projection::Orthographic(projection), Transform::from_xyz(0.,0.,10.), Msaa::Off, Tonemapping::None,
        bevy::core_pipeline::tonemapping::DebandDither::Disabled,
        WorldCamera, IsDefaultUiCamera, RenderTarget::Image(target.clone().into()), PostProcessSettings::default(),
        CameraMainTextureUsages::default().with(TextureUsages::COPY_DST))).id();
    let backdrop = world.resource_mut::<Assets<Mesh>>().add(Rectangle::new(W as f32, H as f32));
    let back_mat = world.resource_mut::<Assets<StandardMaterial>>().add(StandardMaterial {
        base_color: Color::srgb_u8(255,0,0), unlit: true, ..default()
    });
    world.spawn((Mesh3d(backdrop), MeshMaterial3d(back_mat.clone()), Transform::from_xyz(0.,0.,-1.)));
    let mesh = world.resource_mut::<Assets<Mesh>>().add(Rectangle::new(32.,16.));
    let mat = world.resource_mut::<Assets<StandardMaterial>>().add(StandardMaterial { base_color: Color::WHITE, unlit: true, ..default() });
    world.spawn((Mesh3d(mesh), MeshMaterial3d(mat.clone())));
    let ui = world.spawn((Node { width: percent(100), height: px(4), position_type: PositionType::Absolute, ..default() }, UiTargetCamera(camera), BackgroundColor(Color::srgb_u8(255,255,0)))).id();
    world.spawn(Readback::texture(target)).observe(|e: On<ReadbackComplete>, mut frame: ResMut<Frame>| { frame.0.clone_from(&e.data); });
    let mask = world.resource_mut::<Assets<Image>>().add(Image::new(Extent3d { width: W as u32, height: 1, depth_or_array_layers: 1 },
        TextureDimension::D2, (0..W).map(|x| ((x as f32 * 255.) / (W-1) as f32).round() as u8).collect(), TextureFormat::R8Unorm, RenderAssetUsages::default()));
    frame(&mut app, "source", Status::Idle, |x,y| expected(x,y,false));
    app.world_mut().resource_mut::<CompositionGpu>().capture();
    frame(&mut app, "capture", Status::Captured, |x,y| expected(x,y,false));
    let world = app.world_mut();
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&back_mat).unwrap().base_color = Color::srgb_u8(0,0,255);
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&mat).unwrap().base_color = Color::srgb_u8(0,255,0);
    world.get_mut::<BackgroundColor>(ui).unwrap().0 = Color::srgb_u8(0,255,255);
    frame(&mut app, "hold/live UI", Status::Captured, |x,y| if y < 4 { CYAN } else { expected(x,y,false) });
    app.world_mut().resource_mut::<CompositionGpu>().reveal(Some(mask), 0.25);
    frame(&mut app, "reveal start", Status::RevealReady, |x,y| if y < 4 { CYAN } else { expected(x,y,false) });
    app.world_mut().resource_mut::<CompositionGpu>().set_progress(0.5);
    frame(&mut app, "half soft wipe", Status::RevealReady, |x,y| {
        if y < 4 { return CYAN; }
        let threshold = (x as f32 * 255. / (W-1) as f32).round() / 255.;
        let t = ((0.625-threshold)/0.25).clamp(0.,1.);
        let weight = t*t*(3.-2.*t);
        let from = expected(x,y,false); let to = expected(x,y,true);
        std::array::from_fn(|i| {
            let lin = (from[i] as f32*(1.-weight)+to[i] as f32*weight)/255.;
            let srgb = if lin <= 0.0031308 {12.92*lin} else {1.055*lin.powf(1./2.4)-0.055};
            (255.*srgb).round() as u8
        })
    });
    app.world_mut().resource_mut::<CompositionGpu>().set_progress(1.);
    frame(&mut app, "destination", Status::Complete, |x,y| expected(x,y,true));
    // With no rule bound the same pass must blend linear stage colors,
    // not mix sRGB byte values or apply its weight again inside each layer.
    app.world_mut().resource_mut::<CompositionGpu>().capture();
    frame(&mut app, "second capture", Status::Captured, |x,y| expected(x,y,true));
    let mut materials = app.world_mut().resource_mut::<Assets<StandardMaterial>>();
    materials.get_mut(&back_mat).unwrap().base_color = Color::srgb_u8(255,0,0);
    materials.get_mut(&mat).unwrap().base_color = Color::WHITE;
    app.world_mut().resource_mut::<CompositionGpu>().reveal(None, 0.);
    frame(&mut app, "crossfade start", Status::RevealReady, |x,y| expected(x,y,true));
    app.world_mut().resource_mut::<CompositionGpu>().set_progress(0.5);
    let old_mix = |x, y, ui| {
        if y < 4 { ui }
        else if (16..48).contains(&x) && (8..24).contains(&y) { [188,255,188] }
        else { [188,0,188] }
    };
    frame(&mut app, "half linear crossfade", Status::RevealReady, |x,y| old_mix(x,y,CYAN));
    // Interrupt without drawing the requested pending progress. Also change
    // both live materials so re-evaluating the old blend is observably wrong.
    let world = app.world_mut();
    world.resource_mut::<CompositionGpu>().set_progress(0.9);
    world.resource_mut::<CompositionGpu>().recapture();
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&back_mat).unwrap().base_color = Color::BLACK;
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&mat).unwrap().base_color = Color::BLACK;
    world.get_mut::<BackgroundColor>(ui).unwrap().0 = Color::srgb_u8(255,255,0);
    frame(&mut app, "interrupt keeps submitted mix/live UI", Status::Captured, |x,y| old_mix(x,y,YELLOW));
    app.world_mut().resource_mut::<CompositionGpu>().reveal(None, 0.);
    frame(&mut app, "replacement start", Status::RevealReady, |x,y| old_mix(x,y,YELLOW));
    app.world_mut().resource_mut::<CompositionGpu>().set_progress(0.5);
    frame(&mut app, "replacement half", Status::RevealReady, |x,y| {
        if y < 4 { YELLOW }
        else if (16..48).contains(&x) && (8..24).contains(&y) { [137,188,137] }
        else { [137,0,137] }
    });
    app.world_mut().resource_mut::<CompositionGpu>().set_progress(1.);
    frame(&mut app, "replacement destination", Status::Complete, |_,y| if y < 4 { YELLOW } else { [0;3] });
}
