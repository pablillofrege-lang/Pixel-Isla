//! The website behind what a browser plays: Windows only hears a title from it.
//!
//! The site comes from the address bar of the window whose page has that title,
//! read through UI Automation without entering the page. Only its host is kept,
//! in memory, and its logo is asked to the site itself. When in doubt there is
//! no site: a wrong logo is worse than none.

use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use pixel_core::island::palette;
use pixel_shell::{icons::IconImage, log, tracker, tracker::WindowTracker};
use reqwest::Url;
use windows::Win32::{
    Foundation::HWND,
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    },
    UI::Accessibility::{
        CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationTreeWalker,
        IUIAutomationValuePattern, UIA_ButtonControlTypeId, UIA_DocumentControlTypeId,
        UIA_EditControlTypeId, UIA_TabItemControlTypeId, UIA_ValuePatternId,
    },
};

use crate::bar::webs;

/// The page changes its title a little before or after its media does.
const ATTEMPTS: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_millis(1500),
    Duration::from_secs(4),
    Duration::from_secs(15),
];
/// The bar and the island ask the same at once: the second takes the answer.
const SHARED_FOR: Duration = Duration::from_secs(1);
const LOGO_RETRY: Duration = Duration::from_secs(30 * 60);
const REMEMBERED: usize = 64;
/// A browser that does not answer must not hold the thread.
const UIA_TIMEOUT_MS: u32 = 1000;
const MAX_NODES: usize = 400;
const MAX_DEPTH: usize = 16;
/// Smaller logos look blurred in the card, or in its corner.
const MIN_COVER: u32 = 48;
const MIN_BADGE: u32 = 24;
const DARK_TILE: [u8; 4] = [18, 16, 16, 255];
const LIGHT_TILE: [u8; 4] = [242, 240, 240, 255];
const BRAND_SIDE: u32 = 64;

static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Release);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

/// What is drawn of a site.
#[derive(Debug, PartialEq)]
pub struct Site {
    /// In place of the missing cover, if the logo is large enough.
    pub cover: Option<Arc<IconImage>>,
    /// In the corner of the cover, instead of the browser.
    pub badge: Arc<IconImage>,
    /// Its colour, as the picture the backdrop is made from.
    pub brand: Option<Arc<IconImage>>,
}

/// What the browser told Windows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Ask {
    pub source: String,
    pub title: String,
    /// Without one, the title is usually that of the page itself.
    pub artist: String,
}

/// What is known of a title.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub site: Arc<Site>,
    /// The title is the page's own: the page told nothing about its media.
    pub page_title: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Browser {
    Chrome,
    Edge,
    Brave,
    Firefox,
    Opera,
    Vivaldi,
    Chromium,
}

impl Browser {
    /// From an app id or the path of a program. Sites installed as apps are
    /// left out: they have their own icon and no address bar.
    fn of(id: &str) -> Option<Self> {
        let id = id.to_ascii_lowercase();
        if id.contains("_crx_") {
            return None;
        }
        [
            ("msedge", Self::Edge),
            ("brave", Self::Brave),
            ("vivaldi", Self::Vivaldi),
            ("firefox", Self::Firefox),
            // The app id Mozilla gives to its usual installation.
            ("308046b0af4a39cb", Self::Firefox),
            ("opera", Self::Opera),
            ("chromium", Self::Chromium),
            ("chrome", Self::Chrome),
        ]
        .into_iter()
        .find_map(|(needle, browser)| id.contains(needle).then_some(browser))
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::Chrome => " - Google Chrome",
            Self::Edge => " - Microsoft Edge",
            Self::Brave => " - Brave",
            Self::Firefox => " — Mozilla Firefox",
            Self::Opera => " - Opera",
            Self::Vivaldi => " - Vivaldi",
            Self::Chromium => " - Chromium",
        }
    }

    /// The title of the page in front. Edge and Firefox name their private
    /// windows; Chrome does not, but it tells Windows nothing of what they play.
    fn page_title(self, window_title: &str) -> Option<String> {
        let clean = window_title.replace('\u{200b}', "");
        let page = clean.strip_suffix(self.suffix())?;
        if self != Self::Edge {
            return Some(page.to_owned());
        }
        if page.contains("InPrivate") {
            return None;
        }
        // «Title and 3 more pages - Personal»: the profile and the count go.
        let page = page.rsplit_once(" - ").map_or(page, |(page, _)| page);
        let counted = page
            .char_indices()
            .filter(|(_, c)| *c == ' ')
            .map(|(at, _)| page.split_at(at))
            .find(|(_, rest)| more_pages(rest));
        Some(counted.map_or(page, |(page, _)| page).to_owned())
    }
}

