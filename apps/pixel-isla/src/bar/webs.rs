//! Web shortcuts for the bottom bar: URL validation, safe launch and disk-cached favicons.

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::Read,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use pixel_config::is_valid_web_url;
use pixel_shell::{icons::IconImage, launcher};
use reqwest::{Url, blocking::Client, redirect::Policy};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const MSG_WEB_ICON_READY: u32 = WM_APP + 29;
const MAX_FAVICON_BYTES: usize = 256 * 1024;
const MAX_HTML_BYTES: usize = 128 * 1024;
const MAX_FAVICON_DIM: u32 = 512;
const FAVICON_CACHE_SIDE: u32 = 64;
const MAX_REDIRECTS: usize = 3;
/// Some covers of large sites announce their icons far down.
const MAX_SITE_HTML_BYTES: u64 = 512 * 1024;
const MAX_LOGO_LINKS: usize = 4;
const LOGO_SIDE: u32 = 256;
/// Enough for the largest card: no need to look for a better one.
const GOOD_LOGO: u32 = 120;
const WEB_ICON_RETRY_AFTER: Duration = Duration::from_secs(30 * 60);
const WEB_ICON_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Opens a web shortcut in the default browser ONLY if it passes `http`/`https` validation.
/// Launches on a background thread so the shell never blocks the UI thread or re-enters
/// `wndproc` while `STATE` is borrowed.
/// Returns `true` if the URL was valid and launch was requested.
pub fn open_web_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if !is_valid_web_url(trimmed) {
        return false;
    }
    let url = trimmed.to_owned();
    launcher::on_own_thread(move || launcher::open(&url));
    true
}

/// Normalized origin (`scheme`, lowercase `host`, effective `port`) of a valid `http`/`https` URL.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WebOrigin {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub explicit_port: Option<u16>,
}

impl WebOrigin {
    /// Parses a valid `http://` or `https://` URL into its normalized origin.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if !is_valid_web_url(trimmed) {
            return None;
        }
        let parsed = Url::parse(trimmed).ok()?;
        let scheme = parsed.scheme().to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return None;
        }
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        let port = parsed.port_or_known_default()?;
        Some(Self {
            scheme,
            host,
            port,
            explicit_port: parsed.port(),
        })
    }

    /// Cache key that distinguishes scheme, host and port (`localhost:3000` != `localhost:8080`).
    #[must_use]
    pub fn cache_key(&self) -> String {
        format!("{}_{}_{}", self.scheme, self.host, self.port)
    }

    /// Base origin URL without trailing slash (e.g. `https://app.example.com` or `http://localhost:3000`).
    #[must_use]
    pub fn base_url(&self) -> String {
        match self.explicit_port {
            Some(port) => format!("{}://{}:{port}", self.scheme, self.host),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }
}

/// Checks whether redirecting to `target` stays on the exact same server (host + port)
/// and does not downgrade `https` to `http`.
#[must_use]
fn same_origin_redirect_allowed(origin: &WebOrigin, target: &Url) -> bool {
    let scheme = target.scheme();
    if origin.scheme == "https" && scheme != "https" {
        return false;
    }
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let Some(host) = target.host_str() else {
        return false;
    };
    let Some(port) = target.port_or_known_default() else {
        return false;
    };
    host.eq_ignore_ascii_case(&origin.host) && port == origin.port
}

