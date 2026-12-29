//! Pixel Isla's own Alt+Tab: the open windows as cards (Fan, Ring, Flip 3D).
//! The keys come from the keyboard hook (`bar::key_hook`); this module owns the
//! window, the animation and the pictures of the windows. The cards are tilted,
//! which the live thumbnails of DWM cannot be, so each window is photographed
//! once on a helper thread and its card shows the icon until the picture comes.

#[cfg(test)]
mod preview;
pub mod scene;

use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Instant,
};

use anyhow::Result;
use pixel_core::alt_tab::{
    AltTabStyle, CardPlacement, DEFAULT_ASPECT, Layout, SwitcherSession, enter_ms, enter_progress,
    exit_ms, exit_progress, full_size, hit_test, layout,
};
use pixel_shell::{
    icons::IconImage,
    switcher::{SwitchMonitor, SwitchWindow},
    window_shot::WindowIdentity,
};
use windows::{
    UI::Composition::Desktop::DesktopWindowTarget,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
            HWND_TOPMOST, IDC_ARROW, KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SW_HIDE,
            SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetTimer, SetWindowLongPtrW, SetWindowPos,
            ShowWindow, WM_APP, WM_LBUTTONUP, WM_MOUSEWHEEL, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
            WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        },
    },
    core::{Interface, PCWSTR, w},
};

use crate::gfx::Gfx;
use scene::{Item, SwitcherScene};

const CLASS: PCWSTR = w!("PixelIsla.AltTab");
/// Index in `wparam`; `usize::MAX` is a click on nothing.
pub const MSG_CLICK: u32 = WM_APP + 33;
/// No longer sent: the cards overlap and glide, so a card under a resting or
/// passing pointer must not take the selection. A click picks.
pub const MSG_HOVER: u32 = WM_APP + 34;
pub const MSG_TICK: u32 = WM_APP + 35;
pub const MSG_WHEEL: u32 = WM_APP + 36;
const TIMER: usize = 1;
const FRAME_MS: u32 = 16;

struct PhotoBatch {
    generation: u64,
    jobs: Vec<(isize, (u32, u32))>,
}

/// Single reusable worker thread that photographs windows for Alt+Tab so a slow
/// or unresponsive window never leaks a new thread per Alt+Tab press.
struct PhotoWorker {
    requests: mpsc::Sender<PhotoBatch>,
    arrivals: mpsc::Receiver<(u64, isize, IconImage)>,
    generation: Arc<AtomicU64>,
}

