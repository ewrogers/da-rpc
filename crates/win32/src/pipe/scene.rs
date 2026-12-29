//! Independent, single-request connections. A slow reader never occupies the
//! command pipe. The endpoint exists only for the lifetime of its controller.
use super::{PipeClient, PipeServer, StopEvent, pipe_name};
use darpc_protocol::scene::{self, Scene};
use std::{io, thread};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_DATA, ERROR_PIPE_BUSY},
    System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, WaitNamedPipeW},
};

const IO_TIMEOUT_MS: u32 = 1_500;

fn name(pid: u32) -> String {
    format!("{}-scene-v1", pipe_name(pid))
}

fn client_pid(server: &PipeServer) -> io::Result<u32> {
    let mut pid = 0;
    // SAFETY: the connected server handle and output live through this call.
    if unsafe { GetNamedPipeClientProcessId(server.stream.handle.raw(), &raw mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

pub struct Server {
    stop: StopEvent,
    worker: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub fn start(
        control: &PipeServer,
        instance: [u8; 16],
        read_scene: fn() -> Option<Scene>,
    ) -> io::Result<Self> {
        let controller = client_pid(control)?;
        let stop = StopEvent::new()?;
        let shutdown = stop.clone();
        let mut server = PipeServer::bind_named(&name(std::process::id()), stop.clone(), 65536)?;
        let worker = thread::Builder::new()
            .name("scene-transfer".into())
            .spawn(move || {
                while !shutdown.is_signaled() {
                    server.stream.timeout_ms = u32::MAX;
                    match server.accept() {
                        Ok(()) => {
                            server.stream.timeout_ms = IO_TIMEOUT_MS;
                            if client_pid(&server).ok() == Some(controller) {
                                let _ = respond(&server, instance, read_scene);
                            }
                        }
                        // A client may close before ConnectNamedPipe runs.
                        Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA as i32) => {}
                        Err(_) => break,
                    }
                    if server.disconnect().is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop.signal();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn respond(
    server: &PipeServer,
    instance: [u8; 16],
    read_scene: fn() -> Option<Scene>,
) -> io::Result<()> {
    let mut request = [0; 20];
    server.stream.read_exact(&mut request)?;
    if request != scene::request(instance) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let frame = read_scene();
    server
        .stream
        .write_all(&scene::response(frame.as_ref().map(|s| s.format)))?;
    if let Some(frame) = frame {
        server.stream.write_all(&frame.pixels[..])?;
    }
    // DisconnectNamedPipe discards unread bytes. Wait for the peer to finish
    // reading, with the same interruptible timeout as the rest of the exchange.
    server.stream.read_exact(&mut [0])
}

pub fn capture(pid: u32, instance: [u8; 16]) -> io::Result<Option<Scene>> {
    let name = name(pid);
    let mut client = match PipeClient::connect_named(&name) {
        // The preceding client can finish just before the server disconnects
        // the old instance. Wait once on the daemon worker, before sending.
        Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
            let wide = super::wide(&name);
            // SAFETY: wide is a live, nul-terminated local pipe name.
            if unsafe { WaitNamedPipeW(wide.as_ptr(), 100) } == 0 {
                return Err(io::Error::last_os_error());
            }
            PipeClient::connect_named(&name)?
        }
        other => other?,
    };
    let stream = &mut client.stream;
    stream.timeout_ms = IO_TIMEOUT_MS;
    let mut owner = 0;
    // SAFETY: the connected client handle and output live through this call.
    if unsafe { GetNamedPipeServerProcessId(stream.handle.raw(), &raw mut owner) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if owner != pid {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    stream.write_all(&scene::request(instance))?;
    let mut header = [0; 5];
    stream.read_exact(&mut header)?;
    let result = if let Some(format) = scene::decode_response(header)? {
        let mut pixels = scene::buffer();
        stream.read_exact(&mut pixels[..])?;
        Some(Scene { format, pixels })
    } else {
        None
    };
    stream.write_all(&[1])?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use darpc_protocol::scene::Format;

    #[test]
    fn scene_requires_matching_instance_and_disconnect_interrupts_partial_requests() {
        let pid = std::process::id();
        let control = PipeServer::bind_named(
            &format!("{}-control-test", pipe_name(pid)),
            StopEvent::new().unwrap(),
            4096,
        )
        .unwrap();
        let _peer = PipeClient::connect_named(&format!("{}-control-test", pipe_name(pid))).unwrap();
        control.accept().unwrap();
        let server = Server::start(&control, [7; 16], || {
            Some(Scene {
                format: Format::Rgb565,
                pixels: scene::buffer(),
            })
        })
        .unwrap();
        for _ in 0..5 {
            assert!(capture(pid, [8; 16]).is_err());
            let scene = capture(pid, [7; 16]).unwrap().unwrap();
            assert_eq!(scene.format, Format::Rgb565);
            assert!(scene.pixels.iter().all(|&v| v == 255));
        }
        drop(server);
        let server = Server::start(&control, [7; 16], || None).unwrap();
        assert!(capture(pid, [7; 16]).unwrap().is_none());
        drop(server);
        let server = Server::start(&control, [7; 16], || None).unwrap();
        let _stalled = PipeClient::connect_named(&name(pid)).unwrap();
        drop(server);
        assert!(capture(pid, [7; 16]).is_err());
    }
}
