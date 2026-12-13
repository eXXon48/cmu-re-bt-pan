//! Read-only status socket for the HMI: every client gets the current status on connect and
//! each change afterwards. Incoming frames are ignored.

use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use tungstenite::{Message, WebSocket};

pub const ADDR: &str = "127.0.0.1:2779";

#[derive(Default)]
struct Shared {
    last: String,
    clients: Vec<WebSocket<TcpStream>>,
}

#[derive(Clone)]
pub struct Hub(Arc<Mutex<Shared>>);

impl Hub {
    pub fn bind() -> std::io::Result<Hub> {
        let listener = TcpListener::bind(ADDR)?;
        let hub = Hub(Arc::default());
        let h = hub.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let h = h.clone();
                // the handshake runs off the accept loop so a stalled client blocks nobody else
                std::thread::spawn(move || h.add(stream));
            }
        });
        Ok(hub)
    }

    fn add(&self, stream: TcpStream) {
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
        let Ok(mut ws) = tungstenite::accept(stream) else {
            return;
        };
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !s.last.is_empty() && ws.send(Message::text(s.last.clone())).is_err() {
            return;
        }
        s.clients.push(ws);
    }

    /// Sends `json` to every client; clients whose write fails are dropped.
    pub fn publish(&self, json: &str) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.last = json.to_string();
        s.clients
            .retain_mut(|ws| ws.send(Message::text(json.to_string())).is_ok());
    }
}
