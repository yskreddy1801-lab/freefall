//! Ownership of the local Python sidecar. Does not attach to an existing
//! listener or declare readiness: the desktop must establish an authenticated
//! session before sharing media. Only this object's own child is stopped.
//! No shell, no PATH lookup, no secrets in arguments or captured logs.

use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

// CREATE_NO_WINDOW: retain the owned child's lifetime pipe and authentication
// while suppressing its otherwise visible Windows console.
fn python_command(python: &Path) -> Command {
    let command = Command::new(python);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(0x08000000);
        command
    };
    command
}

pub struct BrainProcess {
    child: Child,
}

fn launch_command(python: &Path, port: u16, provider: &str) -> io::Result<Command> {
    if !python.is_absolute() || !python.is_file() || port == 0 || provider.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "an absolute Python executable, nonzero port and provider are required",
        ));
    }
    let mut cmd = python_command(python);
    cmd.args([
        "-I",
        "-B",
        "-u",
        "-m",
        "freefall.cli",
        "serve",
        "--host",
        "127.0.0.1",
        "--port",
    ])
    .arg(port.to_string())
    .arg("--provider")
    .arg(provider)
    .env_remove("FREEFALL_DESKTOP_SESSION_TOKEN")
    .env("FREEFALL_EXIT_WITH_APP", "1")
    .current_dir(python.parent().expect("absolute executable has a parent"))
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    Ok(cmd)
}

impl BrainProcess {
    /// Launch a user-selected trusted interpreter (or the installed bundled
    /// interpreter). The caller owns credential selection and connection
    /// readiness; this function does not accept an external brain endpoint.
    pub fn spawn(python: &Path, port: u16, provider: &str) -> io::Result<Self> {
        Ok(Self {
            child: launch_command(python, port, provider)?.spawn()?,
        })
    }

    #[cfg(windows)]
    pub(crate) fn spawn_authenticated(python: &Path, port: u16, provider: &str, token: &str) -> io::Result<Self> {
        let child = launch_command(python, port, provider)?
            .env("FREEFALL_DESKTOP_SESSION_TOKEN", token)
            .spawn()?;
        Ok(Self { child })
    }

    /// Offline integration harness: only the fixed test module, never
    /// normal user configuration or a provider selected by the environment.
    #[cfg(windows)]
    pub(crate) fn spawn_offline(python: &Path, port: u16, token: &str) -> io::Result<Self> {
        Self::spawn_local(python, port, token, "freefall.desktop_offline", None)
    }

    #[cfg(windows)]
    pub(crate) fn spawn_speech(python: &Path, port: u16, token: &str, fixture: bool) -> io::Result<Self> {
        Self::spawn_local(
            python,
            port,
            token,
            "freefall.desktop_speech",
            fixture.then_some("--fixture"),
        )
    }

    #[cfg(windows)]
    pub(crate) fn spawn_live_fixture(python: &Path, port: u16, token: &str) -> io::Result<Self> {
        Self::spawn_local(python, port, token, "freefall.desktop_live_fixture", None)
    }

    #[cfg(windows)]
    pub(crate) fn spawn_live_device(python: &Path, port: u16, token: &str) -> io::Result<Self> {
        Self::spawn_local(
            python,
            port,
            token,
            "freefall.desktop_live_fixture",
            Some("--local-device"),
        )
    }

