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

    // Destination readiness gate: while main world reports destination_ready = false,
    // both reveal start (Pending) and endpoint (progress = 1.0) must hold the frozen
    // stage instead of exposing an unready/black live scene.
    let world = app.world_mut();
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&back_mat).unwrap().base_color = Color::srgb_u8(255,0,0);
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&mat).unwrap().base_color = Color::WHITE;
    world.resource_mut::<CompositionGpu>().clear();
    frame(&mut app, "ready gate source", Status::Idle, |x,y| expected(x,y,false));
    app.world_mut().resource_mut::<CompositionGpu>().capture();
    frame(&mut app, "ready gate capture", Status::Captured, |x,y| expected(x,y,false));
    let world = app.world_mut();
    // Simulate destination cleared to black while replacement assets are still loading.
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&back_mat).unwrap().base_color = Color::BLACK;
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&mat).unwrap().base_color = Color::BLACK;
    world.resource_mut::<CompositionGpu>().set_destination_ready(false);
    world.resource_mut::<CompositionGpu>().reveal(None, 0.);
    world.resource_mut::<CompositionGpu>().set_progress(1.);
    frame(&mut app, "ready gate holds frozen stage while loading", Status::Pending, |x,y| expected(x,y,false));
    // Once replacement destination is ready, endpoint completes cleanly without black gap.
    let world = app.world_mut();
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&back_mat).unwrap().base_color = Color::srgb_u8(0,0,255);
    world.resource_mut::<Assets<StandardMaterial>>().get_mut(&mat).unwrap().base_color = Color::srgb_u8(0,255,0);
    world.resource_mut::<CompositionGpu>().set_destination_ready(true);
    frame(&mut app, "ready gate completes when destination ready", Status::Complete, |x,y| if y < 4 { YELLOW } else { expected(x,y,true) });
}

