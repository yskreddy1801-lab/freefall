//! Direct child ownership for the desktop's loopback brain. No discovery of
//! arbitrary listeners. The credential is only sent after exact TCP peer
//! ownership is verified. Keep this owner alive while using the transport.

use std::fmt::Write;
use std::net::{SocketAddr, SocketAddrV4, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use freefall_client_core::protocol::SESSION_PATH;
use freefall_client_core::transport::{Incoming, Transport, WsTransport};
use windows::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_CONNECTIONS};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

use crate::brain_process::BrainProcess;

const MAX_TABLE_BYTES: u32 = 16 * 1024 * 1024;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const AF_INET: u32 = 2;
const TCP_ESTABLISHED: u32 = 5;

fn credential() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    // SAFETY: system RNG, no algorithm handle, valid mutable byte buffer.
    let status = unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status.is_err() {
        return Err("Windows random generator failed".into());
    }
    let mut token = String::with_capacity(64);
    for byte in bytes {
        write!(&mut token, "{byte:02x}").expect("writing to String cannot fail");
    }
    Ok(token)
}

fn tcp_table() -> Result<Vec<u32>, String> {
    let mut size = 0;
    // SAFETY: null buffer requests the required length; size is writable.
    let status = unsafe { GetExtendedTcpTable(None, &mut size, false, AF_INET, TCP_TABLE_OWNER_PID_CONNECTIONS, 0) };
    if status != ERROR_INSUFFICIENT_BUFFER {
        return Err(format!("TCP owner table sizing failed: {status}"));
    }
    for _ in 0..3 {
        if !(4..=MAX_TABLE_BYTES).contains(&size) {
            return Err("invalid TCP owner table size".into());
        }
        // MIB_TCPTABLE_OWNER_PID: DWORD count followed by rows of six DWORDs.
        // u32 storage provides the required alignment and initialized bytes.
        let mut words = vec![0u32; (size as usize).div_ceil(4)];
        let capacity = (words.len() * 4) as u32;
        size = capacity;
        // SAFETY: allocated, aligned buffer; size is its capacity in bytes.
        let status = unsafe {
            GetExtendedTcpTable(
                Some(words.as_mut_ptr().cast()),
                &mut size,
                false,
                AF_INET,
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if status != 0 || size > capacity || size < 4 || size % 4 != 0 {
            return Err(format!("TCP owner table query failed: {status}"));
        }
        words.truncate(size as usize / 4);
        return Ok(words);
    }
    Err("TCP owner table changed repeatedly".into())
}

fn matches_endpoint(address: u32, port: u32, endpoint: SocketAddrV4) -> bool {
    address.to_ne_bytes() == endpoint.ip().octets() && u16::from_be(port as u16) == endpoint.port()
}

/// Check the reverse tuple (server-side established socket), not just a listener.
pub fn owns_connection(stream: &TcpStream, pid: u32) -> Result<(), String> {
    let (SocketAddr::V4(client), SocketAddr::V4(server)) = (
        stream.local_addr().map_err(|e| e.to_string())?,
        stream.peer_addr().map_err(|e| e.to_string())?,
    ) else {
        return Err("owned brain requires IPv4".into());
    };
    if !client.ip().is_loopback() || !server.ip().is_loopback() {
        return Err("owned brain requires loopback".into());
    }
    let words = tcp_table()?;
    let count = words[0] as usize;
    if count > (words.len() - 1) / 6 {
        return Err("truncated TCP owner table".into());
    }
    let mut matching = words[1..].chunks_exact(6).take(count).filter(|row| {
        row[0] == TCP_ESTABLISHED
            && matches_endpoint(row[1], row[2], server)
            && matches_endpoint(row[3], row[4], client)
    });
    match (matching.next(), matching.next()) {
        (Some(row), None) if row[5] == pid => Ok(()),
        _ => Err("connected socket does not belong to the owned brain".into()),
    }
}

pub struct OwnedBrain {
    child: BrainProcess,
    token: String,
    port: u16,
}

impl OwnedBrain {
    pub fn spawn(python: &Path, port: u16, provider: &str) -> Result<Self, String> {
        let token = credential()?;
        let child = BrainProcess::spawn_authenticated(python, port, provider, &token).map_err(|e| e.to_string())?;
        Ok(Self { child, token, port })
    }

    pub(crate) fn spawn_offline(python: &Path, port: u16) -> Result<Self, String> {
        let token = credential()?;
        let child = BrainProcess::spawn_offline(python, port, &token).map_err(|e| e.to_string())?;
        Ok(Self { child, token, port })
    }

    pub(crate) fn spawn_speech(python: &Path, port: u16, fixture: bool) -> Result<Self, String> {
        let token = credential()?;
        let child = BrainProcess::spawn_speech(python, port, &token, fixture).map_err(|e| e.to_string())?;
        Ok(Self { child, token, port })
    }

    pub(crate) fn spawn_live_fixture(python: &Path, port: u16) -> Result<Self, String> {
        let token = credential()?;
        let child = BrainProcess::spawn_live_fixture(python, port, &token).map_err(|e| e.to_string())?;
        Ok(Self { child, token, port })
    }

    pub(crate) fn spawn_live_device(python: &Path, port: u16) -> Result<Self, String> {
        let token = credential()?;
        let child = BrainProcess::spawn_live_device(python, port, &token).map_err(|e| e.to_string())?;
        Ok(Self { child, token, port })
    }

    pub(crate) fn spawn_realtime(
        python: &Path,
        port: u16,
        provider: &crate::desktop_provider::PreparedProvider,
        fixture: bool,
        screen: bool,
    ) -> Result<Self, String> {
        let token = credential()?;
        let child =
            BrainProcess::spawn_realtime(python, port, &token, provider, fixture, screen).map_err(|e| e.to_string())?;
        Ok(Self { child, token, port })
    }

    pub(crate) fn spawn_cloud(
        python: &Path,
        port: u16,
        provider: &crate::desktop_provider::PreparedProvider,
        launch_only: bool,
        private_app: Option<&str>,
        mode: freefall_client_core::protocol::Mode,
    ) -> Result<Self, String> {
        let token = credential()?;
        let child = BrainProcess::spawn_cloud(python, port, &token, provider, launch_only, private_app, mode)
            .map_err(|e| e.to_string())?;
        Ok(Self { child, token, port })
    }

    fn ensure_running(&mut self) -> Result<(), String> {
        if self.child.try_wait().map_err(|e| e.to_string())?.is_some() {
            return Err("owned brain exited".into());
        }
        Ok(())
    }

    /// Attempt one connection. The caller may retry startup failures within a
    /// bounded deadline; never use WsTransport::connect as a fallback.
    pub fn connect(&mut self, timeout: Duration) -> Result<WsTransport, String> {
        self.ensure_running()?;
        let pid = self.child.id();
        let url = format!("ws://127.0.0.1:{}{SESSION_PATH}", self.port);
        let transport =
            WsTransport::connect_verified(&url, timeout, &self.token, |stream| owns_connection(stream, pid))?;
        self.ensure_running()?;
        Ok(transport)
    }

    /// Keep the child and its authenticated connection in one object.
    /// Startup is bounded and cooperatively cancellable; no fallback to an
    /// unverified connection. A slow individual handshake is still bounded
    /// by the socket timeout, not an immediate cancellation primitive.
    pub fn into_transport(mut self, budget: Duration, cancelled: impl Fn() -> bool) -> Result<OwnedTransport, String> {
        let start = Instant::now();
        loop {
            if cancelled() {
                return Err("desktop startup cancelled".into());
            }
            let remaining = budget.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err("owned brain startup deadline exceeded".into());
            }
            self.ensure_running()?;
            if let Ok(connection) = self.connect(remaining.min(Duration::from_millis(500))) {
                if cancelled() {
                    return Err("desktop startup cancelled".into());
                }
                return Ok(OwnedTransport {
                    connection,
                    owner: self,
                });
            }
            self.ensure_running()?;
            std::thread::sleep(remaining.min(Duration::from_millis(50)));
        }
    }
}

/// Field order closes the WebSocket before terminating the child. The
/// credential never leaves the owner except for the verified handshake.
pub struct OwnedTransport {
    connection: WsTransport,
    owner: OwnedBrain,
}

impl Transport for OwnedTransport {
    fn send_text(&mut self, text: String) -> Result<(), String> {
        self.owner.ensure_running()?;
        self.connection.send_text(text)
    }

    fn send_binary(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        self.owner.ensure_running()?;
        self.connection.send_binary(bytes)
    }

    fn recv(&mut self, timeout: Duration) -> Result<Option<Incoming>, String> {
        self.owner.ensure_running()?;
        self.connection.recv(timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn tokens_are_random_hex() {
        let first = credential().unwrap();
        let second = credential().unwrap();
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn exact_socket_owner_is_required() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_accepted, _) = listener.accept().unwrap();
        assert!(owns_connection(&stream, std::process::id()).is_ok());
        assert!(owns_connection(&stream, 0).is_err());
    }
}
