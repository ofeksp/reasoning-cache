//! Negative fixture: opens a TCP connection, so the component imports `wasi:sockets` (D28).

/// The semantic function.
pub fn run() -> Result<(), String> {
    let stream = std::net::TcpStream::connect("127.0.0.1:80").map_err(|e| e.to_string())?;
    let peer = stream.peer_addr().map_err(|e| e.to_string())?;
    arc_guest::narrate(&peer.to_string()).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);
