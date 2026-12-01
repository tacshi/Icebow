//! Translate the loopback authority when a result's port is occupied on this device.
//! The host's result server handles one HTTP request per connection.
use std::io;

use tokio::io::{AsyncRead, AsyncReadExt};

pub(super) async fn head(stream: &mut (impl AsyncRead + Unpin), local: u16, remote: u16) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid result request");
    let mut bytes = Vec::new();
    let mut chunk = [0; 2048];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() > 16 * 1024 {
            return Err(invalid());
        }
        if bytes.windows(4).any(|end| end == b"\r\n\r\n") {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut request = httparse::Request::new(&mut headers);
    let httparse::Status::Complete(end) = request.parse(&bytes).map_err(|_| invalid())? else { return Err(invalid()) };
    let local = format!("127.0.0.1:{local}");
    let remote = format!("127.0.0.1:{remote}");
    let local_origin = format!("http://{local}");
    let remote_origin = format!("http://{remote}");
    let first = bytes.iter().position(|b| *b == b'\n').ok_or_else(invalid)?;
    let mut forwarded = bytes[..=first].to_vec();
    for header in request.headers {
        let mut value = header.value;
        if header.name.eq_ignore_ascii_case("host") {
            if value != local.as_bytes() {
                return Err(invalid());
            }
            value = remote.as_bytes();
        } else if header.name.eq_ignore_ascii_case("origin") {
            if value != local_origin.as_bytes() {
                return Err(invalid());
            }
            value = remote_origin.as_bytes();
        }
        forwarded.extend_from_slice(header.name.as_bytes());
        forwarded.extend_from_slice(b": ");
        forwarded.extend_from_slice(value);
        forwarded.extend_from_slice(b"\r\n");
    }
    forwarded.extend_from_slice(b"\r\n");
    forwarded.extend_from_slice(&bytes[end..]);
    Ok(forwarded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn remapping_preserves_the_result_servers_origin_check() {
        let request = b"POST /api/do/open HTTP/1.1\r\nHost: 127.0.0.1:4000\r\nOrigin: http://127.0.0.1:4000\r\nX-Gannet-Token: kept\r\n\r\n";
        let bytes = head(&mut &request[..], 4000, 5000).await.unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), String::from_utf8_lossy(request).replace(":4000", ":5000"));
        assert!(head(&mut &request[..], 4001, 5000).await.is_err());
        let other =
            String::from_utf8_lossy(request).replace("Origin: http://127.0.0.1:4000", "Origin: http://localhost:3000");
        assert!(head(&mut other.as_bytes(), 4000, 5000).await.is_err());
    }
}
