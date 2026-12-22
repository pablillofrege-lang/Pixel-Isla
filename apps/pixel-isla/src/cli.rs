//! Commands that talk to a running Pixel Isla through its local API:
//! `pixel-isla --tile ci main passing`.

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};

use anyhow::{Context, Result, bail};

/// Percent-encodes everything that is not an unreserved URL character.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The GET request of `--tile <id> <title> [value] [state]`.
pub fn tile_request(
    port: u16,
    id: &str,
    title: &str,
    value: Option<&str>,
    state: Option<&str>,
) -> String {
    let mut target = format!("/tile?id={}&title={}", encode(id), encode(title));
    if let Some(value) = value {
        target.push_str(&format!("&value={}", encode(value)));
    }
    if let Some(state) = state {
        target.push_str(&format!("&state={}", encode(state)));
    }
    format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
}

fn status_of(answer: &str) -> Option<u16> {
    answer.split_whitespace().nth(1)?.parse().ok()
}

fn send(port: u16, request: &str) -> Result<u16> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))
        .with_context(|| format!("Pixel Isla no responde en el puerto {port}: ¿está abierto?"))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(request.as_bytes())?;
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    status_of(&answer).context("respuesta no válida de Pixel Isla")
}

/// The GET request of `--shelf <path>`.
pub fn shelf_request(port: u16, path: &str) -> String {
    format!(
        "GET /shelf?path={} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
        encode(path)
    )
}

/// `--shelf <ruta> [ruta...]`: adds file(s) to the running island's Shelf.
pub fn shelf(args: &[&str]) -> Result<()> {
    if args.is_empty() {
        bail!("uso: pixel-isla --shelf <ruta> [ruta...]");
    }
    let config = pixel_config::load(&pixel_config::default_path())
        .ok()
        .flatten()
        .unwrap_or_default();
    let port = config.island.api.port;
    for path in args {
        let request = shelf_request(port, path);
        match send(port, &request)? {
            204 => {}
            400 => bail!("la ruta para el estante no es válida"),
            403 => bail!("Pixel Isla rechazó la petición"),
            other => bail!("Pixel Isla contestó {other}"),
        }
    }
    Ok(())
}

/// `--tile <id> <title> [value] [state]`: puts a tile in the island's card.
pub fn tile(args: &[&str]) -> Result<()> {
    let (id, title, rest) = match args {
        [id, title, rest @ ..] => (*id, *title, rest),
        _ => bail!("uso: pixel-isla --tile <id> <título> [valor] [estado]"),
    };
    let config = pixel_config::load(&pixel_config::default_path())
        .ok()
        .flatten()
        .unwrap_or_default();
    let port = config.island.api.port;
    let request = tile_request(port, id, title, rest.first().copied(), rest.get(1).copied());
    match send(port, &request)? {
        204 => Ok(()),
        400 => bail!("el mosaico necesita un id y un título o un valor"),
        403 => bail!("Pixel Isla rechazó la petición"),
        other => bail!("Pixel Isla contestó {other}"),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_tile_request_encodes_and_carries_only_what_was_given() {
        assert_eq!(
            tile_request(47824, "ci", "main", Some("passing"), None),
            "GET /tile?id=ci&title=main&value=passing HTTP/1.1\r\nHost: 127.0.0.1:47824\r\nConnection: close\r\n\r\n"
        );
        let odd = tile_request(1, "a b", "x&y=z", None, Some("ok"));
        assert!(
            odd.starts_with("GET /tile?id=a%20b&title=x%26y%3Dz&state=ok HTTP/1."),
            "{odd}"
        );
        assert!(!odd.contains("value="));
        assert_eq!(encode("ñ"), "%C3%B1");
    }

    #[test]
    fn the_shelf_request_encodes_windows_paths() {
        let req = shelf_request(47824, r"C:\renders\final.mp4");
        assert!(
            req.starts_with("GET /shelf?path=C%3A%5Crenders%5Cfinal.mp4 HTTP/1.1\r\n"),
            "{req}"
        );
    }

    #[test]
    fn the_status_line_is_read() {
        assert_eq!(status_of("HTTP/1.1 204 No Content\r\n\r\n"), Some(204));
        assert_eq!(status_of("basura"), None);
    }

    #[test]
    fn a_missing_island_is_an_error_not_a_hang() {
        // Port 9 (discard) is closed on a normal PC; either way it returns fast.
        let started = std::time::Instant::now();
        let _ = send(9, "GET / HTTP/1.1\r\n\r\n");
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