/// « and 3 more pages», « y 3 páginas más»…
fn more_pages(rest: &str) -> bool {
    let words: Vec<&str> = rest.split_whitespace().collect();
    matches!(words.as_slice(), [and, count, _, _]
        if and.chars().count() <= 3 && count.chars().all(|c| c.is_ascii_digit()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// Only the title is in the page.
    Loose,
    /// The artist too.
    Signed,
    Exact,
}

fn fit(ask: &Ask, page: &str) -> Option<Fit> {
    let (title, page) = (ask.title.trim(), page.trim());
    if title.is_empty() {
        return None;
    }
    if page == title {
        return Some(Fit::Exact);
    }
    // «(3) Song - YouTube».
    let artist = ask.artist.trim();
    if artist.is_empty() || !page.contains(title) {
        None
    } else if page.contains(artist) {
        Some(Fit::Signed)
    } else {
        (title.chars().count() >= 8).then_some(Fit::Loose)
    }
}

/// Sites that play what their title says. Elsewhere, a page with the title of a
/// song may just be about it.
fn is_player(host: &str) -> bool {
    [
        "youtube.com",
        "spotify.com",
        "soundcloud.com",
        "vimeo.com",
        "dailymotion.com",
        "twitch.tv",
        "kick.com",
        "deezer.com",
        "tidal.com",
        "bandcamp.com",
        "music.apple.com",
        "music.amazon.com",
        "music.amazon.es",
    ]
    .iter()
    .any(|player| {
        host.strip_suffix(player)
            .is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
    })
}

/// The site of an address as browsers show it: with or without `https://`.
/// Searches, local addresses and half-typed text have none.
fn site_of(address: &str) -> Option<String> {
    let address = address.trim();
    if address.is_empty() || address.contains(char::is_whitespace) {
        return None;
    }
    let url = if address.contains("://") {
        Url::parse(address)
    } else {
        Url::parse(&format!("https://{address}"))
    }
    .ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.port().is_some() {
        return None;
    }
    let host = url.domain()?.trim_end_matches('.').to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let (_, ending) = host.rsplit_once('.')?;
    let local = matches!(ending, "local" | "lan" | "home" | "internal" | "localhost");
    let search = host.starts_with("google.") || matches!(host, "bing.com" | "duckduckgo.com");
    (!local && !search && ending.chars().all(char::is_alphanumeric)).then(|| host.to_owned())
}

/// The only site among the exact matches or, without any, among all of them: a
/// page about a song may name its artist when the player does not.
fn choose(found: &[(Fit, String)]) -> Option<(Fit, String)> {
    let best = found.iter().map(|(fit, _)| *fit).max()?;
    let mut sites = found
        .iter()
        .filter(|(fit, _)| best != Fit::Exact || *fit == best)
        .map(|(_, site)| site);
    let first = sites.next()?;
    sites
        .all(|site| site == first)
        .then(|| (best, first.clone()))
}

struct Apartment;

impl Apartment {
    fn new() -> Option<Self> {
        // SAFETY: Called on a thread of ours; `drop` balances it on success.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .is_ok()
            .then_some(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Balances the successful initialization of `new`.
        unsafe { CoUninitialize() };
    }
}

fn find(ask: &Ask) -> Option<(Fit, String)> {
    let browser = Browser::of(&ask.source)?;
    let pages: Vec<(Fit, isize)> = WindowTracker::default()
        .list_with_workspaces(true)
        .into_iter()
        .filter(|window| Browser::of(&window.app_id) == Some(browser))
        .filter_map(|window| {
            let page = browser.page_title(&tracker::title(window.hwnd))?;
            Some((fit(ask, &page)?, window.hwnd))
        })
        .collect();
    if pages.is_empty() {
        return None;
    }
    // SAFETY: COM is initialized by the caller on this thread. The timeouts are
    // plain numbers.
    let uia: IUIAutomation2 = unsafe {
        let uia: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        uia.SetConnectionTimeout(UIA_TIMEOUT_MS).ok()?;
        uia.SetTransactionTimeout(UIA_TIMEOUT_MS).ok()?;
        uia
    };
    let mut found = Vec::new();
    for (fit, hwnd) in pages {
        // An unreadable match may be the right one: with it nothing is certain.
        let address = address(&uia, hwnd)?;
        match site_of(&address) {
            Some(host) if fit != Fit::Loose || is_player(&host) => found.push((fit, host)),
            // A file or a server at home may well be what plays.
            None if fit != Fit::Loose => return None,
            _ => {}
        }
    }
    choose(&found)
}

/// The text of the address bar, unless it is being written in.
fn address(uia: &IUIAutomation2, hwnd: isize) -> Option<String> {
    // SAFETY: Every interface lives for the calls, and a window that is gone
    // makes them fail without effect.
    unsafe {
        let root = uia.ElementFromHandle(HWND(hwnd as *mut _)).ok()?;
        let walker = uia
            .CreateTreeWalker(&uia.ControlViewCondition().ok()?)
            .ok()?;
        let edit = first_edit(&walker, &root, 0, &mut MAX_NODES.clone())?;
        if edit.CurrentHasKeyboardFocus().ok()?.as_bool() {
            return None;
        }
        let value: IUIAutomationValuePattern = edit.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        Some(value.CurrentValue().ok()?.to_string())
    }
}

/// The first text box of the window outside its page, which is never entered:
/// it is large, and reading it makes the browser work.
unsafe fn first_edit(
    walker: &IUIAutomationTreeWalker,
    parent: &IUIAutomationElement,
    depth: usize,
    left: &mut usize,
) -> Option<IUIAutomationElement> {
    // SAFETY: The caller keeps both interfaces alive.
    let mut next = unsafe { walker.GetFirstChildElement(parent) }.ok();
    while let Some(child) = next {
        *left = left.checked_sub(1)?;
        // SAFETY: As above.
        let kind = unsafe { child.CurrentControlType() }.ok()?;
        if kind == UIA_EditControlTypeId {
            return Some(child);
        }
        let closed = [
            UIA_DocumentControlTypeId,
            UIA_TabItemControlTypeId,
            UIA_ButtonControlTypeId,
        ]
        .contains(&kind);
        if !closed
            && depth < MAX_DEPTH
            // SAFETY: As above.
            && let Some(edit) = unsafe { first_edit(walker, &child, depth + 1, left) }
        {
            return Some(edit);
        }
        // SAFETY: As above.
        next = unsafe { walker.GetNextSiblingElement(&child) }.ok();
    }
    None
}

/// The host of each question, and whether its title is that of the page.
type Titles = HashMap<Ask, (String, bool)>;
/// The last question, when it was answered and what was found.
type Answer = (Ask, Instant, Option<(Fit, String)>);
type Logos = HashMap<String, (Instant, Option<Arc<Site>>)>;

static TITLES: LazyLock<Mutex<Titles>> = LazyLock::new(Mutex::default);
static LOGOS: LazyLock<Mutex<Logos>> = LazyLock::new(Mutex::default);
static LAST: Mutex<Option<Answer>> = Mutex::new(None);
static DOWNLOAD: Mutex<()> = Mutex::new(());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The site of a title seen before, if its logo is here. It never waits.
pub fn known(ask: &Ask) -> Option<Known> {
    if !enabled() {
        return None;
    }
    let (host, page_title) = lock(&TITLES).get(ask)?.clone();
    let site = lock(&LOGOS).get(&host)?.1.clone()?;
    Some(Known { site, page_title })
}

/// Finds the site and its logo on a thread of its own and calls `done` when
/// `known` no longer says the same as `before`. It gives up as soon as nobody wants it.
pub fn look_up(
    ask: Ask,
    before: Option<Known>,
    wanted: impl Fn() -> bool + Send + 'static,
    done: impl FnOnce() + Send + 'static,
) {
    if !enabled() || ask.title.trim().is_empty() || Browser::of(&ask.source).is_none() {
        return;
    }
    let started = thread::Builder::new()
        .name("pixel-isla-site".into())
        .spawn(move || {
            for wait in ATTEMPTS {
                thread::sleep(wait);
                if !wanted() || !enabled() {
                    return;
                }
                if let Some((fit, host)) = shared_find(&ask) {
                    remember(&ask, &host, fit == Fit::Exact);
                    load(&host);
                    if known(&ask) != before {
                        done();
                    }
                    return;
                }
                if before.is_some() {
                    // Its tab is behind another: what was known still holds.
                    return;
                }
            }
        });
    if let Err(error) = started {
        log::line(&format!("música: no se pudo buscar la web: {error}"));
    }
}

fn shared_find(ask: &Ask) -> Option<(Fit, String)> {
    // Held while it looks: whoever asks the same meanwhile waits for the answer.
    let mut last = lock(&LAST);
    if let Some((asked, at, answer)) = &*last
        && asked == ask
        && at.elapsed() < SHARED_FOR
    {
        return answer.clone();
    }
    let answer = Apartment::new().and_then(|_com| find(ask));
    *last = Some((ask.clone(), Instant::now(), answer.clone()));
    answer
}

fn remember(ask: &Ask, host: &str, page_title: bool) {
    let mut titles = lock(&TITLES);
    if titles.len() >= REMEMBERED {
        titles.clear();
    }
    titles.insert(ask.clone(), (host.to_owned(), page_title));
}

fn load(host: &str) {
    let _one_at_a_time = lock(&DOWNLOAD);
    if lock(&LOGOS)
        .get(host)
        .is_some_and(|(at, site)| site.is_some() || at.elapsed() < LOGO_RETRY)
    {
        return;
    }
    let site = Apartment::new()
        .and_then(|_com| webs::fetch_site_logo(host))
        .and_then(|logo| build(&logo))
        .map(Arc::new);
    let mut logos = lock(&LOGOS);
    if logos.len() >= REMEMBERED {
        logos.clear();
    }
    logos.insert(host.to_owned(), (Instant::now(), site));
}

fn build(logo: &IconImage) -> Option<Site> {
    let (pixels, _) = logo.bgra.as_chunks::<4>();
    if pixels.len() != logo.width as usize * logo.height as usize {
        return None;
    }
    let solid = pixels.iter().filter(|pixel| pixel[3] >= 240).count();
    let full = logo.width == logo.height && solid * 100 >= pixels.len() * 99;
    let logo = if full { logo.clone() } else { trimmed(logo)? };
    let longest = logo.width.max(logo.height);
    if longest < MIN_BADGE {
        return None;
    }
    let tile = if full {
        logo.clone()
    } else {
        // A round or square mark fills its tile more than a tall one.
        let squarish = logo.width.min(logo.height) * 10 >= longest * 9;
        let part = if squarish { 0.70 } else { 0.62 };
        let side = (longest as f32 / part).round() as u32;
        let ground = if is_dark(&logo) {
            LIGHT_TILE
        } else {
            DARK_TILE
        };
        centered(&logo, side, ground)
    };
    let brand = palette::brand_colour(&tile.bgra).map(|rgb| Arc::new(brand_picture(rgb)));
    let badge = if full {
        logo
    } else {
        centered(&logo, longest, [0; 4])
    };
    Some(Site {
        cover: (longest >= MIN_COVER).then(|| Arc::new(tile)),
        badge: Arc::new(badge),
        brand,
    })
}

/// Without its transparent margins.
fn trimmed(image: &IconImage) -> Option<IconImage> {
    let width = image.width as usize;
    let (mut left, mut right, mut top, mut bottom) = (usize::MAX, 0, usize::MAX, 0);
    for (at, pixel) in image.bgra.as_chunks::<4>().0.iter().enumerate() {
        if pixel[3] > 8 {
            let (x, y) = (at % width, at / width);
            (left, right) = (left.min(x), right.max(x));
            (top, bottom) = (top.min(y), bottom.max(y));
        }
    }
    if left > right {
        return None;
    }
    let bgra = image
        .bgra
        .chunks_exact(width * 4)
        .take(bottom + 1)
        .skip(top)
        .filter_map(|row| row.get(left * 4..(right + 1) * 4))
        .flatten()
        .copied()
        .collect();
    Some(IconImage {
        width: (right - left + 1) as u32,
        height: (bottom - top + 1) as u32,
        bgra,
    })
}

/// A dark logo on a transparent ground would be lost on the dark tile.
fn is_dark(logo: &IconImage) -> bool {
    let (mut light, mut alpha) = (0.0_f32, 0.0_f32);
    for [b, g, r, a] in logo.bgra.as_chunks::<4>().0 {
        light += f32::from(*r.max(g).max(b));
        alpha += f32::from(*a);
    }
    light < alpha * 0.3
}

/// The premultiplied `logo`, pixel by pixel, in the middle of a square.
fn centered(logo: &IconImage, side: u32, ground: [u8; 4]) -> IconImage {
    let mut bgra = ground.repeat(side as usize * side as usize);
    let (left, top) = ((side - logo.width) / 2, (side - logo.height) / 2);
    let rows = logo.bgra.chunks_exact(logo.width as usize * 4);
    for (y, row) in rows.enumerate() {
        let start = ((top as usize + y) * side as usize + left as usize) * 4;
        let Some(line) = bgra.get_mut(start..start + row.len()) else {
            break;
        };
        for (under, over) in line.iter_mut().zip(
            row.as_chunks::<4>()
                .0
                .iter()
                .flat_map(|pixel| pixel.map(|channel| (channel, pixel[3]))),
        ) {
            let (channel, alpha) = over;
            let left = u16::from(*under) * u16::from(255 - alpha) / 255;
            *under = channel.saturating_add(left as u8);
        }
    }
    IconImage {
        width: side,
        height: side,
        bgra,
    }
}

/// The colour as light coming from the top left corner.
fn brand_picture([r, g, b]: [u8; 3]) -> IconImage {
    let side = BRAND_SIDE as f32;
    let bgra = (0..BRAND_SIDE * BRAND_SIDE)
        .flat_map(|at| {
            let (x, y) = ((at % BRAND_SIDE) as f32, (at / BRAND_SIDE) as f32);
            let light = 0.95 - 0.5 * (x * 0.7 + y * 0.3) / side;
            let [b, g, r] = [b, g, r].map(|c| (f32::from(c) * light).round() as u8);
            [b, g, r, 255]
        })
        .collect();
    IconImage {
        width: BRAND_SIDE,
        height: BRAND_SIDE,
        bgra,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(title: &str, artist: &str) -> Ask {
        Ask {
            source: "Chrome".into(),
            title: title.into(),
            artist: artist.into(),
        }
    }

    fn plain(width: u32, height: u32, pixel: [u8; 4]) -> IconImage {
        IconImage {
            width,
            height,
            bgra: pixel.repeat((width * height) as usize),
        }
    }

    #[test]
    fn browsers_are_known_by_their_id_or_program() {
        assert_eq!(Browser::of("Chrome"), Some(Browser::Chrome));
        assert_eq!(Browser::of(r"C:\x\msedge.exe"), Some(Browser::Edge));
        assert_eq!(Browser::of("308046B0AF4A39CB"), Some(Browser::Firefox));
        assert_eq!(Browser::of("Spotify.exe"), None);
        assert_eq!(Browser::of("Chrome._crx_abcdef"), None);
    }

    #[test]
    fn the_page_title_leaves_out_the_browser_and_private_windows() {
        let page = |browser: Browser, title| browser.page_title(title);
        assert_eq!(
            page(Browser::Chrome, "Netflix - Google Chrome").as_deref(),
            Some("Netflix")
        );
        assert_eq!(
            page(
                Browser::Firefox,
                "Netflix — Navegación privada de Mozilla Firefox"
            ),
            None
        );
        assert_eq!(
            page(Browser::Firefox, "Netflix — Mozilla Firefox").as_deref(),
            Some("Netflix")
        );
        for title in [
            "Netflix - Personal - Microsoft\u{200b} Edge",
            "Netflix y 3 páginas más - Personal - Microsoft\u{200b} Edge",
            "Netflix and 12 more pages - Personal - Microsoft Edge",
        ] {
            assert_eq!(page(Browser::Edge, title).as_deref(), Some("Netflix"));
        }
        assert_eq!(
            page(Browser::Edge, "Netflix - [InPrivate] - Microsoft Edge"),
            None
        );
    }

    #[test]
    fn only_a_clear_title_belongs_to_a_page() {
        // Without a description the title is the page's own: nothing else will do.
        assert_eq!(fit(&ask("Netflix", ""), "Netflix"), Some(Fit::Exact));
        assert_eq!(fit(&ask("Netflix", ""), "Netflix - Buscar"), None);
        let song = ask("Big Buck Bunny", "Blender");
        assert_eq!(fit(&song, "(3) Big Buck Bunny - YouTube"), Some(Fit::Loose));
        assert_eq!(fit(&ask("Home", "Blender"), "Home / X"), None);
        assert_eq!(
            fit(&ask("Home", "Blender"), "Home · Blender"),
            Some(Fit::Signed)
        );
        assert_eq!(fit(&ask("", ""), ""), None);
        // A page about the song is not where it plays.
        assert!(is_player("music.youtube.com") && is_player("youtube.com"));
        assert!(!is_player("es.wikipedia.org") && !is_player("notyoutube.com"));
    }

    #[test]
    fn a_title_is_remembered_with_its_artist_and_browser() {
        let site = Arc::new(Site {
            cover: None,
            badge: Arc::new(plain(1, 1, [1; 4])),
            brand: None,
        });
        let song = ask("Una canción de prueba", "Alguien");
        lock(&LOGOS).insert("a.test".into(), (Instant::now(), Some(site)));
        remember(&song, "a.test", false);
        assert!(known(&song).is_some_and(|known| !known.page_title));
        assert_eq!(known(&ask("Una canción de prueba", "Otra")), None);
        assert_eq!(known(&ask("Otra", "Alguien")), None);
    }

    #[test]
    fn an_address_gives_its_host_and_nothing_else() {
        assert_eq!(
            site_of("netflix.com/watch/1?a=b").as_deref(),
            Some("netflix.com")
        );
        assert_eq!(
            site_of("https://www.YouTube.com/watch").as_deref(),
            Some("youtube.com")
        );
        assert_eq!(
            site_of("music.youtube.com").as_deref(),
            Some("music.youtube.com")
        );
        for none in [
            "",
            "netflix",
            "buscar netflix.com",
            "chrome://settings",
            "file:///C:/a.mp4",
            "localhost:3000",
            "192.168.1.1/video",
            "nas.local/video",
            "tele.es:8080",
            "google.es/search?q=netflix",
            "about:blank",
        ] {
            assert_eq!(site_of(none), None, "{none}");
        }
    }

    #[test]
    fn two_sites_for_one_title_are_no_site() {
        let found = |list: &[(Fit, &str)]| {
            let list: Vec<_> = list
                .iter()
                .map(|(fit, site)| (*fit, (*site).to_owned()))
                .collect();
            choose(&list).map(|(_, site)| site)
        };
        assert_eq!(found(&[]), None);
        assert_eq!(found(&[(Fit::Exact, "a.es"), (Fit::Exact, "b.es")]), None);
        assert_eq!(
            found(&[(Fit::Exact, "a.es"), (Fit::Exact, "a.es")]).as_deref(),
            Some("a.es")
        );
        assert_eq!(
            found(&[(Fit::Loose, "b.es"), (Fit::Exact, "a.es")]).as_deref(),
            Some("a.es")
        );
        assert_eq!(found(&[(Fit::Loose, "a.es"), (Fit::Signed, "b.es")]), None);
    }

    #[test]
    fn a_full_logo_is_the_cover_and_a_loose_one_gets_a_tile() -> Result<(), &'static str> {
        let full = build(&plain(180, 180, [166, 66, 100, 255])).ok_or("full")?;
        assert_eq!(full.cover.as_ref().map(|c| c.width), Some(180));
        assert!(full.brand.is_some());

        // A red bar with transparent margins.
        let mut logo = plain(64, 64, [0; 4]);
        for y in 0..64 {
            for x in 20..44 {
                let at = (y * 64 + x) * 4;
                logo.bgra[at..at + 4].copy_from_slice(&[20, 9, 229, 255]);
            }
        }
        let loose = build(&logo).ok_or("loose")?;
        let cover = loose.cover.ok_or("cover")?;
        assert_eq!((cover.width, cover.height), (103, 103));
        assert_eq!(cover.bgra[..4], DARK_TILE);
        let middle = (51 * 103 + 51) * 4;
        assert_eq!(cover.bgra[middle..middle + 4], [20, 9, 229, 255]);
        assert_eq!((loose.badge.width, loose.badge.bgra[3]), (64, 0));
        Ok(())
    }

    #[test]
    fn small_grey_and_dark_logos_are_treated_apart() -> Result<(), &'static str> {
        assert!(build(&plain(16, 16, [0, 0, 255, 255])).is_none());
        assert!(build(&plain(64, 64, [0; 4])).is_none());
        let small = build(&plain(32, 32, [0, 0, 255, 255])).ok_or("small")?;
        assert!(small.cover.is_none());
        let mut black = plain(100, 100, [0, 0, 0, 255]);
        black.bgra[..400].fill(0);
        black.bgra[400..800].fill(0);
        let black = build(&black).ok_or("black")?;
        assert_eq!(black.cover.ok_or("cover")?.bgra[..4], LIGHT_TILE);
        assert!(black.brand.is_none());
        Ok(())
    }

    /// Reads the browser that is playing now and asks the site for its logo.
    #[test]
    #[ignore = "needs a browser playing and the network"]
    fn live_site() {
        let title = std::env::var("SITE_TITLE").unwrap_or_else(|_| "Netflix".into());
        let ask = ask(&title, "");
        let started = Instant::now();
        let host = shared_find(&ask);
        println!("{host:?} en {:?}", started.elapsed());
    }

    #[test]
    #[ignore = "needs the network"]
    fn live_logos() {
        let _com = Apartment::new();
        let hosts = std::env::var("SITES").unwrap_or_else(|_| "netflix.com".into());
        for host in hosts.split(',') {
            let started = Instant::now();
            let logo = webs::fetch_site_logo(host);
            let size = logo.as_ref().map(|logo| (logo.width, logo.height));
            let site = logo.as_ref().and_then(build);
            println!(
                "{host}: {size:?} carátula={} color={} {:?}",
                site.as_ref().is_some_and(|site| site.cover.is_some()),
                site.as_ref().is_some_and(|site| site.brand.is_some()),
                started.elapsed()
            );
        }
    }
}