fn cache_dir() -> PathBuf {
    let base = env::var_os("LOCALAPPDATA")
        .or_else(|| env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    base.join("PixelIsla").join("web-icons")
}

fn cache_file_for_key(key: &str) -> PathBuf {
    let safe: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    cache_dir().join(format!("{safe}.png"))
}

fn decode_png_to_bgra(bytes: &[u8]) -> Option<IconImage> {
    if bytes.is_empty() || bytes.len() > MAX_FAVICON_BYTES {
        return None;
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    // Check header dimensions and buffer size BEFORE allocating memory.
    let header = reader.info();
    if header.width == 0
        || header.height == 0
        || header.width > MAX_FAVICON_DIM
        || header.height > MAX_FAVICON_DIM
    {
        return None;
    }
    let max_buf = (MAX_FAVICON_DIM as usize) * (MAX_FAVICON_DIM as usize) * 4;
    let buf_size = reader.output_buffer_size()?;
    if buf_size == 0 || buf_size > max_buf {
        return None;
    }
    let mut buf = vec![0; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.width == 0
        || info.height == 0
        || info.width > MAX_FAVICON_DIM
        || info.height > MAX_FAVICON_DIM
    {
        return None;
    }
    let data = &buf[..info.buffer_size()];
    let mut bgra = Vec::with_capacity((info.width * info.height * 4) as usize);
    match info.color_type {
        png::ColorType::Rgba => {
            for px in data.as_chunks::<4>().0 {
                let a = u16::from(px[3]);
                bgra.extend_from_slice(&[
                    (u16::from(px[2]) * a / 255) as u8,
                    (u16::from(px[1]) * a / 255) as u8,
                    (u16::from(px[0]) * a / 255) as u8,
                    px[3],
                ]);
            }
        }
        png::ColorType::Rgb => {
            for px in data.as_chunks::<3>().0 {
                bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in data.as_chunks::<2>().0 {
                let a = u16::from(px[1]);
                let g = (u16::from(px[0]) * a / 255) as u8;
                bgra.extend_from_slice(&[g, g, g, px[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in data {
                bgra.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::Indexed => return None,
    }
    Some(IconImage {
        width: info.width,
        height: info.height,
        bgra,
    })
}

fn is_disk_cache_fresh(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified)
        .is_ok_and(|age| age < WEB_ICON_MAX_AGE)
}

/// Encodes premultiplied BGRA pixels into a compact RGBA PNG for disk caching.
fn encode_bgra_to_png(img: &IconImage) -> Option<Vec<u8>> {
    if img.width == 0
        || img.height == 0
        || img.bgra.len() < (img.width as usize) * (img.height as usize) * 4
    {
        return None;
    }
    let mut rgba = Vec::with_capacity((img.width as usize) * (img.height as usize) * 4);
    for px in img.bgra.as_chunks::<4>().0 {
        let a = px[3];
        if a == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        } else {
            let unpre =
                |c: u8| ((u16::from(c) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8;
            rgba.extend_from_slice(&[unpre(px[2]), unpre(px[1]), unpre(px[0]), a]);
        }
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, img.width, img.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }
    Some(out)
}

/// Decodes a raster favicon (`.png`, `.ico`, `.jpg`, `.webp`, `.bmp`, `.gif`)
/// into premultiplied BGRA. Caller initializes COM STA for WIC fallback.
fn decode_favicon_bytes(bytes: &[u8]) -> Option<IconImage> {
    if bytes.is_empty() || bytes.len() > MAX_FAVICON_BYTES {
        return None;
    }
    decode_png_to_bgra(bytes).or_else(|| {
        pixel_shell::imagery::decode(
            bytes,
            FAVICON_CACHE_SIDE,
            u64::from(MAX_FAVICON_DIM) * u64::from(MAX_FAVICON_DIM),
        )
    })
}

/// Extracts an HTML attribute value (quoted or unquoted) from a tag slice.
fn html_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Find attribute name preceded by whitespace.
        let pos = lower[i..].find(attr_name)?;
        let start = i + pos;
        let before_ok = start == 0 || bytes[start - 1].is_ascii_whitespace();
        let after = start + attr_name.len();
        if !before_ok {
            i = after;
            continue;
        }
        let mut j = after;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'=' {
            i = after;
            continue;
        }
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() {
            return None;
        }
        let raw = &tag[j..];
        let val = if let Some(rest) = raw.strip_prefix('"') {
            rest.split('"').next()?
        } else if let Some(rest) = raw.strip_prefix('\'') {
            rest.split('\'').next()?
        } else {
            raw.split(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
                .next()?
        };
        return Some(val.trim().to_owned());
    }
    None
}

/// Extracts raster favicon URLs from `<link rel="...icon..." href="...">` tags
/// in `html`, resolved against `page_url` without downgrading HTTPS to HTTP.
fn extract_icon_links(html: &str, page_url: &Url) -> Vec<String> {
    sized_icon_links(html, page_url)
        .into_iter()
        .map(|(url, _)| url)
        .collect()
}

/// The same links with the side in pixels each one announces.
fn sized_icon_links(html: &str, page_url: &Url) -> Vec<(String, Option<u32>)> {
    let mut preferred = Vec::new();
    let mut fallback = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(rel_pos) = lower[cursor..].find("<link") {
        let start = cursor + rel_pos;
        let after_tag = start + 5;
        if after_tag < lower.len()
            && !lower.as_bytes()[after_tag].is_ascii_whitespace()
            && lower.as_bytes()[after_tag] != b'>'
        {
            cursor = after_tag;
            continue;
        }
        let Some(end_rel) = html[start..].find('>') else {
            break;
        };
        let tag = &html[start..=start + end_rel];
        cursor = start + end_rel + 1;

        let Some(rel) = html_attr(tag, "rel") else {
            continue;
        };
        let is_icon = rel.split_ascii_whitespace().any(|tok| {
            tok.eq_ignore_ascii_case("icon")
                || tok.eq_ignore_ascii_case("apple-touch-icon")
                || tok.eq_ignore_ascii_case("apple-touch-icon-precomposed")
        });
        if !is_icon {
            continue;
        }
        let Some(href) = html_attr(tag, "href") else {
            continue;
        };
        if href.is_empty() || href.to_ascii_lowercase().starts_with("data:") {
            continue;
        }
        let Ok(resolved) = page_url.join(&href) else {
            continue;
        };
        if page_url.scheme() == "https" && resolved.scheme() != "https" {
            continue;
        }
        if resolved.scheme() != "http" && resolved.scheme() != "https" {
            continue;
        }
        let path_lower = resolved.path().to_ascii_lowercase();
        if path_lower.ends_with(".svg") {
            continue;
        }
        let side = html_attr(tag, "sizes").and_then(|sizes| {
            let sides = sizes.split(|c: char| !c.is_ascii_digit());
            sides.filter_map(|side| side.parse().ok()).max()
        });
        let known = |list: &[(String, Option<u32>)], url: &str| list.iter().any(|(u, _)| u == url);
        let url_str = resolved.to_string();
        if path_lower.ends_with(".png") || rel.to_ascii_lowercase().contains("apple-touch-icon") {
            if !known(&preferred, &url_str) {
                preferred.push((url_str, side));
            }
        } else if !known(&fallback, &url_str) {
            fallback.push((url_str, side));
        }
    }
    preferred.extend(fallback);
    preferred
}

fn try_download_favicon(client: &Client, url: &str) -> Option<(Vec<u8>, IconImage)> {
    let resp = client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .ok()?;
    let mut bytes = Vec::new();
    if resp
        .take((MAX_FAVICON_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() > MAX_FAVICON_BYTES
    {
        return None;
    }
    let img = decode_favicon_bytes(&bytes)?;
    let png_bytes = if decode_png_to_bgra(&bytes).is_some() {
        bytes
    } else {
        encode_bgra_to_png(&img)?
    };
    Some((png_bytes, img))
}

fn fetch_favicon_png(origin: &WebOrigin) -> Option<(Vec<u8>, IconImage)> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    // SAFETY: Initializes COM STA for WIC `.ico`/raster decoding on this worker thread.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let result = fetch_favicon_inner(origin);
    if com.is_ok() {
        // SAFETY: Balances `CoInitializeEx` above.
        unsafe { CoUninitialize() };
    }
    result
}

fn fetch_favicon_inner(origin: &WebOrigin) -> Option<(Vec<u8>, IconImage)> {
    let policy_origin = origin.clone();
    let policy = Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.stop()
        } else if same_origin_redirect_allowed(&policy_origin, attempt.url()) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    let client = Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(policy)
        .build()
        .ok()?;
    let base = origin.base_url();
    let direct_candidates = [
        format!("{base}/apple-touch-icon.png"),
        format!("{base}/favicon.png"),
        format!("{base}/favicon.ico"),
    ];
    for url in direct_candidates {
        if let Some(found) = try_download_favicon(&client, &url) {
            return Some(found);
        }
    }

    // Fallback: inspect `<link rel="icon" ...>` in the site's landing HTML
    // (no cookies or personal headers).
    let page_url = Url::parse(&format!("{base}/")).ok()?;
    let resp = client
        .get(page_url.as_str())
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .ok()?;
    let final_url = resp.url().clone();
    let mut html_bytes = Vec::new();
    if resp
        .take(MAX_HTML_BYTES as u64)
        .read_to_end(&mut html_bytes)
        .is_err()
    {
        return None;
    }
    let html = String::from_utf8_lossy(&html_bytes);
    let links = extract_icon_links(&html, &final_url);
    if links.is_empty() {
        return None;
    }
    // Icon links may live on a same-scheme HTTPS CDN; never downgrade HTTPS to HTTP.
    let require_https = origin.scheme == "https";
    let asset_client = Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(Policy::custom(move |attempt| {
            let scheme = attempt.url().scheme();
            if attempt.previous().len() >= MAX_REDIRECTS
                || (require_https && scheme != "https")
                || !matches!(scheme, "http" | "https")
            {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .ok()?;
    for url in links.into_iter().take(6) {
        if let Some(found) = try_download_favicon(&asset_client, &url) {
            return Some(found);
        }
    }
    None
}

/// `false` for the addresses of this PC and of the home network: a site has no
/// business sending us there.
fn is_public(url: &Url) -> bool {
    url.scheme() == "https"
        && url.domain().is_some_and(|host| {
            let ending = host
                .trim_end_matches('.')
                .rsplit_once('.')
                .map(|(_, end)| end);
            ending.is_some_and(|end| {
                !["local", "localhost", "lan", "home", "internal", "arpa"]
                    .iter()
                    .any(|local| end.eq_ignore_ascii_case(local))
            })
        })
}

/// Redirects of a public site: itself or a part of it, always encrypted.
fn site_redirect_allowed(host: &str, target: &Url) -> bool {
    let same = target.host_str().is_some_and(|to| {
        let to = to.to_ascii_lowercase();
        to == host || to.strip_suffix(host).is_some_and(|sub| sub.ends_with('.'))
    });
    target.scheme() == "https" && same
}

/// The addresses worth asking for a large logo, the largest first.
fn logo_candidates(base: &str, links: Vec<(String, Option<u32>)>) -> Vec<String> {
    let mut links: Vec<(String, u32)> = links
        .into_iter()
        .map(|(url, side)| {
            // Icons for phones measure 180 unless they say otherwise.
            let phone = url.contains("apple-touch");
            (url, side.unwrap_or(if phone { 180 } else { 60 }))
        })
        .filter(|(url, side)| {
            *side <= MAX_FAVICON_DIM && Url::parse(url).is_ok_and(|url| is_public(&url))
        })
        .collect();
    links.sort_by_key(|(_, side)| std::cmp::Reverse(*side));
    links.truncate(MAX_LOGO_LINKS);
    let mut urls: Vec<String> = links.into_iter().map(|(url, _)| url).collect();
    for path in ["apple-touch-icon.png", "favicon.ico"] {
        let url = format!("{base}/{path}");
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    urls
}

/// The largest logo a public site offers, for the music card. It blocks: the
/// caller has its own thread with COM initialized. No cookies, nothing about
/// what is being watched, and nothing is saved on disk.
pub fn fetch_site_logo(host: &str) -> Option<IconImage> {
    let base = format!("https://{host}");
    let own = host.to_owned();
    let client = |policy| {
        Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .https_only(true)
            .redirect(policy)
            .build()
            .ok()
    };
    let page = client(Policy::custom(move |attempt| {
        if attempt.previous().len() < MAX_REDIRECTS && site_redirect_allowed(&own, attempt.url()) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    }))?;
    let links = page
        .get(format!("{base}/"))
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .ok()
        .and_then(|response| {
            let url = response.url().clone();
            let mut html = Vec::new();
            response
                .take(MAX_SITE_HTML_BYTES)
                .read_to_end(&mut html)
                .ok()?;
            Some(sized_icon_links(&String::from_utf8_lossy(&html), &url))
        })
        .unwrap_or_default();
    // The icons of a site are often on another server.
    let assets = client(Policy::custom(|attempt| {
        if attempt.previous().len() < MAX_REDIRECTS && is_public(attempt.url()) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    }))?;
    let mut best: Option<IconImage> = None;
    for url in logo_candidates(&base, links) {
        let Some(image) = download_logo(&assets, &url) else {
            continue;
        };
        let side = |image: &IconImage| image.width.max(image.height);
        if best.as_ref().is_none_or(|best| side(&image) > side(best)) {
            best = Some(image);
        }
        if best.as_ref().is_some_and(|best| side(best) >= GOOD_LOGO) {
            break;
        }
    }
    best
}

fn download_logo(client: &Client, url: &str) -> Option<IconImage> {
    let response = client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .ok()?;
    let mut bytes = Vec::new();
    response
        .take((MAX_FAVICON_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_FAVICON_BYTES {
        return None;
    }
    let pixels = u64::from(MAX_FAVICON_DIM) * u64::from(MAX_FAVICON_DIM);
    pixel_shell::imagery::decode(&bytes, LOGO_SIDE, pixels)
}

/// Memory + disk cache of web favicons; fetches missing icons asynchronously
/// without blocking the UI thread.
pub struct WebIconCache {
    notify: isize,
    icons: HashMap<String, Arc<IconImage>>,
    failed_at: HashMap<String, Instant>,
    pending: HashSet<String>,
    tx: Sender<(String, Option<Arc<IconImage>>)>,
    rx: Receiver<(String, Option<Arc<IconImage>>)>,
}

impl WebIconCache {
    pub fn new(notify: HWND) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            notify: notify.0 as isize,
            icons: HashMap::new(),
            failed_at: HashMap::new(),
            pending: HashSet::new(),
            tx,
            rx,
        }
    }

    /// Returns the cached icon for `url` if already loaded, or triggers a
    /// one-time disk read / background fetch (retrying failures after 30 min).
    pub fn get_or_fetch(&mut self, url: &str) -> Option<Arc<IconImage>> {
        self.get_or_fetch_at(
            url,
            Instant::now(),
            |key| {
                let path = cache_file_for_key(key);
                let modified = fs::metadata(&path).ok()?.modified().ok()?;
                if !is_disk_cache_fresh(modified, SystemTime::now()) {
                    return None;
                }
                fs::read(&path).ok().and_then(|b| decode_png_to_bgra(&b))
            },
            |origin, key, tx, notify| {
                let path = cache_file_for_key(&key);
                thread::spawn(move || {
                    let loaded = fetch_favicon_png(&origin).map(|(bytes, img)| {
                        if let Some(dir) = path.parent() {
                            let _ = fs::create_dir_all(dir);
                        }
                        let _ = fs::write(&path, bytes);
                        Arc::new(img)
                    });
                    let _ = tx.send((key, loaded));
                    if notify != 0 {
                        // SAFETY: Asynchronous notification to our live coordinator window.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(notify as *mut _)),
                                MSG_WEB_ICON_READY,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                });
            },
        )
    }

    fn get_or_fetch_at(
        &mut self,
        url: &str,
        now: Instant,
        read_disk: impl FnOnce(&str) -> Option<IconImage>,
        spawn_fetch: impl FnOnce(WebOrigin, String, Sender<(String, Option<Arc<IconImage>>)>, isize),
    ) -> Option<Arc<IconImage>> {
        let origin = WebOrigin::parse(url)?;
        let key = origin.cache_key();
        if let Some(cached) = self.icons.get(&key) {
            return Some(Arc::clone(cached));
        }
        // Avoid re-reading disk or spawning duplicate fetches while in flight or in backoff.
        if self.pending.contains(&key) {
            return None;
        }
        if self
            .failed_at
            .get(&key)
            .is_some_and(|at| now.saturating_duration_since(*at) < WEB_ICON_RETRY_AFTER)
        {
            return None;
        }
        // Try disk cache once (tiny PNG, fast).
        if let Some(img) = read_disk(&key) {
            let arc = Arc::new(img);
            self.failed_at.remove(&key);
            self.icons.insert(key, Arc::clone(&arc));
            return Some(arc);
        }
        self.pending.insert(key.clone());
        spawn_fetch(origin, key, self.tx.clone(), self.notify);
        None
    }

    /// Drains newly fetched favicons. Returns `true` if any icon arrived.
    pub fn poll(&mut self) -> bool {
        self.poll_at(Instant::now())
    }

    fn poll_at(&mut self, now: Instant) -> bool {
        let mut changed = false;
        while let Ok((key, img)) = self.rx.try_recv() {
            self.pending.remove(&key);
            match img {
                Some(icon) => {
                    self.failed_at.remove(&key);
                    self.icons.insert(key, icon);
                    changed = true;
                }
                None => {
                    self.failed_at.insert(key, now);
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_origin_accepts_http_and_https_and_distinguishes_port() {
        let Some(a) = WebOrigin::parse("https://app.example.com/dashboard") else {
            panic!("valid https");
        };
        assert_eq!(a.scheme, "https");
        assert_eq!(a.host, "app.example.com");
        assert_eq!(a.port, 443);
        assert_eq!(a.base_url(), "https://app.example.com");

        let Some(p3000) = WebOrigin::parse("http://LOCALHOST:3000/test") else {
            panic!("valid http:3000");
        };
        let Some(p8080) = WebOrigin::parse("http://localhost:8080/test") else {
            panic!("valid http:8080");
        };
        assert_eq!(p3000.base_url(), "http://localhost:3000");
        assert_eq!(p8080.base_url(), "http://localhost:8080");
        assert_ne!(p3000.cache_key(), p8080.cache_key());

        assert_eq!(WebOrigin::parse("javascript:alert(1)"), None);
        assert_eq!(WebOrigin::parse("file:///C:/Windows/win.ini"), None);
        assert_eq!(WebOrigin::parse("mailto:test@example.com"), None);
        assert_eq!(WebOrigin::parse("not-a-url"), None);
    }

    #[test]
    fn redirects_are_restricted_to_same_host_and_port_without_downgrade() {
        let Some(origin) = WebOrigin::parse("https://app.example.com") else {
            panic!("origin");
        };
        let parse = |u: &str| match Url::parse(u) {
            Ok(url) => url,
            Err(e) => panic!("url {u}: {e}"),
        };
        assert!(same_origin_redirect_allowed(
            &origin,
            &parse("https://app.example.com/static/icon.png")
        ));
        assert!(!same_origin_redirect_allowed(
            &origin,
            &parse("https://cdn.other.com/icon.png")
        ));
        assert!(!same_origin_redirect_allowed(
            &origin,
            &parse("http://app.example.com/icon.png")
        ));
        assert!(!same_origin_redirect_allowed(
            &origin,
            &parse("https://app.example.com:8443/icon.png")
        ));
    }

    #[test]
    fn open_web_url_rejects_non_http_schemes_without_launching() {
        assert!(!open_web_url(""));
        assert!(!open_web_url("javascript:alert(1)"));
        assert!(!open_web_url("file:///C:/Windows/notepad.exe"));
        assert!(!open_web_url("cmd.exe"));
    }

    #[test]
    fn decode_png_rejects_huge_dimensions_without_allocating() {
        // Minimal valid PNG signature + IHDR claiming 100_000 x 100_000 RGBA (40 GB raw).
        let mut png = Vec::new();
        png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&100_000u32.to_be_bytes()); // width
        ihdr.extend_from_slice(&100_000u32.to_be_bytes()); // height
        ihdr.push(8); // bit depth
        ihdr.push(6); // RGBA
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(0); // interlace
        let crc = crc32_ieee(&ihdr);
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(&ihdr);
        png.extend_from_slice(&crc.to_be_bytes());
        let idat = b"IDAT\x78\x9c\x03\x00\x00\x00\x00\x01";
        png.extend_from_slice(&((idat.len() - 4) as u32).to_be_bytes());
        png.extend_from_slice(idat);
        png.extend_from_slice(&crc32_ieee(idat).to_be_bytes());
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&crc32_ieee(b"IEND").to_be_bytes());

        // Confirm the PNG header itself parses cleanly so the dimension guard is exercised.
        let Ok(reader) = png::Decoder::new(std::io::Cursor::new(&png)).read_info() else {
            panic!("crafted IHDR should parse");
        };
        assert_eq!(reader.info().width, 100_000);
        assert!(decode_png_to_bgra(&png).is_none());
    }

    #[test]
    fn pending_fetch_does_not_reread_disk_and_failed_fetch_retries_after_backoff() {
        let mut cache = WebIconCache::new(HWND::default());
        let t0 = Instant::now();
        let mut disk_reads = 0;
        let mut fetches = 0;

        // First call: misses disk, starts background fetch.
        assert!(
            cache
                .get_or_fetch_at(
                    "https://example.com",
                    t0,
                    |_| {
                        disk_reads += 1;
                        None
                    },
                    |_, _, _, _| {
                        fetches += 1;
                    }
                )
                .is_none()
        );
        assert_eq!((disk_reads, fetches), (1, 1));

        // While pending: neither disk nor network is touched.
        assert!(
            cache
                .get_or_fetch_at(
                    "https://example.com",
                    t0 + Duration::from_secs(1),
                    |_| {
                        disk_reads += 1;
                        None
                    },
                    |_, _, _, _| {
                        fetches += 1;
                    }
                )
                .is_none()
        );
        assert_eq!((disk_reads, fetches), (1, 1));

        // Fetch fails -> recorded in backoff, not retried immediately.
        let Some(origin) = WebOrigin::parse("https://example.com") else {
            panic!("origin");
        };
        let key = origin.cache_key();
        let _ = cache.tx.send((key, None));
        assert!(!cache.poll_at(t0 + Duration::from_secs(2)));
        assert!(
            cache
                .get_or_fetch_at(
                    "https://example.com",
                    t0 + Duration::from_secs(60),
                    |_| {
                        disk_reads += 1;
                        None
                    },
                    |_, _, _, _| {
                        fetches += 1;
                    }
                )
                .is_none()
        );
        assert_eq!((disk_reads, fetches), (1, 1));

        // After 30 minutes: retried once.
        assert!(
            cache
                .get_or_fetch_at(
                    "https://example.com",
                    t0 + Duration::from_secs(2) + WEB_ICON_RETRY_AFTER,
                    |_| {
                        disk_reads += 1;
                        None
                    },
                    |_, _, _, _| {
                        fetches += 1;
                    }
                )
                .is_none()
        );
        assert_eq!((disk_reads, fetches), (2, 2));
    }

    #[test]
    fn logos_come_from_the_site_or_another_public_server_the_largest_first() {
        let ok =
            |url: &str| Url::parse(url).is_ok_and(|url| site_redirect_allowed("tele.es", &url));
        assert!(ok("https://tele.es/inicio") && ok("https://www.tele.es/"));
        assert!(!ok("http://www.tele.es/") && !ok("https://mitele.es/"));
        let link = |url: &str, side| (url.to_owned(), side);
        let urls = logo_candidates(
            "https://tele.es",
            vec![
                link("https://cdn.es/32.png", Some(32)),
                link("https://cdn.es/192.png", Some(192)),
                link("https://cdn.es/1024.png", Some(1024)),
                link("https://cdn.es/apple-touch-icon.png", None),
                link("https://192.168.1.1/x.png", Some(180)),
                link("https://router.local/x.png", Some(180)),
            ],
        );
        assert_eq!(
            urls,
            [
                "https://cdn.es/192.png",
                "https://cdn.es/apple-touch-icon.png",
                "https://cdn.es/32.png",
                "https://tele.es/apple-touch-icon.png",
                "https://tele.es/favicon.ico",
            ]
        );
    }

    #[test]
    fn extract_icon_links_parses_rel_icon_and_resolves_relative_urls() {
        let Ok(page) = Url::parse("https://example.com/app/") else {
            panic!("valid page url");
        };
        let html = r#"
            <html><head>
                <link rel="stylesheet" href="/style.css">
                <link rel="icon" type="image/svg+xml" href="/logo.svg">
                <link rel="shortcut icon" href="/favicon.ico">
                <link href='assets/touch.png' rel='apple-touch-icon'>
                <link rel="icon" href="http://insecure.example/icon.png">
                <link rel="icon" href="data:image/png;base64,AAAA">
            </head></html>
        "#;
        let links = extract_icon_links(html, &page);
        assert_eq!(
            links,
            vec![
                "https://example.com/app/assets/touch.png",
                "https://example.com/favicon.ico",
            ]
        );
    }

    #[test]
    fn disk_cache_expires_after_seven_days() {
        let now = SystemTime::now();
        assert!(is_disk_cache_fresh(now - Duration::from_secs(60), now));
        assert!(is_disk_cache_fresh(
            now - Duration::from_secs(6 * 24 * 3600),
            now
        ));
        assert!(!is_disk_cache_fresh(now - WEB_ICON_MAX_AGE, now));
        assert!(!is_disk_cache_fresh(
            now - Duration::from_secs(10 * 24 * 3600),
            now
        ));
    }

    #[test]
    fn encode_and_decode_png_round_trip() {
        let img = IconImage {
            width: 2,
            height: 1,
            bgra: vec![10, 20, 30, 255, 0, 0, 0, 0],
        };
        let Some(png) = encode_bgra_to_png(&img) else {
            panic!("encode png");
        };
        let Some(decoded) = decode_png_to_bgra(&png) else {
            panic!("decode png");
        };
        assert_eq!(decoded, img);
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
}
