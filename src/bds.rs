//! PAN connect and disconnect requests to the stock Bluetooth service (`com.jci.bds`).
//!
//! `SendCommand(u type, (ay) data)`; `data` is a 44-byte little-endian block: command type,
//! total length, a 24-byte device address (zero: the device is given by id), the device id,
//! the service id and the service type.

use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Generic connect of a service on a device; required before the PAN connect.
pub const CONNECT: u32 = 0x1d;
pub const PAN_CONNECT: u32 = 0x51;
pub const PAN_DISCONNECT: u32 = 0x52;

const BUS: &str = "/tmp/dbus_service_socket";
const SERVICE_ID_NETWORK_CLIENT: u32 = 3;
const SERVICE_TYPE_NETWORK_CLIENT: u32 = 0x400;

/// The 44-byte command block; the device is addressed by id, the address field stays zero.
pub fn payload(kind: u32, device_id: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(44);
    p.extend_from_slice(&kind.to_le_bytes());
    p.extend_from_slice(&44u32.to_le_bytes());
    p.extend_from_slice(&[0; 24]);
    for v in [
        device_id,
        SERVICE_ID_NETWORK_CLIENT,
        SERVICE_TYPE_NETWORK_CLIENT,
    ] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p
}

/// `SendCommand` method call, no reply expected (the policy watches `bnep0` instead).
pub fn encode_send_command(serial: u32, kind: u32, device_id: u32) -> Vec<u8> {
    let mut m = Msg::call(
        serial,
        "com.jci.bds",
        "/com/jci/bds",
        "com.jci.bds",
        "SendCommand",
        "u(ay)",
    );
    m.u32(kind).pad(8).u32(44).raw(&payload(kind, device_id));
    m.bytes()
}

pub fn pan_connect(device_id: u32) -> std::io::Result<()> {
    let mut s = open_bus()?;
    s.write_all(&encode_send_command(2, CONNECT, device_id))?;
    // ponytail: fixed pause between the two commands; wait for the bds signal if it proves short
    std::thread::sleep(Duration::from_secs(1));
    s.write_all(&encode_send_command(3, PAN_CONNECT, device_id))
}

pub fn pan_disconnect(device_id: u32) -> std::io::Result<()> {
    open_bus()?.write_all(&encode_send_command(2, PAN_DISCONNECT, device_id))
}

/// Type of the `SignalConnected_cb` signal: a service on a device came up.
pub const SIGNAL_CONNECTED: u32 = 0x82;
const STATUS_CONNECTED: u32 = 100;
const MATCH_CONNECTED: &str = "type='signal',sender='com.jci.bds',member='SignalConnected_cb'";

/// The device id in a bds signal blob: the u32 after type, length and the 24-byte address.
pub fn device_id(blob: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(blob.get(32..36)?.try_into().ok()?))
}

/// The device id from a whole `SignalConnected_cb` message; `None` for any other message.
pub fn connected_device(msg: &[u8]) -> Option<u32> {
    if msg.get(1) != Some(&4) {
        return None;
    }
    let body =
        msg.get(msg.len() - u32::from_le_bytes(msg.get(4..8)?.try_into().ok()?) as usize..)?;
    let kind = u32::from_le_bytes(body.get(0..4)?.try_into().ok()?);
    let n = u32::from_le_bytes(body.get(8..12)?.try_into().ok()?) as usize;
    if kind != SIGNAL_CONNECTED {
        return None;
    }
    let blob = body.get(12..12 + n)?;
    // Connect attempts that are still running or failed come with other status values.
    if blob.get(44..48)? != STATUS_CONNECTED.to_le_bytes() {
        return None;
    }
    device_id(blob)
}

/// Whole message length from its first 16 bytes (little-endian messages only).
fn frame_len(h: &[u8; 16]) -> usize {
    let body = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
    let fields = u32::from_le_bytes(h[12..16].try_into().unwrap()) as usize;
    (16 + fields).next_multiple_of(8) + body
}

fn encode_add_match() -> Vec<u8> {
    let mut m = Msg::call(
        2,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "AddMatch",
        "s",
    );
    m.u32(MATCH_CONNECTED.len() as u32)
        .raw(MATCH_CONNECTED.as_bytes())
        .raw(&[0]);
    m.bytes()
}