impl PhotoWorker {
    fn new() -> Self {
        let (req_tx, req_rx) = mpsc::channel::<PhotoBatch>();
        let (res_tx, res_rx) = mpsc::channel::<(u64, isize, IconImage)>();
        let generation = Arc::new(AtomicU64::new(0));
        let worker_gen = Arc::clone(&generation);
        let spawned = thread::Builder::new()
            .name("pixel-isla-alttab-fotos".to_owned())
            .spawn(move || {
                while let Ok(batch) = req_rx.recv() {
                    // Drain stale batches queued while we were busy so we always
                    // photograph the latest Alt+Tab session.
                    let mut latest = batch;
                    while let Ok(newer) = req_rx.try_recv() {
                        latest = newer;
                    }
                    for (hwnd, (max_w, max_h)) in latest.jobs {
                        if worker_gen.load(Ordering::Acquire) != latest.generation {
                            break;
                        }
                        if let Some(image) = pixel_shell::window_shot::snapshot(hwnd, max_w, max_h)
                        {
                            if worker_gen.load(Ordering::Acquire) != latest.generation {
                                break;
                            }
                            if res_tx.send((latest.generation, hwnd, image)).is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        if let Err(error) = spawned {
            pixel_shell::log::line(&format!("Alt+Tab propio: sin hilo de fotos: {error}"));
        }
        Self {
            requests: req_tx,
            arrivals: res_rx,
            generation,
        }
    }

    fn submit(&self, jobs: Vec<(isize, (u32, u32))>) -> u64 {
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.requests.send(PhotoBatch { generation, jobs });
        generation
    }

    fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        while self.arrivals.try_recv().is_ok() {}
    }
}

/// How many windows keep their last picture, and how wide it is kept (about
/// 1 MB each at most).
const REMEMBERED_MAX: usize = 16;
const REMEMBERED_WIDTH: u32 = 640;

/// Bounded LRU cache of window photos keyed by [`WindowIdentity`] so a reused
/// `HWND` never shows an earlier window's photo and new windows evict the
/// oldest unused entry.
struct PhotoCache {
    capacity: usize,
    entries: VecDeque<(WindowIdentity, IconImage)>,
}

impl PhotoCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::new(),
        }
    }

    fn get(&mut self, key: WindowIdentity) -> Option<IconImage> {
        let pos = self.entries.iter().position(|(k, _)| *k == key)?;
        let entry = self.entries.remove(pos)?;
        let image = entry.1.clone();
        self.entries.push_back(entry);
        Some(image)
    }

    fn insert(&mut self, key: WindowIdentity, image: IconImage) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            self.entries.remove(pos);
        }
        while self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back((key, image));
    }

    fn retain_live(&mut self, live: &[WindowIdentity]) {
        self.entries.retain(|(k, _)| live.contains(k));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// A copy of `image` no wider than `max_w`, each pixel the average of the ones
/// it stands for. An image already small enough is copied as it is.
#[must_use]
pub fn smaller(image: &IconImage, max_w: u32) -> IconImage {
    let (w, h) = (image.width as usize, image.height as usize);
    if image.width <= max_w.max(1) || h == 0 || image.bgra.len() < w * h * 4 {
        return image.clone();
    }
    let out_w = max_w.max(1) as usize;
    let out_h = (h * out_w / w).max(1);
    let mut bgra = Vec::with_capacity(out_w * out_h * 4);
    for oy in 0..out_h {
        let (y0, y1) = (
            oy * h / out_h,
            ((oy + 1) * h / out_h).max(oy * h / out_h + 1).min(h),
        );
        for ox in 0..out_w {
            let (x0, x1) = (
                ox * w / out_w,
                ((ox + 1) * w / out_w).max(ox * w / out_w + 1).min(w),
            );
            let mut sum = [0u32; 4];
            for y in y0..y1 {
                let row = &image.bgra[(y * w + x0) * 4..(y * w + x1) * 4];
                for pixel in row.as_chunks::<4>().0 {
                    for (total, &value) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(value);
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)).max(1) as u32;
            bgra.extend(sum.map(|total| (total / count) as u8));
        }
    }
    IconImage {
        width: out_w as u32,
        height: out_h as u32,
        bgra,
    }
}

/// The order the windows are photographed in: the chosen one first, then its
/// neighbours on both sides, outwards (they are the ones seen best).
#[must_use]
pub fn photo_order(count: usize, selected: usize) -> Vec<usize> {
    let mut order = Vec::with_capacity(count);
    if count == 0 {
        return order;
    }
    let selected = selected.min(count - 1);
    order.push(selected);
    for step in 1..count {
        for index in [
            (selected + step) % count,
            (selected + count - step % count) % count,
        ] {
            if !order.contains(&index) {
                order.push(index);
            }
        }
    }
    order
}

struct Shared {
    host: HWND,
    cards: Vec<CardPlacement>,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Opening(Instant),
    Open,
    Closing(Instant),
}

struct Open {
    session: SwitcherSession<SwitchWindow>,
    items: Vec<Item>,
    scene: SwitcherScene,
    style: AltTabStyle,
    monitor: SwitchMonitor,
    phase: Phase,
    /// Width / height of each window, in the order of the list.
    aspects: Vec<f32>,
    photo_gen: u64,
    layout: Layout,
    last_tick: Instant,
    opened: Instant,
    /// The windows left on screen while it fades out, to know what Alt+Tab chose.
    chosen: Option<isize>,
}

pub struct AltTab {
    gfx: Gfx,
    hwnd: HWND,
    _target: DesktopWindowTarget,
    state: Box<RefCell<Shared>>,
    open: Option<Open>,
    photo_worker: Option<PhotoWorker>,
    /// The last picture of each window, small, kept between uses: a minimized
    /// window cannot be photographed, so its card shows how it last looked
    /// (and the others show something at once, before the fresh picture).
    remembered: PhotoCache,
}

impl AltTab {
    pub fn new(gfx: &Gfx, host: HWND) -> Result<Self> {
        register_class();
        // SAFETY: Creates a popup that never takes the focus, owned by this thread.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                CLASS,
                w!("Pixel Isla Alt+Tab"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )?
        };
        // SAFETY: `hwnd` is a live window of the compositor's thread.
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let state = Box::new(RefCell::new(Shared {
            host,
            cards: Vec::new(),
        }));
        // SAFETY: `state` lives in `Self` and is detached before the window dies.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const *state) as isize);
        }
        Ok(Self {
            gfx: gfx.clone(),
            hwnd,
            _target: target,
            state,
            open: None,
            photo_worker: None,
            remembered: PhotoCache::new(REMEMBERED_MAX),
        })
    }

    /// Shows the switcher. `false` when there is nothing to show or it failed:
    /// the caller then gives Alt+Tab back to Windows.
    pub fn open(
        &mut self,
        windows: Vec<SwitchWindow>,
        style: AltTabStyle,
        monitor: SwitchMonitor,
        front: isize,
        backwards: bool,
        game_owns_screen: impl Fn() -> bool,
    ) -> bool {
        if windows.is_empty() {
            return false;
        }
        match self.try_open(windows, style, monitor, front, backwards, game_owns_screen) {
            Ok(shown) => shown,
            Err(error) => {
                pixel_shell::log::line(&format!("Alt+Tab propio: no se pudo abrir: {error:#}"));
                self.hide();
                false
            }
        }
    }

    fn try_open(
        &mut self,
        windows: Vec<SwitchWindow>,
        style: AltTabStyle,
        monitor: SwitchMonitor,
        front: isize,
        backwards: bool,
        game_owns_screen: impl Fn() -> bool,
    ) -> Result<bool> {
        self.hide();
        let skip_current = windows.first().is_some_and(|w| w.hwnd == front);
        let mut session = SwitcherSession::open(windows, skip_current);
        if backwards {
            session.step(-1);
            session.visual_pos = session.selected as f32;
        }
        let screen = (
            (monitor.rect.right - monitor.rect.left) as f32,
            (monitor.rect.bottom - monitor.rect.top) as f32,
        );
        let aspects: Vec<f32> = session
            .items
            .iter()
            .map(|w| pixel_shell::window_shot::aspect(w.hwnd).unwrap_or(DEFAULT_ASPECT))
            .collect();
        // Windows that are gone are forgotten, and no more than the cap is kept.
        let identities: Vec<Option<WindowIdentity>> = session
            .items
            .iter()
            .map(|w| pixel_shell::window_shot::window_identity(w.hwnd))
            .collect();
        let live: Vec<WindowIdentity> = identities.iter().copied().flatten().collect();
        self.remembered.retain_live(&live);
        let items: Vec<Item> = session
            .items
            .iter()
            .zip(&aspects)
            .zip(&identities)
            .map(|((w, &aspect), &identity)| Item {
                title: w.title.clone(),
                icon: w.icon.clone(),
                image: identity.and_then(|key| self.remembered.get(key)),
                size: full_size(style, aspect, screen),
            })
            .collect();
        let first = layout(
            style,
            &aspects,
            session.selected,
            session.visual_pos,
            0.0,
            screen,
        );
        let mut scene = SwitcherScene::new(&self.gfx, style, monitor.dpi)?;
        scene.set_window(first.window.w, first.window.h)?;
        scene.set_items(&items)?;
        scene.apply(&first, &items, session.selected)?;
        self.root_to_target(&scene)?;
        if game_owns_screen() {
            return Ok(false);
        }
        // SAFETY: Positions and shows our own popup without activating it.
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                monitor.rect.left,
                monitor.rect.top,
                first.window.w as i32,
                first.window.h as i32,
                SWP_NOACTIVATE,
            )?;
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            SetTimer(Some(self.hwnd), TIMER, FRAME_MS, None);
        }
        self.state.borrow_mut().cards = first.cards.clone();
        let jobs = photo_order(items.len(), session.selected)
            .into_iter()
            .filter_map(|index| {
                let window = session.items.get(index)?;
                let size = items.get(index)?.size;
                (!window.minimized)
                    .then(|| (window.hwnd, (size.0.ceil() as u32, size.1.ceil() as u32)))
            })
            .collect();
        let photo_gen = self
            .photo_worker
            .get_or_insert_with(PhotoWorker::new)
            .submit(jobs);
        self.open = Some(Open {
            session,
            items,
            scene,
            style,
            monitor,
            phase: Phase::Opening(Instant::now()),
            aspects,
            photo_gen,
            layout: first,
            last_tick: Instant::now(),
            opened: Instant::now(),
            chosen: None,
        });
        Ok(true)
    }

    fn root_to_target(&self, scene: &SwitcherScene) -> Result<()> {
        self._target.SetRoot(scene.root())?;
        Ok(())
    }

    pub fn step(&mut self, delta: isize) {
        if let Some(open) = self
            .open
            .as_mut()
            .filter(|o| !matches!(o.phase, Phase::Closing(_)))
        {
            open.session.step(delta);
            open.refresh(&self.gfx, self.hwnd, &self.state);
        }
    }

    pub fn select(&mut self, index: usize) {
        if let Some(open) = self.open.as_mut()
            && open.session.selected != index
        {
            open.session.select(index);
            open.refresh(&self.gfx, self.hwnd, &self.state);
        }
    }

    /// The window to bring to the front, and the switcher goes away.
    pub fn commit(&mut self) -> Option<isize> {
        let chosen = self.open.as_ref()?.session.selected_item().map(|w| w.hwnd);
        if chosen.is_some() {
            // Gone before the window comes, without fading: a game going back to
            // exclusive full screen under our fading window froze for 5 seconds.
            self.hide();
        } else {
            self.begin_close(None);
        }
        chosen
    }

    pub fn cancel(&mut self) {
        self.begin_close(None);
    }

    /// Closes the selected window (Delete) and removes its card.
    pub fn close_selected(&mut self) -> Option<isize> {
        let open = self.open.as_mut()?;
        let index = open.session.selected;
        let hwnd = open.session.items.get(index)?.hwnd;
        pixel_shell::tracker::request_close_window(hwnd);
        open.session.remove(index);
        open.items.remove(index);
        if index < open.aspects.len() {
            open.aspects.remove(index);
        }
        if open.session.items.is_empty() {
            self.begin_close(None);
            return Some(hwnd);
        }
        let items = open.items.clone();
        let _ = open.scene.set_items(&items);
        open.refresh(&self.gfx, self.hwnd, &self.state);
        Some(hwnd)
    }

    fn begin_close(&mut self, chosen: Option<isize>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.chosen = chosen;
        if exit_ms(open.style) <= 0.0 {
            self.hide();
        } else {
            open.phase = Phase::Closing(Instant::now());
        }
    }

    /// One animation frame. Returns the window to bring forward when the Alt
    /// release was lost on its way from the keyboard hook (the hook's message
    /// can find the interface busy): the user let go of Alt, so the choice stands.
    pub fn tick(&mut self) -> Option<isize> {
        let open = self.open.as_mut()?;
        let alt_down = {
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_MENU};
            // SAFETY: Reads the physical state of Alt.
            (unsafe { GetAsyncKeyState(i32::from(VK_MENU.0)) } as u16 & 0x8000) != 0
        };
        if !alt_down
            && matches!(open.phase, Phase::Opening(_) | Phase::Open)
            && open.opened.elapsed().as_millis() > 400
        {
            return self.commit();
        }
        let now = Instant::now();
        let dt = now.duration_since(open.last_tick).as_secs_f32() * 1000.0;
        open.last_tick = now;
        let moving = open.session.tick_visual(dt)
            | self
                .photo_worker
                .as_ref()
                .is_some_and(|worker| open.take_pictures(worker, &mut self.remembered));
        let finished = open.advance(&self.gfx, self.hwnd, &self.state, moving);
        if finished {
            self.hide();
        }
        None
    }

    pub fn hide(&mut self) {
        // SAFETY: Stops our timer and hides our own window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        let _ = self._target.SetRoot(None);
        if let Some(worker) = &self.photo_worker {
            worker.cancel();
        }
        self.open = None;
        self.state.borrow_mut().cards.clear();
    }
}

