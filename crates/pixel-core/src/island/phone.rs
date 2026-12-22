//! «Enviar al teléfono»: a page served on the home network that lets a phone
//! download the files of the Shelf and send back files and text. This is the
//! pure part: addresses, routes, forms, the upload parser and the page.
//! Pairing is the address itself: a random 16-character code in the path, shown
//! as a QR on the PC, valid for a few minutes and only for the local network.

use std::net::Ipv4Addr;

/// The page and its code stop working after this long.
pub const EXPIRES_SECS: u64 = 15 * 60;
/// Largest upload accepted (bytes).
pub const MAX_UPLOAD: usize = 512 * 1024 * 1024;
/// Largest text accepted (bytes).
pub const MAX_TEXT: usize = 64 * 1024;
/// Length of the code.
pub const TOKEN_LEN: usize = 16;

/// A code from `bytes` of randomness: lower case letters and digits.
#[must_use]
pub fn token_from(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghjkmnpqrstuvwxyz234567890";
    bytes
        .iter()
        .take(TOKEN_LEN)
        .map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char)
        .collect()
}

/// Whether `text` could be one of our codes (the real check is equality).
#[must_use]
pub fn looks_like_token(text: &str) -> bool {
    text.len() == TOKEN_LEN
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Home networks only: private ranges and link-local. Anything else is refused,
/// so the page is never reachable from the internet side of a router.
#[must_use]
pub fn is_private(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || ip.is_loopback()
}

/// What a request asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Page,
    /// Download of the `n`-th file of the Shelf.
    File(usize),
    Upload,
    Text,
    NotFound,
}

/// Reads `method` and `path` against the session's `token`. A wrong or missing
/// code is `NotFound` for everything: nothing says the server exists.
#[must_use]
pub fn route(method: &str, path: &str, token: &str) -> Route {
    let path = path.split('?').next().unwrap_or("");
    let Some(rest) = path.strip_prefix('/').and_then(|p| p.strip_prefix(token)) else {
        return Route::NotFound;
    };
    match (method, rest) {
        ("GET", "" | "/") => Route::Page,
        ("POST", "/up") => Route::Upload,
        ("POST", "/text") => Route::Text,
        ("GET", file) => file
            .strip_prefix("/f/")
            .and_then(|n| n.parse().ok())
            .map_or(Route::NotFound, Route::File),
        _ => Route::NotFound,
    }
}

/// `%XX` and `+` of a form value.
#[must_use]
pub fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                if let Some(value) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(value);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The `text` field of an `application/x-www-form-urlencoded` body.
#[must_use]
pub fn form_text(body: &str) -> Option<String> {
    body.split('&')
        .find_map(|pair| pair.strip_prefix("text="))
        .map(url_decode)
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
}

/// A file name safe to create in a folder: no path, no odd characters, never empty.
#[must_use]
pub fn safe_file_name(raw: &str) -> String {
    let name = raw.rsplit(['\\', '/']).next().unwrap_or(raw);
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_owned();
    let stem = cleaned.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    if cleaned.is_empty() || reserved {
        "archivo".to_owned()
    } else {
        cleaned.chars().take(120).collect()
    }
}

/// A file out of a `multipart/form-data` body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upload {
    pub name: String,
    pub data: Vec<u8>,
}

/// The `boundary` of a `Content-Type` header.
#[must_use]
pub fn boundary_of(content_type: &str) -> Option<String> {
    let at = content_type.to_ascii_lowercase().find("boundary=")?;
    let b = content_type[at + 9..]
        .split(';')
        .next()?
        .trim()
        .trim_matches('"');
    (!b.is_empty() && b.len() <= 100).then(|| b.to_owned())
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() || from > hay.len() - needle.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// The `filename` of a part's headers, if it is a file.
fn part_filename(head: &str) -> Option<String> {
    head.lines().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("content-disposition").then(|| {
            let key = "filename=\"";
            let from = lower.find(key)? + key.len();
            let len = line[from..].find('"')?;
            Some(line[from..from + len].to_owned())
        })?
    })
}

/// Where the data of one uploaded file sits inside a stored multipart body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartSpan {
    pub name: String,
    pub start: u64,
    pub len: u64,
}