/// Calls `on_id` with the device id each time a service connects on a phone. Returns on a
/// bus error; the caller retries.
pub fn watch_connected(mut on_id: impl FnMut(u32)) -> std::io::Result<()> {
    let mut s = open_bus()?;
    s.write_all(&encode_add_match())?;
    s.set_read_timeout(None)?;
    loop {
        let mut h = [0u8; 16];
        s.read_exact(&mut h)?;
        let mut m = h.to_vec();
        m.resize(frame_len(&h), 0);
        s.read_exact(&mut m[16..])?;
        if let Some(id) = connected_device(&m) {
            on_id(id);
        }
    }
}

const BEGIN: &[u8] = b"BEGIN\r\n";

/// The opening NUL byte and the EXTERNAL auth line for `uid` (hex of its decimal digits).
fn auth_request(uid: u32) -> Vec<u8> {
    let hex: String = uid
        .to_string()
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("\0AUTH EXTERNAL {hex}\r\n").into_bytes()
}

/// Connects, authenticates (EXTERNAL, own uid) and says Hello to the service bus.
fn open_bus() -> std::io::Result<UnixStream> {
    let mut s = UnixStream::connect(BUS)?;
    s.set_read_timeout(Some(Duration::from_secs(1)))?;
    s.set_write_timeout(Some(Duration::from_secs(1)))?;
    s.write_all(&auth_request(std::fs::metadata("/proc/self")?.uid()))?;
    let mut line = [0u8; 128];
    let n = s.read(&mut line)?;
    if !line[..n].starts_with(b"OK") {
        return Err(std::io::Error::other("authentication refused"));
    }
    s.write_all(BEGIN)?;
    let mut hello = Msg::call(
        1,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "Hello",
        "",
    );
    s.write_all(&hello.bytes())?;
    Ok(s)
}

/// D-Bus message in the wire format (little endian), just what these calls need.
struct Msg {
    b: Vec<u8>,
    body: usize,
}

impl Msg {
    /// A method call with flags 1: no reply expected.
    fn call(serial: u32, dest: &str, path: &str, iface: &str, member: &str, sig: &str) -> Msg {
        let mut m = Msg {
            b: vec![b'l', 1, 1, 1, 0, 0, 0, 0],
            body: 0,
        };
        m.b.extend_from_slice(&serial.to_le_bytes());
        m.b.extend_from_slice(&[0; 4]);
        let start = m.b.len();
        m.field(1, b'o', path)
            .field(2, b's', iface)
            .field(3, b's', member)
            .field(6, b's', dest);
        if !sig.is_empty() {
            m.field(8, b'g', sig);
        }
        let n = (m.b.len() - start) as u32;
        m.b[12..16].copy_from_slice(&n.to_le_bytes());
        m.pad(8);
        m.body = m.b.len();
        m
    }

    fn pad(&mut self, a: usize) -> &mut Self {
        while !self.b.len().is_multiple_of(a) {
            self.b.push(0);
        }
        self
    }

    fn sig(&mut self, s: &str) {
        self.b.push(s.len() as u8);
        self.b.extend_from_slice(s.as_bytes());
        self.b.push(0);
    }

    fn field(&mut self, code: u8, ty: u8, v: &str) -> &mut Self {
        self.pad(8).b.push(code);
        self.sig(if ty == b'g' {
            "g"
        } else if ty == b'o' {
            "o"
        } else {
            "s"
        });
        if ty == b'g' {
            self.sig(v);
        } else {
            self.u32(v.len() as u32).b.extend_from_slice(v.as_bytes());
            self.b.push(0);
        }
        self
    }