/// Generic headless Metal GPU frame-by-frame probe driven by environment variables:
/// - `HIRAKU_PROBE_PROJECT`: project directory
/// - `HIRAKU_PROBE_SCRIPT`: relative script path to seek into
/// - `HIRAKU_PROBE_LINE`: 1-based line number to seek to
/// - `HIRAKU_PROBE_CLICK_UV`: optional `"x,y"` normalized UV to click when a modal opens
/// - `HIRAKU_PROBE_DUMP_DIR`: optional directory to save anomalous/key frames as PNG
#[test]
#[ignore = "requires a real graphics adapter and HIRAKU_PROBE_PROJECT env var"]
fn project_transition_frame_probe() {
    use crate::{
        HirakuCanvas, HirakuPluginGroup, RuntimeLaunchConfig, configure_runtime_app,
        dependencies::LoadingScreenRoot,
        input::{HirakuAction, HirakuActionInput, HirakuPointerId, HirakuPointerInput, HirakuPointerPhase},
        runtime_control::{RestartState, RuntimeControl, RuntimeControlStatus},
        scene::{composition::CompositionState, pictures::PictureEntity},
        script::story::ScriptRuntimeState,
        state::SceneSharedState,
        ui::ScreenUiState,
    };
    use bevy::asset::{AssetMetaCheck, AssetPlugin};

    let Ok(project_dir) = std::env::var("HIRAKU_PROBE_PROJECT") else {
        eprintln!("HIRAKU_PROBE_PROJECT not set; skipping");
        return;
    };
    let script_path = std::env::var("HIRAKU_PROBE_SCRIPT").expect("HIRAKU_PROBE_SCRIPT");
    let target_line: usize = std::env::var("HIRAKU_PROBE_LINE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let click_uv: Option<Vec2> = std::env::var("HIRAKU_PROBE_CLICK_UV").ok().and_then(|s| {
        let (x, y) = s.split_once(',')?;
        Some(Vec2::new(x.trim().parse().ok()?, y.trim().parse().ok()?))
    });
    let dump_dir = std::env::var("HIRAKU_PROBE_DUMP_DIR").ok().map(std::path::PathBuf::from);
    if let Some(dir) = &dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }
    let storage_dir = std::env::temp_dir().join(format!("hiraku-frame-probe-{}", uuid::Uuid::new_v4()));

    let mut launch = RuntimeLaunchConfig::directory(project_dir).with_storage_root(storage_dir.clone());
    let asset_root = launch.asset_root.clone();
    launch.window_title = "Hiraku Frame Probe".into();

    let mut app = App::new();
    configure_runtime_app(&mut app, launch);
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            })
            .set(AssetPlugin {
                file_path: asset_root,
                meta_check: AssetMetaCheck::Never,
                ..default()
            })
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>(),
    )
    .add_plugins(HirakuPluginGroup)
    .init_resource::<Frame>();

    while app.plugins_state() == PluginsState::Adding {
        bevy::tasks::tick_global_task_pools_on_main_thread();
    }
    app.finish();
    app.cleanup();

    // Wait for runtime ready & canvas image creation
    for _ in 0..300 {
        app.update();
        if app.world().get_resource::<HirakuCanvas>().is_some()
            && app.world().get_resource::<RuntimeControlStatus>().is_some_and(|s| s.ready)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    // Attach GPU readback to HirakuCanvas image (ensure COPY_SRC)
    let canvas_image = app.world().resource::<HirakuCanvas>().image.clone();
    let canvas_size = app.world().resource::<HirakuCanvas>().size;
    if let Some(mut img) = app.world_mut().resource_mut::<Assets<Image>>().get_mut(&canvas_image) {
        img.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    }
    app.world_mut().spawn(Readback::texture(canvas_image)).observe(
        |e: On<ReadbackComplete>, mut frame: ResMut<Frame>| {
            frame.0.clone_from(&e.data);
        },
    );

    // Wait until startup.hks has booted and registered UI roles before seeking
    for _ in 0..300 {
        app.update();
        let booted = app.world().resource::<RuntimeControlStatus>().current_script.is_some()
            && app.world().resource::<ScriptRuntimeState>().ui_registry.contains_key("choice");
        if booted {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    app.world_mut().write_message(RuntimeControl::PlayScriptAtLine {
        path: script_path.clone(),
        line: target_line,
    });

    // Wait for seek to enter the target script and finish seeking
    let mut settled = false;
    let mut last_log = String::new();
    for i in 0..1200 {
        app.update();
        let status = app.world().resource::<RuntimeControlStatus>();
        let cur = format!("{:?}:{:?} seek={} restart={:?} err={:?}",
            status.current_script, status.current_line, status.seeking, status.restart, status.last_error);
        if cur != last_log {
            eprintln!("[seek {i:04}] {cur}");
            last_log = cur;
        }
        if status.restart == RestartState::Failed {
            panic!("PlayScriptAtLine failed: {:?}", status.last_error);
        }
        if status.current_script.as_deref() == Some(script_path.as_str())
            && !status.seeking
            && status.restart == RestartState::Restarted
        {
            settled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(settled, "seek to {script_path}:{target_line} did not finish; {last_log}");

    // Pump a few frames so the initial scene is rendered and readback is warm
    for _ in 0..20 {
        app.update();
        std::thread::sleep(Duration::from_millis(16));
    }

    let analyze_frame = |bytes: &[u8], w: u32, h: u32| -> (f32, f32, [u8; 3]) {
        if bytes.len() < (w * h * 4) as usize {
            return (0.0, 1.0, [0, 0, 0]);
        }
        // Sample every 16th pixel for fast exact stats
        let mut sum = 0.0f64;
        let mut dark = 0usize;
        let mut count = 0usize;
        for chunk in bytes.chunks_exact(4).step_by(16) {
            let luma = (chunk[0] as f64 + chunk[1] as f64 + chunk[2] as f64) / (3.0 * 255.0);
            sum += luma;
            if chunk[0] < 8 && chunk[1] < 8 && chunk[2] < 8 {
                dark += 1;
            }
            count += 1;
        }
        let cx = (w / 2) as usize;
        let cy = (h / 2) as usize;
        let ci = (cy * w as usize + cx) * 4;
        let center = [bytes[ci], bytes[ci + 1], bytes[ci + 2]];
        ((sum / count.max(1) as f64) as f32, dark as f32 / count.max(1) as f32, center)
    };

    let mut black_frames = Vec::new();
    let mut seen_initial_scene = false;
    let mut choice_clicked = false;
    let mut choice_seen_frames = 0u32;
    let mut reached_post_choice_script = false;
    let mut post_choice_frames = 0u32;

    for step in 0..800u32 {
        let cur_script_pre = app
            .world()
            .resource::<RuntimeControlStatus>()
            .current_script
            .clone()
            .unwrap_or_default();
        if cur_script_pre == script_path && step >= 5 && step % 10 == 5 {
            app.world_mut().write_message(HirakuActionInput(HirakuAction::NextDialogue));
        }

        let modal_open = app.world().resource::<ScreenUiState>().active_root.is_some();
        if modal_open && !choice_clicked {
            choice_seen_frames += 1;
            if choice_seen_frames == 25 {
                if let Some(uv) = click_uv {
                    eprintln!("[probe] frame {step}: moving pointer to {uv:?}");
                    app.world_mut().write_message(HirakuPointerInput {
                        pointer: HirakuPointerId::Pointer(0),
                        uv,
                        phase: HirakuPointerPhase::Move,
                    });
                }
            } else if choice_seen_frames == 30 {
                if let Some(uv) = click_uv {
                    eprintln!("[probe] frame {step}: pressing pointer at {uv:?}");
                    app.world_mut().write_message(HirakuPointerInput {
                        pointer: HirakuPointerId::Pointer(0),
                        uv,
                        phase: HirakuPointerPhase::Press,
                    });
                }
            } else if choice_seen_frames == 32 {
                if let Some(uv) = click_uv {
                    eprintln!("[probe] frame {step}: releasing pointer at {uv:?}");
                    app.world_mut().write_message(HirakuPointerInput {
                        pointer: HirakuPointerId::Pointer(0),
                        uv,
                        phase: HirakuPointerPhase::Release,
                    });
                    choice_clicked = true;
                }
            }
        }

        app.update();
        std::thread::sleep(Duration::from_millis(16));

        let world = app.world();
        let bytes = world.resource::<Frame>().0.clone();
        let (mean_luma, dark_frac, center_rgb) = analyze_frame(&bytes, canvas_size.x, canvas_size.y);
        let status = world.resource::<RuntimeControlStatus>();
        let script = status.current_script.clone().unwrap_or_default();
        let line = status.current_line.unwrap_or(0);
        let gpu_status = world.resource::<CompositionGpu>().status();
        let comp_name = match &world.resource::<ScriptRuntimeState>().composition {
            CompositionState::Idle => "Idle",
            CompositionState::Capture { .. } => "Capture",
            CompositionState::Held(_) => "Held",
            CompositionState::HeldBypassed(_) => "HeldBypassed",
            CompositionState::Reveal { bypassed: true, .. } => "Reveal(bypass)",
            CompositionState::Reveal { submitted, .. } => if *submitted { "Reveal(sub)" } else { "Reveal(wait)" },
        };
        let pic_state_n = world.resource::<SceneSharedState>().0.pictures.len();
        let ui = world.resource::<ScreenUiState>();
        let ui_flags = format!(
            "act={} pend={} close={}",
            ui.active_root.is_some() as u8,
            ui.pending_root.is_some() as u8,
            ui.closing_root.is_some() as u8,
        );
        let deps_loading = world.resource::<crate::dependencies::ScriptDependencies>().loading;
        let nav_prep = world
            .resource::<crate::scene::PendingScriptCommands>()
            .is_preparing_navigation();

        let world_mut = app.world_mut();
        let loading_roots: Vec<Color> = world_mut
            .query_filtered::<&BackgroundColor, With<LoadingScreenRoot>>()
            .iter(world_mut)
            .map(|bg| bg.0)
            .collect();
        let pic_entities = world_mut.query::<(&PictureEntity, Option<&Mesh3d>)>().iter(world_mut).count();
        let pic_meshes = world_mut.query::<(&PictureEntity, &Mesh3d)>().iter(world_mut).count();

        let is_black = dark_frac > 0.90 || mean_luma < 0.02;
        if !is_black {
            seen_initial_scene = true;
        }
        let anomaly_black = seen_initial_scene && is_black;
        let interesting = anomaly_black
            || !loading_roots.is_empty()
            || comp_name != "Idle"
            || gpu_status != Status::Idle
            || nav_prep
            || deps_loading
            || step % 30 == 0;
        if interesting {
            eprintln!(
                "[frame {step:03}] script={script}:{line} luma={mean_luma:.3} dark={dark_frac:.3} center={center_rgb:?} comp={comp_name}/{gpu_status:?} pics={pic_state_n}/{pic_entities}/{pic_meshes} ui=({ui_flags}) nav={nav_prep} deps={deps_loading} load_roots={loading_roots:?}{}",
                if anomaly_black { "  <<< BLACK FRAME!" } else { "" }
            );
        }
        if anomaly_black {
            black_frames.push((step, script.clone(), line, comp_name, gpu_status, loading_roots.len(), nav_prep, deps_loading));
            if let Some(dir) = &dump_dir {
                if bytes.len() == (canvas_size.x * canvas_size.y * 4) as usize {
                    let img = image::RgbaImage::from_raw(canvas_size.x, canvas_size.y, bytes).unwrap();
                    let _ = img.save(dir.join(format!("black_{step:03}.png")));
                }
            }
        }

        if choice_clicked && !script.ends_with("sl.hks") && script != script_path {
            reached_post_choice_script = true;
            post_choice_frames += 1;
            if post_choice_frames >= 35 {
                if let Some(dir) = &dump_dir {
                    let bytes = app.world().resource::<Frame>().0.clone();
                    if bytes.len() == (canvas_size.x * canvas_size.y * 4) as usize {
                        let img = image::RgbaImage::from_raw(canvas_size.x, canvas_size.y, bytes).unwrap();
                        let _ = img.save(dir.join("post_choice_final.png"));
                    }
                }
                break;
            }
        }
    }

    let _ = std::fs::remove_dir_all(&storage_dir);
    eprintln!(
        "[probe] SUMMARY: reached_post_choice={reached_post_choice_script}, black_frames={}",
        black_frames.len()
    );
    for bf in &black_frames {
        eprintln!("  BLACK: {:?}", bf);
    }
    assert!(reached_post_choice_script, "did not reach post-choice script");
    assert!(black_frames.is_empty(), "detected {} black frames: {black_frames:?}", black_frames.len());
}
