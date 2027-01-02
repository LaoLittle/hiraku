use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;

#[cfg(target_os = "macos")]
use hiraku_ipc::detect_preferred_backend;
use hiraku_ipc::{
    ExportedSharedSurface, HostToRunner, IPC_PROTOCOL_VERSION, ImportedSharedSurface, IpcAction,
    IpcConnection, IpcEndpoint, IpcLogLevel, IpcPointerPhase, IpcRestartState, IpcRuntimeControl,
    IpcRuntimeDiagnostic, IpcRuntimeStatus, IpcScrollUnit, IpcSeekOutcome, IpcServer,
    IpcStageCamera3dSnapshot, IpcStageEditCommand, IpcStageInspectElement,
    IpcStageInspectSnapshot, IpcStageInspectTarget, IpcStagePickResult, IpcStageProvenance,
    RunnerToHost, SHARED_SURFACE_SLOTS, SharedPixelFormat, SharedSurfaceBackend,
    SharedSurfaceHandle, generate_auth_token,
};

#[test]
fn endpoint_cli_roundtrip_and_validation() {
    let unix_ep = IpcEndpoint::UnixSocket(PathBuf::from("/tmp/hiraku-test.sock"));
    let arg = unix_ep.to_cli_arg();
    assert_eq!(arg, "unix:/tmp/hiraku-test.sock");
    assert_eq!(IpcEndpoint::from_cli_arg(&arg).unwrap(), unix_ep);

    let pipe_ep = IpcEndpoint::WindowsNamedPipe(r"\\.\pipe\hiraku-ipc-test-123".into());
    let pipe_arg = pipe_ep.to_cli_arg();
    assert_eq!(pipe_arg, r"pipe:\\.\pipe\hiraku-ipc-test-123");
    assert_eq!(IpcEndpoint::from_cli_arg(&pipe_arg).unwrap(), pipe_ep);

    // Remote UNC pipes, empty pipe names, legacy TCP, and malformed endpoints must be rejected.
    assert!(IpcEndpoint::from_cli_arg(r"pipe:\\192.168.1.5\pipe\hiraku-ipc-test").is_err());
    assert!(IpcEndpoint::from_cli_arg(r"pipe:\\.\pipe\").is_err());
    assert!(IpcEndpoint::from_cli_arg(r"pipe:\\.\pipe\nested\name").is_err());
    assert!(IpcEndpoint::from_cli_arg("pipe:hiraku-ipc-test").is_err());
    assert!(IpcEndpoint::from_cli_arg("tcp:127.0.0.1:45678").is_err());
    assert!(IpcEndpoint::from_cli_arg("unix:").is_err());
    assert!(IpcEndpoint::from_cli_arg("http://localhost").is_err());

    let t1 = generate_auth_token();
    let t2 = generate_auth_token();
    assert!(!t1.is_empty());
    assert_ne!(t1, t2);
}

#[test]
fn protocol_serialization_roundtrip() {
    assert_eq!(IPC_PROTOCOL_VERSION, 5);
    assert_eq!(SHARED_SURFACE_SLOTS, 3);
    let mut overlay_files = BTreeMap::new();
    overlay_files.insert("scripts/test.hks".to_string(), b"label start\n".to_vec());
    let mut overlay_redirects = BTreeMap::new();
    overlay_redirects.insert("textures/bg.png".to_string(), PathBuf::from("/tmp/bg.png"));

    let host_msgs = vec![
        HostToRunner::Hello {
            protocol_version: IPC_PROTOCOL_VERSION,
            token: generate_auth_token(),
        },
        HostToRunner::RuntimeControl {
            request_id: 1,
            project_epoch: 1,
            command: IpcRuntimeControl::RestartSavedProject,
        },
        HostToRunner::RuntimeControl {
            request_id: 2,
            project_epoch: 2,
            command: IpcRuntimeControl::SwitchProjectWithStorage {
                root: PathBuf::from("/tmp/proj"),
                storage_root: Some(PathBuf::from("/tmp/temp")),
            },
        },
        HostToRunner::RuntimeControl {
            request_id: 3,
            project_epoch: 2,
            command: IpcRuntimeControl::PlayScript {
                path: "startup.hks".into(),
            },
        },
        HostToRunner::RuntimeControl {
            request_id: 4,
            project_epoch: 2,
            command: IpcRuntimeControl::PlayScriptAtLine {
                path: "scripts/scene1.hks".into(),
                line: 42,
            },
        },
        HostToRunner::RuntimeControl {
            request_id: 5,
            project_epoch: 2,
            command: IpcRuntimeControl::RestartWithOverlay {
                overlay_files,
                overlay_redirects,
                overlay_deleted: BTreeSet::from(["scripts/old.hks".into()]),
                entry_script: Some("scripts/test.hks".into()),
                target_line: Some(10),
            },
        },
        HostToRunner::SetPaused(true),
        HostToRunner::StepFrame,
        HostToRunner::PointerInput {
            id: 0,
            phase: IpcPointerPhase::Press,
            normalized: [0.25, 0.75],
        },
        HostToRunner::ScrollInput {
            unit: IpcScrollUnit::Pixel,
            delta: [0.0, -24.0],
            normalized: [0.5, 0.5],
        },
        HostToRunner::ActionInput(IpcAction::NextDialogue),
        HostToRunner::ActionInput(IpcAction::Choice(2)),
        HostToRunner::ActionInput(IpcAction::FastForwardHeld(true)),
        HostToRunner::StageEdit {
            project_epoch: 2,
            command: IpcStageEditCommand::PickAt {
                request_id: 99,
                uv: [0.4, 0.6],
            },
        },
        HostToRunner::StageEdit {
            project_epoch: 2,
            command: IpcStageEditCommand::SetTransform2dOverride {
                target: IpcStageInspectTarget::Character {
                    id: "alice".into(),
                },
                position_norm: Some([0.5, 0.65]),
                offset_px: Some([12.0, -8.0]),
                scale: Some(1.15),
                rotation_deg: Some(-5.0),
            },
        },
        HostToRunner::StageEdit {
            project_epoch: 2,
            command: IpcStageEditCommand::SetTransform3dOverride {
                target: IpcStageInspectTarget::StageAnchor {
                    id: "podium".into(),
                },
                world_pos: Some([1.0, 0.0, -2.5]),
                world_rot_quat: Some([0.0, 0.0, 0.0, 1.0]),
                world_scale: Some([1.0, 1.0, 1.0]),
            },
        },
        HostToRunner::StageEdit {
            project_epoch: 2,
            command: IpcStageEditCommand::ClearTransformOverride { target: None },
        },
        HostToRunner::StageEdit {
            project_epoch: 2,
            command: IpcStageEditCommand::SetEditOverlayFlags {
                show_3d_grid: true,
                show_3d_anchors: true,
            },
        },
        HostToRunner::AckFrame {
            surface_generation: 3,
            slot: 1,
            frame_seq: 7,
        },
        HostToRunner::SurfaceImportFailed {
            generation: 3,
            reason: "synthetic IOSurfaceLookup failure".into(),
        },
        HostToRunner::Shutdown,
    ];

    for msg in &host_msgs {
        let json = serde_json::to_vec(msg).unwrap();
        let decoded: HostToRunner = serde_json::from_slice(&json).unwrap();
        assert_eq!(&decoded, msg);
    }

    let runner_msgs = vec![
        RunnerToHost::Ready {
            pid: 12345,
            backend: SharedSurfaceBackend::MacOsIoSurface,
        },
        RunnerToHost::ProjectApplied {
            request_id: 2,
            project_epoch: 2,
            active_root: PathBuf::from("/tmp/proj"),
            storage_root: Some(PathBuf::from("/tmp/temp")),
            entry_script: "boot.hks".into(),
            canvas_size: [1920, 1080],
        },
        RunnerToHost::ProjectSwitchFailed {
            request_id: 3,
            failed_project_epoch: 3,
            active_project_epoch: 2,
            active_root: PathBuf::from("/tmp/proj"),
            active_storage_root: Some(PathBuf::from("/tmp/temp")),
            error: "syntax error in boot.hks".into(),
            diagnostics: vec![IpcRuntimeDiagnostic {
                path: "boot.hks".into(),
                span: Some([0, 5]),
                line: Some(1),
                column: Some(1),
                message: "unexpected token".into(),
            }],
        },
        RunnerToHost::SurfaceSet {
            generation: 1,
            width: 3840,
            height: 2160,
            logical_size: [1920, 1080],
            render_scale: 2.0,
            format: SharedPixelFormat::Rgba8UnormSrgb,
            slots: [
                SharedSurfaceHandle::MacOsIoSurface {
                    iosurface_id: 101,
                    bytes_per_row: 7680,
                },
                SharedSurfaceHandle::MacOsIoSurface {
                    iosurface_id: 102,
                    bytes_per_row: 7680,
                },
                SharedSurfaceHandle::MacOsIoSurface {
                    iosurface_id: 103,
                    bytes_per_row: 7680,
                },
            ],
        },
        RunnerToHost::FrameReady {
            generation: 1,
            slot: 0,
            width: 3840,
            height: 2160,
            logical_size: [1920, 1080],
            render_scale: 2.0,
            frame_seq: 7,
            project_epoch: 2,
            applied_request_id: 5,
        },
        RunnerToHost::StatusUpdate(IpcRuntimeStatus {
            project_epoch: 2,
            control_request_id: 5,
            ready: true,
            restart_state: IpcRestartState::Restarted,
            current_script: Some("startup.hks".into()),
            current_line: Some(15),
            last_error: None,
            diagnostics: vec![IpcRuntimeDiagnostic {
                path: "startup.hks".into(),
                span: Some([10, 20]),
                line: Some(3),
                column: Some(5),
                message: "example diagnostic".into(),
            }],
            seek_active: false,
            seek_outcome: Some(IpcSeekOutcome::Arrived),
            settling: true,
            settle_wait_reason: Some("waiting_for_assets".into()),
            canvas_size: [1920, 1080],
            render_size: [3840, 2160],
            render_scale: 2.0,
            paused: false,
            pending_count: 1,
        }),
        RunnerToHost::StageInspect(IpcStageInspectSnapshot {
            revision: 4,
            project_epoch: 2,
            control_request_id: 5,
            canvas_size: [1920, 1080],
            stage_uv_rect: [0.0, 0.0, 1.0, 1.0],
            camera_2d_inv_basis: [[0.5, 0.0], [0.0, 0.5]],
            elements: vec![IpcStageInspectElement {
                target: IpcStageInspectTarget::Character {
                    id: "alice".into(),
                },
                label: "alice".into(),
                z_order: 10.0,
                is_3d: false,
                visible: true,
                has_override: true,
                position_norm: [0.5, 0.685],
                stage_pos_px: [0.0, -200.0],
                stage_rel_pct: [50.0, 31.5],
                offset_px: [0.0, 0.0],
                pivot_uv: [0.5, 0.685],
                bounds_uv: [0.35, 0.15, 0.65, 1.12],
                unrotated_bounds_uv: [0.35, 0.15, 0.65, 1.12],
                quad_corners_uv: [
                    [0.35, 0.15],
                    [0.65, 0.15],
                    [0.65, 1.12],
                    [0.35, 1.12],
                ],
                size_px: [576.0, 1048.0],
                scale: 1.0,
                rotation_deg: 0.0,
                world_pos: [0.0, -200.0, 10.0],
                world_rot_quat: [0.0, 0.0, 0.0, 1.0],
                world_scale: [1.0, 1.0, 1.0],
                provenance: Some(IpcStageProvenance {
                    script_path: "startup.hks".into(),
                    line: 12,
                    span: Some([120, 152]),
                    in_helper_call: false,
                }),
                stage_asset_path: Some("stages/room.stage.hson".into()),
                camera_id: Some("closeUp".into()),
                gizmo_pivot_3d: Some([0.0, 1.6, 1.5]),
                drag_2d_inv_basis: Some([[1.0, 0.0], [0.0, 1.0]]),
            }],
            camera_3d: Some(IpcStageCamera3dSnapshot {
                view_proj: [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
                    1.0,
                ],
                camera_pos: [0.0, 1.6, 4.0],
                fov_deg: 45.0,
            }),
            active_modal_ui: false,
            has_interactive_screen: false,
            has_editable_stage_elements: true,
        }),
        RunnerToHost::StagePickResult(IpcStagePickResult {
            request_id: 99,
            project_epoch: 2,
            control_request_id: 5,
            hit: Some(IpcStageInspectTarget::Character {
                id: "alice".into(),
            }),
        }),
        RunnerToHost::LogLine {
            level: IpcLogLevel::Info,
            target: "hiraku_engine".into(),
            message: "ready".into(),
        },
        RunnerToHost::ExitRequested,
        RunnerToHost::Error("boom".into()),
    ];

    for msg in &runner_msgs {
        let json = serde_json::to_vec(msg).unwrap();
        let decoded: RunnerToHost = serde_json::from_slice(&json).unwrap();
        assert_eq!(&decoded, msg);
    }
}

#[test]
fn overlay_without_deleted_field_defaults_to_empty() {
    let cmd: IpcRuntimeControl = serde_json::from_str(
        r#"{"RestartWithOverlay":{"overlay_files":{},"overlay_redirects":{},"entry_script":null,"target_line":null}}"#,
    )
    .unwrap();
    let IpcRuntimeControl::RestartWithOverlay {
        overlay_deleted, ..
    } = cmd
    else {
        panic!("expected RestartWithOverlay");
    };
    assert!(overlay_deleted.is_empty());
}

fn assert_local_host_message_roundtrip(message: HostToRunner) {
    let server = IpcServer::bind_local().unwrap();
    let endpoint = server.endpoint().clone();
    let runner = thread::spawn(move || {
        let mut conn = IpcConnection::connect(&endpoint).unwrap();
        conn.recv_message::<HostToRunner>().unwrap()
    });
    let mut host = server.accept().unwrap();
    host.send_message(&message).unwrap();
    assert_eq!(runner.join().unwrap(), message);
}

#[test]
fn vfs_overlay_deleted_paths_roundtrip_over_local_ipc() {
    assert_local_host_message_roundtrip(HostToRunner::RuntimeControl {
        request_id: 7,
        project_epoch: 3,
        command: IpcRuntimeControl::RestartWithOverlay {
            overlay_files: BTreeMap::new(),
            overlay_redirects: BTreeMap::new(),
            overlay_deleted: BTreeSet::from(["scripts/old.hks".into(), "textures/bg.png".into()]),
            entry_script: None,
            target_line: None,
        },
    });
}

#[test]
fn ack_frame_lease_roundtrip_over_local_ipc() {
    assert_local_host_message_roundtrip(HostToRunner::AckFrame {
        surface_generation: 42,
        slot: 1,
        frame_seq: u64::MAX,
    });
}

#[test]
fn local_transport_framed_roundtrip_and_cleanup() {
    let server = IpcServer::bind_local().unwrap();
    let endpoint = server.endpoint().clone();
    let token = generate_auth_token();

    #[cfg(unix)]
    let socket_path = match &endpoint {
        IpcEndpoint::UnixSocket(p) => {
            assert!(p.exists(), "Unix socket path should exist while bound");
            Some(p.clone())
        }
        _ => None,
    };

    let client_ep = endpoint.clone();
    let client_token = token.clone();
    let client_thread = thread::spawn(move || {
        let mut client = IpcConnection::connect(&client_ep).unwrap();
        client
            .send_message(&HostToRunner::Hello {
                protocol_version: IPC_PROTOCOL_VERSION,
                token: client_token,
            })
            .unwrap();

        let ready: RunnerToHost = client.recv_message().unwrap();
        assert_eq!(
            ready,
            RunnerToHost::Ready {
                pid: 42,
                backend: SharedSurfaceBackend::MacOsIoSurface,
            }
        );

        // Send a larger payload (overlay with 256 KiB binary file) to exercise multi-chunk framing.
        let mut overlay_files = BTreeMap::new();
        overlay_files.insert("large.bin".to_string(), vec![0xAB; 256 * 1024]);
        client
            .send_message(&HostToRunner::RuntimeControl {
                request_id: 11,
                project_epoch: 2,
                command: IpcRuntimeControl::RestartWithOverlay {
                    overlay_files,
                    overlay_redirects: BTreeMap::new(),
                    overlay_deleted: BTreeSet::new(),
                    entry_script: Some("startup.hks".into()),
                    target_line: None,
                },
            })
            .unwrap();

        client.send_message(&HostToRunner::Shutdown).unwrap();
    });

    let mut server_conn = server.accept().unwrap();
    let hello: HostToRunner = server_conn.recv_message().unwrap();
    assert_eq!(
        hello,
        HostToRunner::Hello {
            protocol_version: IPC_PROTOCOL_VERSION,
            token,
        }
    );

    server_conn
        .send_message(&RunnerToHost::Ready {
            pid: 42,
            backend: SharedSurfaceBackend::MacOsIoSurface,
        })
        .unwrap();

    // Exercise nonblocking polling before reading the large overlay frame.
    server_conn.set_nonblocking(true).unwrap();
    let overlay_msg: HostToRunner = loop {
        if let Some(msg) = server_conn.try_recv_message().unwrap() {
            break msg;
        }
        thread::yield_now();
    };
    match overlay_msg {
        HostToRunner::RuntimeControl {
            request_id: 11,
            project_epoch: 2,
            command:
                IpcRuntimeControl::RestartWithOverlay {
                    overlay_files,
                    overlay_deleted,
                    ..
                },
        } => {
            assert_eq!(
                overlay_files.get("large.bin").map(Vec::len),
                Some(256 * 1024)
            );
            assert!(overlay_deleted.is_empty());
        }
        other => panic!("unexpected overlay message: {other:?}"),
    }

    server_conn.set_nonblocking(false).unwrap();
    let shutdown: HostToRunner = server_conn.recv_message().unwrap();
    assert_eq!(shutdown, HostToRunner::Shutdown);

    client_thread.join().unwrap();
    drop(server_conn);
    drop(server);

    #[cfg(unix)]
    if let Some(path) = socket_path {
        assert!(!path.exists(), "Unix socket path should be removed on drop");
    }
}

#[test]
fn accept_timeout_and_full_duplex_clone() {
    use std::io::ErrorKind;
    use std::time::Duration;

    let server = IpcServer::bind_local().unwrap();

    // Non-blocking poll and timed accept must report WouldBlock / TimedOut when idle.
    let err_zero = server.accept_timeout(Some(Duration::ZERO)).err().unwrap();
    assert!(matches!(err_zero, hiraku_ipc::IpcError::Io(e) if e.kind() == ErrorKind::WouldBlock));

    let err_timed = server
        .accept_timeout(Some(Duration::from_millis(20)))
        .err()
        .unwrap();
    assert!(matches!(err_timed, hiraku_ipc::IpcError::Io(e) if e.kind() == ErrorKind::TimedOut));

    // Full-duplex concurrent read/write across cloned handles.
    let endpoint = server.endpoint().clone();
    let client_thread = thread::spawn(move || {
        let client = IpcConnection::connect(&endpoint).unwrap();
        let mut client_tx = client.try_clone().unwrap();
        let mut client_rx = client;

        let sender = thread::spawn(move || {
            for seq in 0..9u64 {
                client_tx
                    .send_message(&HostToRunner::AckFrame {
                        surface_generation: 1,
                        slot: (seq % SHARED_SURFACE_SLOTS as u64) as u8,
                        frame_seq: seq,
                    })
                    .unwrap();
            }
        });

        for seq in 0..9u64 {
            let msg: RunnerToHost = client_rx.recv_message().unwrap();
            assert_eq!(
                msg,
                RunnerToHost::FrameReady {
                    generation: 1,
                    slot: (seq % SHARED_SURFACE_SLOTS as u64) as u8,
                    width: 64,
                    height: 64,
                    logical_size: [64, 64],
                    render_scale: 1.0,
                    frame_seq: seq,
                    project_epoch: 1,
                    applied_request_id: 0,
                }
            );
        }
        sender.join().unwrap();
    });

    let server_conn = server
        .accept_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut server_tx = server_conn.try_clone().unwrap();
    let mut server_rx = server_conn;

    let host_sender = thread::spawn(move || {
        for seq in 0..9u64 {
            server_tx
                .send_message(&RunnerToHost::FrameReady {
                    generation: 1,
                    slot: (seq % SHARED_SURFACE_SLOTS as u64) as u8,
                    width: 64,
                    height: 64,
                    logical_size: [64, 64],
                    render_scale: 1.0,
                    frame_seq: seq,
                    project_epoch: 1,
                    applied_request_id: 0,
                })
                .unwrap();
        }
    });

    for seq in 0..9u64 {
        let msg: HostToRunner = server_rx.recv_message().unwrap();
        assert_eq!(
            msg,
            HostToRunner::AckFrame {
                surface_generation: 1,
                slot: (seq % SHARED_SURFACE_SLOTS as u64) as u8,
                frame_seq: seq,
            }
        );
    }

    host_sender.join().unwrap();
    client_thread.join().unwrap();
}

#[cfg(unix)]
#[test]
fn unix_scm_rights_fd_passing_roundtrip() {
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let server = IpcServer::bind_local().unwrap();
    let endpoint = server.endpoint().clone();

    let client_thread = thread::spawn(move || {
        let mut fds = [0 as libc::c_int; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let mut write_file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fds[1]) });
        write_file.write_all(b"hiraku-scm-rights-ok").unwrap();
        drop(write_file);

        let mut client = IpcConnection::connect(&endpoint).unwrap();
        let msg = RunnerToHost::SurfaceSet {
            generation: 9,
            width: 64,
            height: 64,
            logical_size: [64, 64],
            render_scale: 1.0,
            format: SharedPixelFormat::Rgba8UnormSrgb,
            slots: [
                SharedSurfaceHandle::LinuxVulkanExternalFd {
                    fd_index: 0,
                    allocation_size: 16384,
                    memory_type_index: 0,
                    dedicated: true,
                },
                SharedSurfaceHandle::LinuxVulkanExternalFd {
                    fd_index: 0,
                    allocation_size: 16384,
                    memory_type_index: 0,
                    dedicated: true,
                },
                SharedSurfaceHandle::LinuxVulkanExternalFd {
                    fd_index: 0,
                    allocation_size: 16384,
                    memory_type_index: 0,
                    dedicated: true,
                },
            ],
        };
        client
            .send_message_with_fds(&msg, &[read_fd.as_raw_fd()])
            .unwrap();
    });

    let mut server_conn = server.accept().unwrap();
    let (msg, received_fds): (RunnerToHost, Vec<OwnedFd>) =
        server_conn.recv_message_with_fds().unwrap();
    assert!(matches!(msg, RunnerToHost::SurfaceSet { generation: 9, .. }));
    assert_eq!(received_fds.len(), 1);

    let mut received_file = std::fs::File::from(received_fds.into_iter().next().unwrap());
    let mut text = String::new();
    received_file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "hiraku-scm-rights-ok");

    client_thread.join().unwrap();
}