/// Every offset of `needle` in `reader`, reading in chunks (never the whole body).
pub fn find_all_in<R: std::io::Read>(reader: &mut R, needle: &[u8]) -> std::io::Result<Vec<u64>> {
    let mut found = Vec::new();
    if needle.is_empty() {
        return Ok(found);
    }
    let mut buf = vec![0u8; 64 * 1024];
    let mut carry: Vec<u8> = Vec::new();
    // Offset in the stream of the first byte of `carry`.
    let mut base = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(found);
        }
        carry.extend_from_slice(&buf[..n]);
        let mut from = 0;
        while let Some(at) = find(&carry, needle, from) {
            found.push(base + at as u64);
            from = at + needle.len();
        }
        // Keep only a tail that could start a marker cut in two by the chunk.
        let keep = (needle.len() - 1).min(carry.len());
        // Never keep bytes of a marker already counted.
        let drop_to = (carry.len() - keep).max(from);
        carry.drain(..drop_to);
        base += drop_to as u64;
    }
}

/// The files of a multipart body kept in a seekable store (a temporary file),
/// found without loading it: each part's name, where its data starts and how long it is.
pub fn multipart_spans<R: std::io::Read + std::io::Seek>(
    store: &mut R,
    boundary: &str,
) -> std::io::Result<Vec<PartSpan>> {
    let marker = format!("--{boundary}").into_bytes();
    store.seek(std::io::SeekFrom::Start(0))?;
    let marks = find_all_in(store, &marker)?;
    let mut spans = Vec::new();
    for pair in marks.windows(2) {
        let (part_start, next) = (pair[0] + marker.len() as u64, pair[1]);
        if next <= part_start {
            continue;
        }
        // The headers are short: read at most 8 KiB of them.
        let head_len = (next - part_start).min(8 * 1024);
        store.seek(std::io::SeekFrom::Start(part_start))?;
        let mut head = vec![0u8; usize::try_from(head_len).unwrap_or(8 * 1024)];
        store.read_exact(&mut head)?;
        let Some(split) = find(&head, b"\r\n\r\n", 0) else {
            continue;
        };
        let text = String::from_utf8_lossy(&head[..split]).into_owned();
        let start = part_start + split as u64 + 4;
        // The data ends with CRLF before the next marker.
        let end = next.saturating_sub(2).max(start);
        if let Some(name) = part_filename(&text).filter(|n| !n.is_empty()) {
            spans.push(PartSpan {
                name: safe_file_name(&name),
                start,
                len: end - start,
            });
        }
    }
    Ok(spans)
}

/// The files of a multipart body (parts with a `filename`).
#[must_use]
pub fn parse_multipart(body: &[u8], boundary: &str) -> Vec<Upload> {
    let marker = format!("--{boundary}").into_bytes();
    let mut out = Vec::new();
    let mut at = find(body, &marker, 0);
    while let Some(start) = at {
        let part_start = start + marker.len();
        let Some(next) = find(body, &marker, part_start) else {
            break;
        };
        // Between the markers: CRLF headers CRLFCRLF data CRLF.
        let part = &body[part_start..next];
        if let Some(split) = find(part, b"\r\n\r\n", 0) {
            let head = String::from_utf8_lossy(&part[..split]).into_owned();
            let data = &part[split + 4..];
            let data = data.strip_suffix(b"\r\n").unwrap_or(data);
            let filename = part_filename(&head);
            if let Some(name) = filename.filter(|n| !n.is_empty()) {
                out.push(Upload {
                    name: safe_file_name(&name),
                    data: data.to_vec(),
                });
            }
        }
        at = Some(next);
    }
    out
}

/// The `n`-th variant of a name: `a.jpg` (1), `a (2).jpg`, `a (3).jpg`…
#[must_use]
pub fn numbered_name(name: &str, n: u32) -> String {
    if n <= 1 {
        return name.to_owned();
    }
    let (stem, ext) = name.rsplit_once('.').map_or((name, ""), |(s, e)| (s, e));
    if ext.is_empty() {
        format!("{stem} ({n})")
    } else {
        format!("{stem} ({n}).{ext}")
    }
}

/// A name that does not exist yet in `taken`: `a.jpg`, `a (2).jpg`…
#[must_use]
pub fn unique_name(name: &str, taken: &dyn Fn(&str) -> bool) -> String {
    (1..1000)
        .map(|n| numbered_name(name, n))
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| name.to_owned())
}

