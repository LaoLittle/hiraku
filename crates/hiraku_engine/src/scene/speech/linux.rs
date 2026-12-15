use std::{env, os::unix::fs::PermissionsExt, path::PathBuf, process::{Child, Command, Stdio}};

pub(super) struct Device { executable: PathBuf, child: Option<Child>, available: bool, paused: bool }

impl Device {
    pub(super) fn open() -> Option<Self> {
        let path = env::var_os("PATH")?;
        for program in ["espeak-ng", "espeak"] {
            for dir in env::split_paths(&path).filter(|dir| dir.is_absolute()) {
                let executable = dir.join(program);
                if executable.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) {
                    return Some(Self { executable, child: None, available: true, paused: false });
                }
            }
        }
        None
    }
    pub(super) fn available(&self) -> bool { self.available }
    pub(super) fn speak(&mut self, text: &str, language: &str, volume: f32) -> bool {
        let mut command = Command::new(&self.executable);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .arg("-a").arg(((volume * 100.0).round() as u32).to_string());
        if let Some(base) = language.split('-').next().filter(|s| !s.is_empty()) {
            command.arg("-v").arg(base);
        }
        // A single literal argv element after '--'; text never becomes a
        // command, option, filename or stdin pipe write on the render thread.
        match command.arg("--").arg(text).spawn() {
            Ok(child) => { self.child = Some(child); true }
            Err(error) => {
                if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied) { self.available = false; }
                bevy::log::warn!("speech synthesizer failed to start: {error}");
                false
            }
        }
    }
    pub(super) fn set_paused(&mut self, paused: bool) -> bool {
        if self.paused == paused { return true; }
        let Some(child) = &self.child else { return false; };
        // Our owned, unreaped child holds its PID until wait/try_wait. Stop
        // the existing playback, not a replacement invocation from its start.
        let signal = if paused { libc::SIGSTOP } else { libc::SIGCONT };
        if unsafe { libc::kill(child.id() as libc::pid_t, signal) } != 0 { return false; }
        self.paused = paused;
        true
    }
    pub(super) fn playing(&mut self) -> bool {
        let Some(child) = &mut self.child else { return false };
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                if !status.success() { bevy::log::warn!("speech synthesizer exited with {status}"); }
                self.child = None;
                false
            }
            Err(_) => { self.stop(); false }
        }
    }
    pub(super) fn stop(&mut self) {
        self.paused = false;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            if !matches!(child.try_wait(), Ok(Some(_))) {
                bevy::tasks::IoTaskPool::get().spawn(async move { let _ = child.wait(); }).detach();
            }
        }
    }
}