    fn u32(&mut self, v: u32) -> &mut Self {
        self.pad(4).b.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn raw(&mut self, v: &[u8]) -> &mut Self {
        self.b.extend_from_slice(v);
        self
    }

    fn bytes(&mut self) -> Vec<u8> {
        let n = (self.b.len() - self.body) as u32;
        self.b[4..8].copy_from_slice(&n.to_le_bytes());
        self.b.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_lines_end_in_crlf() {
        assert_eq!(auth_request(1000), b"\0AUTH EXTERNAL 31303030\r\n".to_vec());
        assert_eq!(BEGIN, b"BEGIN\r\n");
    }

    /// A `SignalConnected_cb` as captured on the unit (head of the blob; the rest is zero).
    fn connected_blob() -> Vec<u8> {
        let mut b = vec![0x82, 0, 0, 0, 0xc8, 0x09, 0, 0];
        b.extend_from_slice(&[0x21, 0x2f, 0x1b, 0xe1, 0xbc, 0x48]);
        b.extend_from_slice(b"48:BC:E1:1B:2F:21\0");
        b.extend_from_slice(&[1, 0, 0, 0, 2, 0, 0, 0, 0x10, 0, 0, 0, 0x64, 0, 0, 0]);
        b.resize(0x9c8, 0);
        b
    }

    fn signal(kind: u32, blob: &[u8]) -> Vec<u8> {
        let mut m = Msg::call(
            9,
            "com.jci.bds",
            "/com/jci/bds",
            "com.jci.bds",
            "X",
            "u(ay)",
        );
        m.b[1] = 4; // signal
        m.u32(kind).pad(8).u32(blob.len() as u32).raw(blob);
        m.bytes()
    }

    #[test]
    fn device_id_read_from_blob() {
        assert_eq!(device_id(&connected_blob()), Some(1));
        assert_eq!(device_id(&[0x82, 0, 0, 0]), None);
    }

    #[test]
    fn connected_signal_gives_device_id() {
        let m = signal(SIGNAL_CONNECTED, &connected_blob());
        assert_eq!(connected_device(&m), Some(1));
        let mut failed = connected_blob();
        failed[44] = 0x6b; // a connect attempt still in progress or failed
        assert_eq!(connected_device(&signal(SIGNAL_CONNECTED, &failed)), None);
        assert_eq!(connected_device(&signal(0x83, &connected_blob())), None);
        let mut call = m.clone();
        call[1] = 1; // a method call is not a signal
        assert_eq!(connected_device(&call), None);
    }

    #[test]
    fn frame_len_covers_header_and_body() {
        let m = signal(SIGNAL_CONNECTED, &connected_blob());
        assert_eq!(frame_len(m[..16].try_into().unwrap()), m.len());
    }

    #[test]
    fn add_match_carries_rule() {
        let m = encode_add_match();
        let rule = MATCH_CONNECTED.as_bytes();
        assert!(m.windows(rule.len()).any(|w| w == rule));
        assert!(m.windows(8).any(|w| w == b"AddMatch"));
    }

    #[test]
    fn payload_layout() {
        let p = payload(CONNECT, 7);
        assert_eq!(p.len(), 44);
        assert_eq!(&p[0..8], &[0x1d, 0, 0, 0, 44, 0, 0, 0]);
        assert!(p[8..32].iter().all(|&b| b == 0));
        assert_eq!(&p[32..44], &[7, 0, 0, 0, 3, 0, 0, 0, 0, 4, 0, 0]);
    }

    #[test]
    fn encode_send_command_matches_capture() {
        let m = encode_send_command(5, PAN_CONNECT, 7);
        // header: little endian, method call, no reply expected, version 1, serial 5
        assert_eq!(&m[0..4], &[b'l', 1, 1, 1]);
        assert_eq!(&m[8..12], &5u32.to_le_bytes());
        for s in ["/com/jci/bds", "com.jci.bds", "SendCommand", "u(ay)"] {
            assert!(m.windows(s.len()).any(|w| w == s.as_bytes()), "{s} missing");
        }
        // body: u32 type, pad to 8 for the struct, u32 array length, the payload
        let body_len = u32::from_le_bytes(m[4..8].try_into().unwrap()) as usize;
        let body = &m[m.len() - body_len..];
        let mut want = vec![0x51, 0, 0, 0, 0, 0, 0, 0, 44, 0, 0, 0];
        want.extend(payload(PAN_CONNECT, 7));
        assert_eq!(body, &want[..]);
    }
}