/// The `Content-Disposition` of a download: a plain-ASCII `filename` for old
/// browsers and the real name in `filename*` (UTF-8, percent-encoded).
#[must_use]
pub fn content_disposition(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%') || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::with_capacity(name.len() * 3);
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

pub fn html_escape(text: &str) -> String {
    text.chars()
        .fold(String::with_capacity(text.len()), |mut s, c| {
            match c {
                '&' => s.push_str("&amp;"),
                '<' => s.push_str("&lt;"),
                '>' => s.push_str("&gt;"),
                '"' => s.push_str("&quot;"),
                '\'' => s.push_str("&#39;"),
                c => s.push(c),
            }
            s
        })
}

/// Words of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageText {
    pub title: &'static str,
    pub files: &'static str,
    pub no_files: &'static str,
    pub send_files: &'static str,
    pub send_button: &'static str,
    pub send_text: &'static str,
    pub text_button: &'static str,
    pub copied: &'static str,
    pub nothing_copied: &'static str,
    pub done: &'static str,
    pub rtl: bool,
}

pub const PAGE_ES: PageText = PageText {
    title: "Pixel Isla · teléfono",
    files: "Archivos del PC",
    no_files: "No hay archivos en el estante.",
    send_files: "Enviar archivos o fotos al PC",
    send_button: "Enviar",
    send_text: "Enviar texto al portapapeles del PC",
    text_button: "Enviar texto",
    copied: "Últimos textos copiados en el PC",
    nothing_copied: "Todavía nada.",
    done: "Hecho. Puedes volver atrás.",
    rtl: false,
};

pub const PAGE_EN: PageText = PageText {
    title: "Pixel Isla · phone",
    files: "Files on the PC",
    no_files: "There are no files on the shelf.",
    send_files: "Send files or photos to the PC",
    send_button: "Send",
    send_text: "Send text to the PC clipboard",
    text_button: "Send text",
    copied: "Last texts copied on the PC",
    nothing_copied: "Nothing yet.",
    done: "Done. You can go back.",
    rtl: false,
};

/// What the page shows.
pub struct PageData<'a> {
    pub token: &'a str,
    pub files: &'a [(String, u64)],
    /// `None` = the setting is off: the PC's texts are not shown.
    pub texts: Option<&'a [String]>,
    pub done: bool,
}