    #[cfg(windows)]
    fn spawn_local(python: &Path, port: u16, token: &str, module: &str, flag: Option<&str>) -> io::Result<Self> {
        if !python.is_absolute() || !python.is_file() || port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "trusted absolute Python and port required",
            ));
        }
        let mut command = python_command(python);
        command
            .args(["-I", "-B", "-u", "-m", module, "--port"])
            .arg(port.to_string())
            .env_clear()
            .env("FREEFALL_DESKTOP_SESSION_TOKEN", token)
            .current_dir(python.parent().expect("absolute executable has a parent"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(flag) = flag {
            command.arg(flag);
        }
        // Required Windows runtime/profile/temp variables only. No provider
        // keys, FREEFALL settings, PATH lookup or scripted fake overrides.
        for name in [
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "PROCESSOR_IDENTIFIER",
            "PROCESSOR_LEVEL",
            "PROCESSOR_REVISION",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        // Native numerical runtimes may resolve dependent DLLs through PATH.
        // Supply only installation and Windows system directories, never
        // inherit the caller's arbitrary PATH or provider credentials.
        if module == "freefall.desktop_speech" {
            let python_dir = python.parent().expect("absolute executable has a parent");
            let mut paths = vec![python_dir.to_path_buf(), python_dir.join("DLLs")];
            if let Some(root) = std::env::var_os("SystemRoot") {
                let root = std::path::PathBuf::from(root);
                if root.is_absolute() {
                    paths.push(root.join("System32"));
                    paths.push(root);
                }
            }
            let path = std::env::join_paths(paths).map_err(io::Error::other)?;
            command.env("PATH", path);
        }
        Ok(Self {
            child: command.spawn()?,
        })
    }

    #[cfg(windows)]
    pub(crate) fn spawn_realtime(
        python: &Path,
        port: u16,
        token: &str,
        provider: &crate::desktop_provider::PreparedProvider,
        fixture: bool,
        screen: bool,
    ) -> io::Result<Self> {
        if !python.is_absolute() || !python.is_file() || port == 0 || provider.live_disclosure().is_err() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "trusted absolute Python and approved Live route required",
            ));
        }
        let mut command = python_command(python);
        provider.apply_environment(&mut command);
        command
            .args(["-I", "-B", "-u", "-m", "freefall.desktop_live_cloud", "--port"])
            .arg(port.to_string())
            .arg("--provider")
            .arg(provider.spec())
            .arg("--endpoint")
            .arg(provider.endpoint())
            .env("FREEFALL_DESKTOP_SESSION_TOKEN", token)
            .current_dir(python.parent().expect("absolute executable has a parent"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if fixture && screen {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fixture screen sharing forbidden",
            ));
        }
        if fixture {
            command.arg("--fixture");
        }
        if screen {
            command.arg("--screen");
        }
        Ok(Self {
            child: command.spawn()?,
        })
    }

    #[cfg(windows)]
    pub(crate) fn spawn_cloud(
        python: &Path,
        port: u16,
        token: &str,
        provider: &crate::desktop_provider::PreparedProvider,
        launch_only: bool,
        private_app: Option<&str>,
        mode: freefall_client_core::protocol::Mode,
    ) -> io::Result<Self> {
        if !python.is_absolute() || !python.is_file() || port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "trusted absolute Python and port required",
            ));
        }
        let mut command = python_command(python);
        provider.apply_environment(&mut command);
        command
            .args(["-I", "-B", "-u", "-m", "freefall.desktop_cloud", "--port"])
            .arg(port.to_string())
            .arg("--provider")
            .arg(provider.spec())
            .arg("--endpoint")
            .arg(provider.endpoint())
            .env("FREEFALL_DESKTOP_SESSION_TOKEN", token)
            .current_dir(python.parent().expect("absolute executable has a parent"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if launch_only {
            command.arg("--launch-only");
        }
        if let Some(name) = private_app {
            command.arg("--private-app").arg(name);
        }
        use freefall_client_core::protocol::Mode;
        if provider.private_mcp() {
            if launch_only || private_app.is_none() || !matches!(mode, Mode::DryRun | Mode::Background) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "MCP requires an approved private read-only or Background mode",
                ));
            }
            command.arg("--private-mcp");
        }
        match mode {
            Mode::DryRun => {}
            Mode::Background | Mode::Drive => {
                if private_app.is_none() {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "private target required"));
                }
                command.arg(if mode == Mode::Drive { "--drive" } else { "--background" });
            }
            Mode::Guide => {
                if private_app.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "guide requires full display",
                    ));
                }
                command.arg("--guide");
            }
        }
        Ok(Self {
            child: command.spawn()?,
        })
    }

    #[cfg(windows)]
    pub(crate) fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Close the lifetime pipe first; the Python brain watches EOF. If it
    /// doesn't exit in the grace period, kill only the child we spawned.
    pub fn stop(&mut self, grace: Duration) -> io::Result<ExitStatus> {
        drop(self.child.stdin.take());
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            if start.elapsed() >= grace {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        if let Err(error) = self.child.kill() {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            return Err(error);
        }
        self.child.wait()
    }
}

impl Drop for BrainProcess {
    fn drop(&mut self) {
        let _ = self.stop(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_is_local_and_has_lifetime_pipe_flag() {
        let executable = std::env::current_exe().unwrap();
        let cmd = launch_command(&executable, 8765, "fake:demo").unwrap();
        let args: Vec<_> = cmd.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            [
                "-I",
                "-B",
                "-u",
                "-m",
                "freefall.cli",
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                "8765",
                "--provider",
                "fake:demo"
            ]
        );
        assert_eq!(cmd.get_program(), executable.as_os_str());
        assert!(
            cmd.get_envs()
                .any(|(key, value)| { key == "FREEFALL_EXIT_WITH_APP" && value.is_some_and(|v| v == "1") })
        );
    }

    #[test]
    fn invalid_launch_inputs_are_rejected() {
        let exe = std::env::current_exe().unwrap();
        assert!(launch_command(Path::new("python.exe"), 8765, "fake:demo").is_err());
        assert!(launch_command(&exe, 0, "fake:demo").is_err());
        assert!(launch_command(&exe, 8765, " ").is_err());
    }
}
