// Adapted from opencode-rune browser-pane, MIT License, Copyright (c) 2026 Anomaly.
//! Authenticated line-delimited viewer connection.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use super::protocol::{EngineMsg, HostMsg};

pub struct Transport {
    writer: Arc<Mutex<UnixStream>>,
    pub messages: mpsc::Receiver<EngineMsg>,
}

impl Transport {
    /// Establish and authenticate before returning, so a caller never treats a rejected viewer as live.
    pub fn connect(path: &Path, token: &str, mach_service: &str) -> Result<Self, String> {
        let mut stream = UnixStream::connect(path).map_err(|e| e.to_string())?;
        let hello = HostMsg::Hello { token, role: "viewer", mach_service, pid: std::process::id(), tab_lifecycle: true };
        write_msg(&mut stream, &hello)?;
        let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        let mut line = String::new();
        if reader.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Err("viewer closed during handshake".into());
        }
        if !matches!(serde_json::from_str::<EngineMsg>(&line), Ok(EngineMsg::HelloOk)) {
            return Err("unexpected viewer handshake reply".into());
        }
        let (tx, messages) = mpsc::channel();
        thread::Builder::new().name("browser-viewer-rx".into()).spawn(move || {
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => if let Ok(msg) = serde_json::from_str(&line) {
                        if tx.send(msg).is_err() { break; }
                    },
                }
            }
        }).map_err(|e| e.to_string())?;
        Ok(Self { writer: Arc::new(Mutex::new(stream)), messages })
    }

    pub fn send(&self, msg: &HostMsg<'_>) -> Result<(), String> {
        let mut stream = self.writer.lock().map_err(|e| e.to_string())?;
        write_msg(&mut stream, msg)
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        if let Ok(stream) = self.writer.lock() { let _ = stream.shutdown(std::net::Shutdown::Both); }
    }
}

fn write_msg(stream: &mut UnixStream, msg: &HostMsg<'_>) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    stream.write_all(&bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn handshake(reply: &'static str) -> Result<(), String> {
        let path = std::env::temp_dir().join(format!("nexus-viewer-{}-{:?}.sock", std::process::id(), thread::current().id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(socket.try_clone().unwrap()).read_line(&mut line).unwrap();
            let value: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(value["type"], "hello");
            assert_eq!(value["token"], "secret");
            assert_eq!(value["role"], "viewer");
            assert_eq!(value["mach_service"], "test.service");
            writeln!(socket, "{reply}").unwrap();
        });
        let result = Transport::connect(&path, "secret", "test.service").map(|_| ());
        server.join().unwrap();
        std::fs::remove_file(path).unwrap();
        result
    }

    #[test]
    fn authenticates_and_rejects_wrong_reply() {
        let result = handshake(r#"{"type":"hello_ok"}"#);
        assert!(result.is_ok(), "{result:?}");
        assert!(handshake(r#"{"type":"tabs","tabs":[]}"#).is_err());
    }
}