/// The page: plain HTML and no scripts (nothing to run on the phone).
#[must_use]
pub fn render_page(data: &PageData<'_>, t: &PageText) -> String {
    let dir = if t.rtl { " dir=\"rtl\"" } else { "" };
    let mut html = format!(
        "<!doctype html><html{dir}><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title><style>body{{font-family:system-ui,sans-serif;background:#0b0b0d;color:#f2f2f5;margin:0;padding:16px;max-width:560px;margin:auto}}h1{{font-size:20px}}h2{{font-size:15px;margin-top:26px;color:#b8b8c0}}a{{color:#8ab4ff;display:block;padding:10px 0;border-bottom:1px solid #26262c;text-decoration:none}}input,textarea,button{{font-size:16px;width:100%;box-sizing:border-box;margin:6px 0;padding:10px;border-radius:10px;border:1px solid #333;background:#17171b;color:#f2f2f5}}button{{background:#f2f2f5;color:#0b0b0d;border:0;font-weight:600}}.t{{background:#17171b;border-radius:10px;padding:10px;margin:6px 0;white-space:pre-wrap;word-break:break-word}}.ok{{background:#12361f;border-radius:10px;padding:10px}}</style></head><body><h1>{}</h1>",
        html_escape(t.title),
        html_escape(t.title)
    );
    if data.done {
        html.push_str(&format!("<p class=\"ok\">{}</p>", html_escape(t.done)));
    }
    html.push_str(&format!("<h2>{}</h2>", html_escape(t.files)));
    if data.files.is_empty() {
        html.push_str(&format!("<p>{}</p>", html_escape(t.no_files)));
    }
    for (i, (name, size)) in data.files.iter().enumerate() {
        html.push_str(&format!(
            "<a href=\"/{}/f/{i}\" download><bdi>{}</bdi> · <bdi>{} KB</bdi></a>",
            data.token,
            html_escape(name),
            (size / 1024).max(1)
        ));
    }
    html.push_str(&format!(
        "<h2>{}</h2><form method=\"post\" action=\"/{}/up\" enctype=\"multipart/form-data\"><input type=\"file\" name=\"f\" multiple><button type=\"submit\">{}</button></form>",
        html_escape(t.send_files),
        data.token,
        html_escape(t.send_button)
    ));
    html.push_str(&format!(
        "<h2>{}</h2><form method=\"post\" action=\"/{}/text\"><textarea name=\"text\" rows=\"3\"></textarea><button type=\"submit\">{}</button></form>",
        html_escape(t.send_text),
        data.token,
        html_escape(t.text_button)
    ));
    if let Some(texts) = data.texts {
        html.push_str(&format!("<h2>{}</h2>", html_escape(t.copied)));
        if texts.is_empty() {
            html.push_str(&format!("<p>{}</p>", html_escape(t.nothing_copied)));
        }
        for text in texts.iter().take(5) {
            html.push_str(&format!("<div class=\"t\">{}</div>", html_escape(text)));
        }
    }
    html.push_str("</body></html>");
    html
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    const TOKEN: &str = "abcdefgh23456789";

    #[test]
    fn the_code_is_16_characters_of_a_small_alphabet() {
        let token = token_from(&[
            0, 1, 2, 3, 250, 251, 252, 253, 7, 8, 9, 10, 11, 12, 13, 14, 99,
        ]);
        assert_eq!(token.len(), TOKEN_LEN);
        assert!(looks_like_token(&token));
        assert!(!looks_like_token("ABCDEFGH23456789"));
        assert!(!looks_like_token("short"));
    }

    #[test]
    fn only_the_home_network_is_served() {
        for ip in [
            "192.168.1.20",
            "10.0.0.7",
            "172.16.5.1",
            "172.31.255.1",
            "169.254.3.3",
            "127.0.0.1",
        ] {
            assert!(
                is_private(ip.parse().unwrap_or(Ipv4Addr::UNSPECIFIED)),
                "{ip}"
            );
        }
        for ip in ["8.8.8.8", "172.32.0.1", "1.1.1.1", "100.64.0.1"] {
            assert!(
                !is_private(ip.parse().unwrap_or(Ipv4Addr::UNSPECIFIED)),
                "{ip}"
            );
        }
    }

    #[test]
    fn a_wrong_code_finds_nothing_anywhere() {
        assert_eq!(route("GET", &format!("/{TOKEN}"), TOKEN), Route::Page);
        assert_eq!(route("GET", &format!("/{TOKEN}/?x=1"), TOKEN), Route::Page);
        assert_eq!(
            route("GET", &format!("/{TOKEN}/f/3"), TOKEN),
            Route::File(3)
        );
        assert_eq!(route("POST", &format!("/{TOKEN}/up"), TOKEN), Route::Upload);
        assert_eq!(route("POST", &format!("/{TOKEN}/text"), TOKEN), Route::Text);
        for (m, p) in [
            ("GET", "/"),
            ("GET", "/wrongcode0000000"),
            ("GET", "/abcdefgh23456789x"),
            ("GET", "/abcdefgh23456789/f/x"),
            ("GET", "/abcdefgh23456789/f/-1"),
            ("PUT", "/abcdefgh23456789"),
            ("GET", "/abcdefgh23456789/up"),
        ] {
            assert_eq!(route(m, p, TOKEN), Route::NotFound, "{m} {p}");
        }
    }

    #[test]
    fn forms_and_names_are_cleaned() {
        assert_eq!(
            form_text("text=hola+mundo%21&x=1").as_deref(),
            Some("hola mundo!")
        );
        assert_eq!(form_text("text=").as_deref(), None);
        assert_eq!(form_text("a=b"), None);
        assert_eq!(url_decode("%C3%A1%zz%"), "á%zz%");
        assert_eq!(safe_file_name(r"C:\x\..\a:b?.jpg"), "a_b_.jpg");
        assert_eq!(safe_file_name("../../evil.exe"), "evil.exe");
        assert_eq!(safe_file_name("CON.txt"), "archivo");
        assert_eq!(safe_file_name("..."), "archivo");
        assert_eq!(unique_name("a.jpg", &|n| n == "a.jpg"), "a (2).jpg");
        assert_eq!(unique_name("a", &|n| n == "a" || n == "a (2)"), "a (3)");
    }

    #[test]
    fn an_upload_is_cut_out_of_the_multipart_body() {
        let body = b"--XyZ\r\nContent-Disposition: form-data; name=\"f\"; filename=\"foto 1.jpg\"\r\nContent-Type: image/jpeg\r\n\r\nABC\r\n\x00DEF\r\n--XyZ\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nhola\r\n--XyZ\r\nContent-Disposition: form-data; name=\"f\"; filename=\"..\\\\x.txt\"\r\n\r\nzz\r\n--XyZ--\r\n";
        let ups = parse_multipart(body, "XyZ");
        assert_eq!(ups.len(), 2);
        assert_eq!(ups[0].name, "foto 1.jpg");
        assert_eq!(ups[0].data, b"ABC\r\n\x00DEF");
        assert_eq!(ups[1].name, "x.txt");
        assert_eq!(
            boundary_of("multipart/form-data; boundary=\"XyZ\""),
            Some("XyZ".into())
        );
        assert_eq!(boundary_of("text/plain"), None);
        assert!(parse_multipart(b"basura", "XyZ").is_empty());
    }

    #[test]
    fn spans_of_a_stored_body_match_the_in_memory_parser() {
        let mut body = Vec::new();
        body.extend_from_slice(
            b"--B\r\nContent-Disposition: form-data; name=\"f\"; filename=\"../a.jpg\"\r\n\r\n",
        );
        // Data that is bigger than a read chunk and contains a lone dash pair.
        let data_a: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        body.extend_from_slice(&data_a);
        body.extend_from_slice(b"\r\n--B\r\nContent-Disposition: form-data; name=\"t\"\r\n\r\ntexto\r\n--B\r\nContent-Disposition: form-data; name=\"f\"; filename=\"b.txt\"\r\n\r\nXY\r\n--B--\r\n");
        let spans = multipart_spans(&mut std::io::Cursor::new(&body), "B").unwrap();
        assert_eq!(spans.len(), 2);
        let memory = parse_multipart(&body, "B");
        for (span, upload) in spans.iter().zip(&memory) {
            assert_eq!(span.name, upload.name);
            let start = usize::try_from(span.start).unwrap();
            assert_eq!(
                &body[start..start + usize::try_from(span.len).unwrap()],
                &upload.data[..]
            );
        }
    }

    #[test]
    fn a_marker_cut_between_two_chunks_is_still_found() {
        // Place the marker so that it straddles the 64 KiB read boundary.
        let mut body = vec![b'x'; 64 * 1024 - 2];
        body.extend_from_slice(b"--BOUND");
        body.extend_from_slice(&[b'y'; 100]);
        let found = find_all_in(&mut std::io::Cursor::new(&body), b"--BOUND").unwrap();
        assert_eq!(found, vec![64 * 1024 - 2]);
    }

    #[test]
    fn download_names_keep_their_accents_for_the_phone() {
        let header = content_disposition("Canción \"1\".mp3");
        assert!(
            header.starts_with("attachment; filename=\"Canci_n _1_.mp3\";"),
            "{header}"
        );
        assert!(
            header.contains("filename*=UTF-8''Canci%C3%B3n%20%221%22.mp3"),
            "{header}"
        );
        assert!(!header.contains('\r') && !header.contains('\n'));
        assert_eq!(numbered_name("a.jpg", 2), "a (2).jpg");
        assert_eq!(numbered_name("a", 3), "a (3)");
    }

    #[test]
    fn the_page_has_no_scripts_and_escapes_everything() {
        let files = vec![("<b>x</b>.png".to_owned(), 2048)];
        let texts = vec!["<script>alert(1)</script>".to_owned()];
        let page = render_page(
            &PageData {
                token: TOKEN,
                files: &files,
                texts: Some(&texts),
                done: true,
            },
            &PAGE_ES,
        );
        assert!(!page.contains("<script"), "no scripts");
        assert!(page.contains("&lt;b&gt;x&lt;/b&gt;.png") && page.contains("&lt;script&gt;"));
        assert!(page.contains(&format!("/{TOKEN}/f/0")) && page.contains(&format!("/{TOKEN}/up")));
        assert!(!page.contains("Todavía") && page.contains("Últimos textos"));
        let hidden = render_page(
            &PageData {
                token: TOKEN,
                files: &[],
                texts: None,
                done: false,
            },
            &PAGE_EN,
        );
        assert!(!hidden.contains("Last texts") && hidden.contains("no files"));
    }
}