impl Open {
    fn enter_value(&self) -> f32 {
        match self.phase {
            Phase::Opening(start) => {
                enter_progress(self.style, start.elapsed().as_secs_f32() * 1000.0)
            }
            Phase::Open => 1.0,
            Phase::Closing(start) => {
                exit_progress(self.style, start.elapsed().as_secs_f32() * 1000.0)
            }
        }
    }

    /// Puts the pictures that arrived on their cards. `true` when any did.
    fn take_pictures(&mut self, worker: &PhotoWorker, remembered: &mut PhotoCache) -> bool {
        let mut any = false;
        while let Ok((generation, hwnd, image)) = worker.arrivals.try_recv() {
            if generation != self.photo_gen {
                continue;
            }
            if let Some(identity) = pixel_shell::window_shot::window_identity(hwnd) {
                remembered.insert(identity, smaller(&image, REMEMBERED_WIDTH));
            }
            // By window, not by position: a card may have been closed meanwhile.
            if let Some(index) = self.session.items.iter().position(|w| w.hwnd == hwnd)
                && let Some(item) = self.items.get_mut(index)
            {
                item.image = Some(image);
                self.scene.picture_changed(index);
                any = true;
            }
        }
        any
    }

    fn compute_layout(&self) -> Layout {
        let screen = (
            (self.monitor.rect.right - self.monitor.rect.left) as f32,
            (self.monitor.rect.bottom - self.monitor.rect.top) as f32,
        );
        layout(
            self.style,
            &self.aspects,
            self.session.selected,
            self.session.visual_pos,
            self.enter_value(),
            screen,
        )
    }

