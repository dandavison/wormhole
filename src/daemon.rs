use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

pub struct TmuxSession {
    pub socket: String,
    pub session: String,
}

impl TmuxSession {
    pub fn new(socket: &str, session: &str) -> Self {
        Self {
            socket: socket.to_string(),
            session: session.to_string(),
        }
    }

    pub fn start(
        &self,
        binary: &str,
        port: Option<u16>,
        working_dir: Option<&str>,
        envs: &[(&str, &str)],
    ) -> Result<(), String> {
        self.stop();
        let mut cmd = Command::new("tmux");
        cmd.env_remove("TMUX");
        cmd.args(["-L", &self.socket, "new-session", "-d", "-s", &self.session]);
        if let Some(dir) = working_dir {
            cmd.args(["-c", dir]);
        }
        cmd.args([binary, "server", "start-foreground"]);
        if let Some(p) = port {
            cmd.env("WORMHOLE_PORT", p.to_string());
        }
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let status = cmd
            .status()
            .map_err(|e| format!("Failed to start tmux: {}", e))?;
        if !status.success() {
            return Err(format!("tmux exited with status: {}", status));
        }
        Ok(())
    }

    pub fn stop(&self) {
        let _ = Command::new("tmux")
            .args(["-L", &self.socket, "kill-server"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        // Wait for the tmux server to fully exit so the socket is released
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if !self.is_running() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn is_running(&self) -> bool {
        Command::new("tmux")
            .args(["-L", &self.socket, "has-session", "-t", &self.session])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    pub fn attach(&self) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        let err = Command::new("tmux")
            .args(["-L", &self.socket, "attach-session", "-t", &self.session])
            .exec();
        Err(format!("Failed to attach: {}", err))
    }
}

pub fn wait_for_ready(port: u16, timeout: Duration) -> bool {
    let start = Instant::now();
    let url = format!("http://127.0.0.1:{}/project/list", port);
    while start.elapsed() < timeout {
        if ureq::get(&url).call().is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(250));
    }
    false
}

/// Detached background daemon managed via PID and log files (no tmux required).
pub struct Daemon {
    pub pid_file: PathBuf,
    pub log_file: PathBuf,
}

impl Daemon {
    pub fn for_port(_port: u16) -> Self {
        todo!()
    }

    pub fn new(pid_file: PathBuf, log_file: PathBuf) -> Self {
        Self { pid_file, log_file }
    }

    pub fn start(
        &self,
        _binary: &str,
        _port: Option<u16>,
        _working_dir: Option<&str>,
        _envs: &[(&str, &str)],
    ) -> Result<(), String> {
        todo!()
    }

    pub fn spawn_command(
        &self,
        _program: &str,
        _args: &[&str],
        _working_dir: Option<&str>,
        _envs: &[(&str, &str)],
    ) -> Result<u32, String> {
        todo!()
    }

    pub fn stop(&self) {
        todo!()
    }

    pub fn is_running(&self) -> bool {
        todo!()
    }

    pub fn attach(&self) -> Result<(), String> {
        todo!()
    }
}

pub fn daemon_for_port(port: u16) -> Daemon {
    Daemon::for_port(port)
}

pub fn daemon() -> Daemon {
    daemon_for_port(7117)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_daemon_paths_are_port_scoped() {
        let d1 = daemon_for_port(7117);
        let d2 = daemon_for_port(7118);
        assert!(d1.pid_file.to_string_lossy().ends_with("wormhole-daemon.pid"));
        assert!(d1.log_file.to_string_lossy().ends_with("wormhole-daemon.log"));
        assert!(d2.pid_file.to_string_lossy().ends_with("wormhole-daemon-7118.pid"));
        assert!(d2.log_file.to_string_lossy().ends_with("wormhole-daemon-7118.log"));
    }

    #[test]
    fn test_daemon_start_and_stop_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::new(dir.path().join("test.pid"), dir.path().join("test.log"));
        assert!(!d.is_running());

        let pid = d
            .spawn_command("/bin/sh", &["-c", "echo hello-daemon; sleep 30"], None, &[])
            .unwrap();
        assert!(pid > 0);
        assert!(d.is_running());

        // Give the shell a moment to flush stdout to the log file.
        thread::sleep(Duration::from_millis(100));
        let log = std::fs::read_to_string(&d.log_file).unwrap();
        assert!(log.contains("hello-daemon"), "unexpected log: {log:?}");

        d.stop();
        assert!(!d.is_running());
        assert!(!d.pid_file.exists());
    }
}