fn create_test_wgpu_device() -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("failed to acquire a wgpu adapter for shared surface test");

    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("hiraku_ipc_test_device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::Off,
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
    }))
    .expect("failed to create wgpu device")
}

fn readback_texture_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let bytes_per_row = ((width * 4) + 255) & !255;
    let buffer_size = (bytes_per_row as u64) * (height as u64);

    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hiraku_ipc_test_readback"),
        size: buffer_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("hiraku_ipc_test_readback_encoder"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(encoder.finish()));

    let slice = readback.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();

    let mapped = slice.get_mapped_range().unwrap();
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height as usize {
        let row_start = y * (bytes_per_row as usize);
        let row_end = row_start + (width as usize) * 4;
        pixels.extend_from_slice(&mapped[row_start..row_end]);
    }
    drop(mapped);
    readback.unmap();
    pixels
}

fn make_test_pattern(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            data.push(((x * 7 + seed as u32) & 0xFF) as u8);
            data.push(((y * 11 + seed as u32 * 3) & 0xFF) as u8);
            data.push((((x ^ y) * 5 + seed as u32) & 0xFF) as u8);
            data.push(255);
        }
    }
    data
}

#[cfg(target_os = "macos")]
#[test]
fn macos_metal_iosurface_two_device_zero_copy_pixel_transfer() {
    let width = 64;
    let height = 32;

    // Two completely independent wgpu::Device instances simulating Runner + Host processes.
    let (runner_device, runner_queue) = create_test_wgpu_device();
    let (host_device, host_queue) = create_test_wgpu_device();

    assert_eq!(
        detect_preferred_backend(&runner_device),
        SharedSurfaceBackend::MacOsIoSurface
    );

    let exported = ExportedSharedSurface::create(
        &runner_device,
        width,
        height,
        SharedPixelFormat::Rgba8UnormSrgb,
    )
    .expect("failed to create macOS IOSurface shared texture");

    assert_eq!(exported.backend(), SharedSurfaceBackend::MacOsIoSurface);
    match exported.handle() {
        SharedSurfaceHandle::MacOsIoSurface {
            iosurface_id,
            bytes_per_row,
        } => {
            assert_ne!(*iosurface_id, 0);
            assert!(*bytes_per_row >= width * 4);
            assert_eq!(*bytes_per_row % 64, 0);
        }
        other => panic!("expected MacOsIoSurface handle, got {other:?}"),
    }

    // Verify sRGB view format works on the exported texture (matching HirakuCanvas 1:1).
    let _exported_srgb_view = exported.texture().create_view(&wgpu::TextureViewDescriptor {
        format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
        ..Default::default()
    });

    // Import the exact same IOSurface on the second Metal device (simulating Host process).
    let imported = ImportedSharedSurface::open(
        &host_device,
        width,
        height,
        SharedPixelFormat::Rgba8UnormSrgb,
        exported.handle(),
    )
    .expect("failed to open IOSurface on second Metal device");

    assert_eq!(imported.backend(), SharedSurfaceBackend::MacOsIoSurface);
    let _imported_srgb_view = imported.texture().create_view(&wgpu::TextureViewDescriptor {
        format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
        ..Default::default()
    });

    // Frame 1: GPU-to-GPU blit from a runner source texture into the exported IOSurface.
    let frame1_pixels = make_test_pattern(width, height, 17);
    let src_tex = runner_device.create_texture(&wgpu::TextureDescriptor {
        label: Some("runner_canvas_source"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        view_formats: &[wgpu::TextureFormat::Rgba8UnormSrgb],
    });
    runner_queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &src_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &frame1_pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );

    let mut encoder = runner_device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("runner_blit_to_iosurface"),
    });
    encoder.copy_texture_to_texture(
        src_tex.as_image_copy(),
        exported.texture().as_image_copy(),
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    runner_queue.submit(std::iter::once(encoder.finish()));
    runner_device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();

    // Host device reads back directly from its imported IOSurface texture — ZERO CPU COPY!
    let host_pixels_frame1 =
        readback_texture_rgba(&host_device, &host_queue, imported.texture(), width, height);
    assert_eq!(
        host_pixels_frame1, frame1_pixels,
        "Host Metal device must observe exact GPU-blitted RGBA pixels via IOSurface zero-copy"
    );

    // Frame 2: overwrite the same IOSurface and verify host observes the updated frame in place.
    let frame2_pixels = make_test_pattern(width, height, 99);
    runner_queue.write_texture(
        exported.texture().as_image_copy(),
        &frame2_pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    runner_queue.submit([]);
    runner_device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();

    let host_pixels_frame2 =
        readback_texture_rgba(&host_device, &host_queue, imported.texture(), width, height);
    assert_eq!(
        host_pixels_frame2, frame2_pixels,
        "Host Metal device must observe subsequent in-place IOSurface updates"
    );
}

#[test]
fn shm_fallback_two_device_pixel_transfer_and_cleanup() {
    let width = 32;
    let height = 16;

    let (runner_device, runner_queue) = create_test_wgpu_device();
    let (host_device, host_queue) = create_test_wgpu_device();

    let exported = ExportedSharedSurface::create_shm_fallback(
        &runner_device,
        width,
        height,
        SharedPixelFormat::Rgba8UnormSrgb,
    )
    .expect("failed to create SHM fallback surface");

    assert_eq!(exported.backend(), SharedSurfaceBackend::ShmFallback);
    let shm_path = match exported.handle() {
        SharedSurfaceHandle::ShmFallback { path, .. } => {
            assert!(path.exists());
            path.clone()
        }
        other => panic!("expected ShmFallback handle, got {other:?}"),
    };

    let expected = make_test_pattern(width, height, 53);
    runner_queue.write_texture(
        exported.texture().as_image_copy(),
        &expected,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    exported
        .sync_to_shared_memory(&runner_device, &runner_queue)
        .unwrap();

    let imported = ImportedSharedSurface::open(
        &host_device,
        width,
        height,
        SharedPixelFormat::Rgba8UnormSrgb,
        exported.handle(),
    )
    .unwrap();
    imported.sync_from_shared_memory(&host_queue).unwrap();
    host_queue.submit([]);
    host_device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();

    let actual = readback_texture_rgba(&host_device, &host_queue, imported.texture(), width, height);
    assert_eq!(actual, expected);

    drop(imported);
    drop(exported);
    assert!(
        !shm_path.exists(),
        "SHM temp file should be cleaned up on drop"
    );

    let triple_shm = ExportedSharedSurface::create_triple_buffered_shm_fallback(
        &runner_device,
        width,
        height,
        SharedPixelFormat::Rgba8UnormSrgb,
    )
    .expect("create triple-buffered SHM surfaces");
    assert_eq!(triple_shm.len(), SHARED_SURFACE_SLOTS);
    for s in &triple_shm {
        assert_eq!(s.backend(), SharedSurfaceBackend::ShmFallback);
    }

    let triple = ExportedSharedSurface::create_triple_buffered(
        &runner_device,
        width,
        height,
        SharedPixelFormat::Rgba8UnormSrgb,
    )
    .expect("create triple-buffered shared surfaces");
    assert_eq!(triple.len(), SHARED_SURFACE_SLOTS);
}