    /// Repaints after a selection change.
    fn refresh(&mut self, gfx: &Gfx, hwnd: HWND, state: &RefCell<Shared>) {
        let _ = (gfx, hwnd);
        self.apply_layout(state);
    }

    fn apply_layout(&mut self, state: &RefCell<Shared>) {
        let new = self.compute_layout();
        let _ = self.scene.apply(&new, &self.items, self.session.selected);
        state.borrow_mut().cards = new.cards.clone();
        self.layout = new;
    }

    /// Returns `true` when the closing animation is over.
    fn advance(&mut self, _gfx: &Gfx, _hwnd: HWND, state: &RefCell<Shared>, moving: bool) -> bool {
        match self.phase {
            Phase::Opening(start) => {
                if start.elapsed().as_secs_f32() * 1000.0 >= enter_ms(self.style) {
                    self.phase = Phase::Open;
                }
                self.apply_layout(state);
                false
            }
            Phase::Open => {
                if moving {
                    self.apply_layout(state);
                }
                false
            }
            Phase::Closing(start) => {
                let done = start.elapsed().as_secs_f32() * 1000.0 >= exit_ms(self.style);
                if !done {
                    self.apply_layout(state);
                }
                done
            }
        }
    }
}

impl Drop for AltTab {
    fn drop(&mut self) {
        self.open = None;
        // SAFETY: Detaches the state pointer before the window is destroyed.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = KillTimer(Some(self.hwnd), TIMER);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Static class registration with a valid window procedure.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: module.into(),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` is the `RefCell<Shared>` of the live `AltTab`, or 0.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Shared>;
    let Some(state) = (!ptr.is_null()).then(|| unsafe { &*ptr }) else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    let post = |message: u32, w: usize| {
        if let Ok(shared) = state.try_borrow() {
            // SAFETY: Asynchronous notification to the coordinator window.
            unsafe {
                let _ = PostMessageW(Some(shared.host), message, WPARAM(w), LPARAM(0));
            }
        }
    };
    match msg {
        WM_TIMER if wparam.0 == TIMER => {
            post(MSG_TICK, 0);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (px, py) = (
                i32::from((lparam.0 & 0xFFFF) as i16),
                i32::from(((lparam.0 >> 16) & 0xFFFF) as i16),
            );
            let hit = state
                .try_borrow()
                .ok()
                .and_then(|shared| hit_test(&shared.cards, px as f32, py as f32));
            post(MSG_CLICK, hit.unwrap_or(usize::MAX));
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            post(MSG_WHEEL, usize::from(delta < 0));
            LRESULT(0)
        }
        // SAFETY: Default handling of everything else.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remembered_picture_is_a_small_average_of_the_big_one() {
        // 4×2, left half white and right half black: 2×1 keeps both halves.
        let mut bgra = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                let v = if x < 2 { 255 } else { 0 };
                bgra.extend([v, v, v, 255]);
            }
        }
        let big = IconImage {
            width: 4,
            height: 2,
            bgra,
        };
        let small = smaller(&big, 2);
        assert_eq!((small.width, small.height), (2, 1));
        assert_eq!(small.bgra, [255, 255, 255, 255, 0, 0, 0, 255]);
        // One pixel averages everything.
        assert_eq!(smaller(&big, 1).bgra, [127, 127, 127, 255]);
        // Already small enough, or broken: left as it is.
        assert_eq!(smaller(&big, 4).bgra, big.bgra);
        assert_eq!(smaller(&big, 900).width, 4);
        let broken = IconImage {
            width: 100,
            height: 100,
            bgra: vec![0; 8],
        };
        assert_eq!(smaller(&broken, 10).bgra.len(), 8);
        // A real size: 1229×691 kept at 640×359.
        let photo = IconImage {
            width: 1229,
            height: 691,
            bgra: vec![7; 1229 * 691 * 4],
        };
        let kept = smaller(&photo, REMEMBERED_WIDTH);
        assert_eq!((kept.width, kept.height), (640, 359));
        assert_eq!(kept.bgra.len(), 640 * 359 * 4);
        assert!(kept.bgra.iter().all(|&v| v == 7));
    }

    #[test]
    fn the_chosen_window_is_photographed_first_then_its_neighbours() {
        assert_eq!(photo_order(6, 2), [2, 3, 1, 4, 0, 5]);
        assert_eq!(photo_order(5, 0), [0, 1, 4, 2, 3]);
        assert_eq!(photo_order(1, 0), [0]);
        assert_eq!(photo_order(2, 1), [1, 0]);
        assert!(photo_order(0, 0).is_empty());
        // Every window once, whatever the count and the choice (even a stale one).
        for count in 1..12 {
            for selected in 0..count + 2 {
                let mut order = photo_order(count, selected);
                assert_eq!(order[0], selected.min(count - 1));
                order.sort_unstable();
                assert_eq!(order, (0..count).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn photo_cache_evicts_lru_and_isolates_reused_hwnds() {
        let img = |tag: u8| IconImage {
            width: 1,
            height: 1,
            bgra: vec![tag, tag, tag, 255],
        };
        let key = |hwnd: isize, pid: u32, creation_time: u64| WindowIdentity {
            hwnd,
            pid,
            creation_time,
        };
        let mut cache = PhotoCache::new(3);
        cache.insert(key(1, 100, 10), img(1));
        cache.insert(key(2, 200, 20), img(2));
        cache.insert(key(3, 300, 30), img(3));
        // Touch key(1) so key(2) becomes the least-recently used.
        assert_eq!(cache.get(key(1, 100, 10)).map(|i| i.bgra[0]), Some(1));
        cache.insert(key(4, 400, 40), img(4));
        assert_eq!(cache.len(), 3);
        assert!(cache.get(key(2, 200, 20)).is_none());
        assert_eq!(cache.get(key(1, 100, 10)).map(|i| i.bgra[0]), Some(1));
        // Same HWND with a different pid or creation time must miss.
        assert!(cache.get(key(1, 101, 10)).is_none());
        assert!(cache.get(key(1, 100, 11)).is_none());
    }
}
