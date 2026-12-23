use std::fs::{self, File};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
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
    pub fn for_port(port: u16) -> Self {
        let base = if port == 7117 {
            "wormhole-daemon".to_string()
        } else {
            format!("wormhole-daemon-{port}")
        };
        let dir = PathBuf::from("/tmp");
        Self {
            pid_file: dir.join(format!("{base}.pid")),
            log_file: dir.join(format!("{base}.log")),
        }
    }

    pub fn new(pid_file: PathBuf, log_file: PathBuf) -> Self {
        Self { pid_file, log_file }
    }

    pub fn start(
        &self,
        binary: &str,
        port: Option<u16>,
        working_dir: Option<&str>,
        envs: &[(&str, &str)],
    ) -> Result<(), String> {
        let mut owned_envs: Vec<(&str, String)> = envs
            .iter()
            .map(|(k, v)| (*k, (*v).to_string()))
            .collect();
        if let Some(p) = port {
            owned_envs.push(("WORMHOLE_PORT", p.to_string()));
        }
        let env_refs: Vec<(&str, &str)> =
            owned_envs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        self.spawn_command(binary, &["server", "start-foreground"], working_dir, &env_refs)?;
        Ok(())
    }

    pub fn spawn_command(
        &self,
        program: &str,
        args: &[&str],
        working_dir: Option<&str>,
        envs: &[(&str, &str)],
    ) -> Result<u32, String> {
        self.stop();

        let log_out = File::create(&self.log_file)
            .map_err(|e| format!("Failed to create log file {}: {e}", self.log_file.display()))?;
        let log_err = log_out
            .try_clone()
            .map_err(|e| format!("Failed to clone log file handle: {e}"))?;

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_out))
            .stderr(Stdio::from(log_err));
        if let Some(dir) = working_dir {
            cmd.current_dir(dir);
        }
        for (k, v) in envs {
            cmd.env(k, v);
        }
        // Detach into a new session so the daemon survives parent shell exit.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start daemon ({program}): {e}"))?;
        let pid = child.id();
        fs::write(&self.pid_file, format!("{pid}\n"))
            .map_err(|e| format!("Failed to write PID file {}: {e}", self.pid_file.display()))?;
        Ok(pid)
    }

    pub fn stop(&self) {
        if let Some(pid) = self.read_pid() {
            if process_alive(pid) {
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(3) {
                    if !process_alive(pid) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                if process_alive(pid) {
                    unsafe {
                        libc::kill(pid, libc::SIGKILL);
                    }
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_secs(1) {
                        if !process_alive(pid) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        }
        let _ = fs::remove_file(&self.pid_file);
    }

    pub fn is_running(&self) -> bool {
        self.read_pid().is_some_and(process_alive)
    }

    pub fn attach(&self) -> Result<(), String> {
        let err = Command::new("tail")
            .arg("-f")
            .arg(&self.log_file)
            .exec();
        Err(format!("Failed to tail {}: {err}", self.log_file.display()))
    }

    fn read_pid(&self) -> Option<libc::pid_t> {
        fs::read_to_string(&self.pid_file)
            .ok()?
            .trim()
            .parse::<libc::pid_t>()
            .ok()
            .filter(|&p| p > 0)
    }
}

fn process_alive(pid: libc::pid_t) -> bool {
    unsafe {
        // Reap if this process is our direct child (e.g. in tests) so a zombie isn't treated as alive.
        let _ = libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG);
        if libc::kill(pid, 0) == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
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
