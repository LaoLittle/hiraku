use bevy::{
    prelude::*,
    window::{PrimaryWindow, WindowCloseRequested},
};

pub(crate) fn register(app: &mut App) {
    app.add_message::<WindowCloseRequested>()
        .add_message::<AppExit>()
        .add_systems(PreUpdate, request_close);
}

fn request_close(
    mut requests: MessageReader<WindowCloseRequested>,
    primary: Query<(), With<PrimaryWindow>>,
    mut commands: Commands,
    mut exit: MessageWriter<AppExit>,
) {
    for request in requests.read() {
        if primary.contains(request.window) {
            // The engine's last-stage persistence gate releases AppExit only
            // after preparation and accepted byte publications have settled.
            exit.write(AppExit::Success);
        } else {
            commands.entity(request.window).try_despawn();
        }
    }
}
