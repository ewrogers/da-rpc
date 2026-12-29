//! The worker owns only the daemon it spawned. Closing its stdin requests
//! graceful shutdown. No operation here terminates a game process.
use crate::{api::Api, settings::Settings};
use std::{
    env,
    net::{Ipv4Addr, TcpStream},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError},
    thread,
    time::Duration,
};

pub enum Action {
    Start(Settings),
    Launch(Settings),
    Save(Settings),
    Stop,
    Quit,
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub struct Status {
    pub connected: Option<usize>,
    pub owned: bool,
}

pub enum Update {
    Status(Status),
    Done(Result<String, String>),
}

pub fn run(path: PathBuf, commands: Receiver<Action>, post: impl Fn(Update)) {
    let mut server = Server {
        child: None,
        api: Api::new(),
    };
    let mut previous = None;
    loop {
        let status = server.status();
        if previous != Some(status) {
            post(Update::Status(status));
            previous = Some(status);
        }

        let action = match commands.recv_timeout(Duration::from_secs(3)) {
            Ok(Action::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => continue,
            Ok(action) => action,
        };
        let result = server.execute(&path, action);
        post(Update::Done(result));
    }
    let _ = server.stop();
}

struct Server {
    child: Option<Child>,
    api: Api,
}

impl Server {
    fn status(&mut self) -> Status {
        if let Some(child) = &mut self.child
            && let Ok(Some(_)) = child.try_wait()
        {
            self.child = None;
        }
        Status {
            connected: self.api.connected().ok(),
            owned: self.child.is_some(),
        }
    }

    fn execute(&mut self, path: &Path, action: Action) -> Result<String, String> {
        let options = match &action {
            Action::Stop => return self.stop(),
            Action::Quit => unreachable!(),
            Action::Launch(s) | Action::Save(s) | Action::Start(s) => s,
        };
        if matches!(action, Action::Launch(_)) {
            let game = Path::new(&options.launch.client_path);
            if !game.is_absolute() || !game.is_file() {
                return Err("Choose Darkages.exe with Browse, then launch again.".into());
            }
        }
        options
            .save(path)
            .map_err(|e| format!("Could not save {}. {e}", path.display()))?;
        if matches!(action, Action::Save(_)) {
            return Ok("Settings saved. Map folder changes apply at the next server start.".into());
        }
        self.ensure_ready(&options.maps)?;
        if matches!(action, Action::Launch(_)) {
            self.api.launch(&options.launch)
        } else {
            Ok("Copy the URL into your MCP app, then try list_clients.".into())
        }
    }

    fn ensure_ready(&mut self, maps: &str) -> Result<(), String> {
        // A listener may belong to a standalone server. Require the actual
        // daRPC tool response before submitting any launch information.
        if self.child.is_some()
            || TcpStream::connect_timeout(
                &(Ipv4Addr::LOCALHOST, 2626).into(),
                Duration::from_millis(300),
            )
            .is_ok()
        {
            return self.api.connected().map(|_| ());
        }

        let exe = env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("darpcd.exe");
        let mut command = Command::new(&exe);
        command
            .args(["--managed", "--mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if !maps.is_empty() {
            let folder = Path::new(maps);
            if !folder.is_absolute() || !folder.is_dir() {
                return Err(
                    "Choose an existing Maps folder, or clear it for automatic detection.".into(),
                );
            }
            command.arg("--maps-path").arg(folder);
        }

        let mut child = command.spawn().map_err(|e| {
            format!(
                "Could not start {}. Keep the release files together.\n{e}",
                exe.display()
            )
        })?;
        for _ in 0..40 {
            if let Some(code) = child.try_wait().map_err(|e| e.to_string())? {
                return Err(format!(
                    "darpcd stopped ({code}). Check port 2626 and the Maps folder."
                ));
            }
            if self.api.connected().is_ok() {
                self.child = Some(child);
                return Ok(());
            }
            thread::sleep(Duration::from_millis(150));
        }
        Err("MCP did not become ready. Check that the release files match.".into())
    }

    fn stop(&mut self) -> Result<String, String> {
        if let Some(child) = self.child.as_mut() {
            drop(child.stdin.take());
            for _ in 0..50 {
                if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                    self.child = None;
                    return Ok("Server stopped. Any open game stays running.".into());
                }
                thread::sleep(Duration::from_millis(100));
            }
            return Err("The server is still shutting down.".into());
        }
        Err("This server is managed outside the tray.".into())
    }
}
