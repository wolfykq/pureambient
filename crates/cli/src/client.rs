//! Minimal JSON-lines client for the daemon socket.
//!
//! One request per connection: send a single request line, read one response
//! line. Connections are cheap; subscriptions (stage E) will need a dedicated
//! long-lived client.

use std::io::{BufRead, BufReader, Write};

use ambylight_core::{paths, Request, Response};

/// Send one request and wait for one response.
pub fn request(request: &Request) -> Result<Response, std::io::Error> {
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(paths::socket_path())?;
        serde_json::to_writer(&mut stream, request)?;
        stream.write_all(b"\n")?;
        stream.flush()?;
        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "демон закрыл соединение без ответа",
            ));
        }
        serde_json::from_str(&line)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
    }
    #[cfg(not(unix))]
    {
        let _ = request;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "клиент named pipe ещё не реализован",
        ))
    }
}

/// Whether an error means "the daemon is not reachable" (vs. a broken
/// response from a running daemon).
pub fn is_unavailable(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::NotFound
            | std::io::ErrorKind::Unsupported
    )
}
