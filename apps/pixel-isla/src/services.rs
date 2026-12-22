//! Services that live next to the bar and the first island, each one only
//! while its setting is on: the animated wallpaper and the islands of the
//! other screens. With everything off nothing here runs.

use std::{
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread::JoinHandle,
};

use anyhow::{Result, anyhow};
use pixel_config::{Config, IslandConfig, LiveWallpaperConfig, SurfaceTheme};
use pixel_core::island::theme::resolve_reduced_motion;
use pixel_shell::{system, wallpaper::Wallpaper};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
        TranslateMessage, WM_APP, WM_QUIT,
    },
};

use crate::{
    gfx::Gfx,
    island::{Island, Placement},
    recovery,
};

const WM_ISLAND_CONFIG: u32 = WM_APP + 1;

#[derive(Default)]
pub struct Services {
    wallpaper: Option<Wallpaper>,
    extra_islands: Vec<ExtraIsland>,
    snow: crate::snow::Snow,
}

impl Services {
    /// Brings the services in line with the settings (also after a display change).
    pub fn apply(&mut self, config: &Config) {
        self.apply_wallpaper(&config.island.live_wallpaper);
        self.apply_islands(config);
    }

    /// The snow over the desktop, drawn with the graphics of the calling thread.
    pub fn apply_snow(&mut self, gfx: &Gfx, config: &IslandConfig) {
        let screens = if config.surface == SurfaceTheme::Christmas && config.desktop_snow {
            system::monitors_with_ids()
                .into_iter()
                .map(|(_, monitor)| monitor)
                .collect()
        } else {
            Vec::new()
        };
        let still = resolve_reduced_motion(
            config.accessibility.reduce_motion,
            system::animations_enabled(),
        );
        self.snow.apply(gfx, &screens, still);
    }

    fn apply_wallpaper(&mut self, config: &LiveWallpaperConfig) {
        if !wallpaper_wanted(config) {
            self.wallpaper = None;
            return;
        }
        match &self.wallpaper {
            Some(wallpaper) => wallpaper.apply(config),
            None => match Wallpaper::start(config) {
                Ok(wallpaper) => self.wallpaper = Some(wallpaper),
                Err(reason) => {
                    pixel_shell::log::line(&format!("fondo animado: no arrancó: {reason}"));
                }
            },
        }
    }

    fn apply_islands(&mut self, config: &Config) {
        let wanted = if config.island.all_monitors {
            extra_screens(&system::monitors_with_ids(), system::primary_monitor())
        } else {
            Vec::new()
        };
        self.extra_islands
            .retain(|island| wanted.contains(&island.screen));
        for island in &self.extra_islands {
            island.apply(&config.island);
        }
        for screen in wanted {
            if self
                .extra_islands
                .iter()
                .any(|island| island.screen == screen)
            {
                continue;
            }
            match ExtraIsland::start(screen.clone(), config) {
                Ok(island) => self.extra_islands.push(island),
                Err(error) => pixel_shell::log::line(&format!(
                    "isla de otra pantalla ({screen}): no arrancó: {error:#}"
                )),
            }
        }
    }
}

/// Whether the wallpaper has anything to play.
#[must_use]
pub fn wallpaper_wanted(config: &LiveWallpaperConfig) -> bool {
    config.enabled
        && (!config.file.trim().is_empty()
            || config
                .screens
                .iter()
                .any(|screen| !screen.file.trim().is_empty()))
}

/// Ids of the screens that get an extra island: every one but the primary,
/// which the first island already covers.
#[must_use]
pub fn extra_screens(
    screens: &[(String, system::Monitor)],
    primary: Option<system::Monitor>,
) -> Vec<String> {
    screens
        .iter()
        .filter(|(_, monitor)| primary.is_none_or(|primary| monitor.screen != primary.screen))
        .map(|(id, _)| id.clone())
        .collect()
}

/// The island of another screen: its own thread with its own window and
/// graphics, ended by dropping this handle.
struct ExtraIsland {
    screen: String,
    thread_id: u32,
    config: Arc<Mutex<IslandConfig>>,
    thread: Option<JoinHandle<()>>,
}

impl ExtraIsland {
    fn start(screen: String, config: &Config) -> Result<Self> {
        let shared = Arc::new(Mutex::new(for_screen(&config.island, &screen)));
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_shared = Arc::clone(&shared);
        let software = config.software_rendering;
        let thread = std::thread::Builder::new()
            .name("pixel-isla-extra-island".into())
            .spawn(move || run(&thread_shared, software, &ready_tx))?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                screen,
                thread_id,
                config: shared,
                thread: Some(thread),
            }),
            Ok(Err(reason)) => {
                let _ = thread.join();
                Err(anyhow!(reason))
            }
            Err(_) => Err(anyhow!("el hilo de la isla terminó al arrancar")),
        }
    }

    fn apply(&self, config: &IslandConfig) {
        *self.config.lock().unwrap_or_else(PoisonError::into_inner) =
            for_screen(config, &self.screen);
        // SAFETY: A plain message to a live thread of this process.
        let _ =
            unsafe { PostThreadMessageW(self.thread_id, WM_ISLAND_CONFIG, WPARAM(0), LPARAM(0)) };
    }
}

impl Drop for ExtraIsland {
    fn drop(&mut self) {
        // SAFETY: As above.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The settings of the island of `screen`: the same style, on that screen alone.
fn for_screen(config: &IslandConfig, screen: &str) -> IslandConfig {
    let mut config = config.clone();
    config.monitor = screen.to_owned();
    config.all_monitors = false;
    config
}

fn run(
    shared: &Arc<Mutex<IslandConfig>>,
    software: bool,
    ready: &mpsc::Sender<Result<u32, String>>,
) {
    let outcome = (|| -> Result<(u32, Island, Gfx, windows::System::DispatcherQueueController)> {
        let queue = crate::ui_thread()?;
        let gfx = Gfx::new_with_mode(software)?.with_error_handler(recovery::graphics_error);
        let config = shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let island = Island::create(
            &gfx,
            &config,
            Placement {
                secondary: true,
                ..Placement::default()
            },
        )?;
        // SAFETY: Always safe to read the thread id.
        Ok((unsafe { GetCurrentThreadId() }, island, gfx, queue))
    })();
    let (thread_id, island, _gfx, _queue) = match outcome {
        Ok(parts) => parts,
        Err(error) => {
            let _ = ready.send(Err(format!("{error:#}")));
            return;
        }
    };
    // Creates the message queue before anyone posts to it.
    let mut msg = MSG::default();
    // SAFETY: Peeking without removing a message that never arrives.
    let _ = unsafe { PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_NOREMOVE) };
    let _ = ready.send(Ok(thread_id));
    // SAFETY: Standard message loop of this thread.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_ISLAND_CONFIG {
            let config = shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let _ = island.apply(&config);
        } else {
            // SAFETY: Standard dispatch.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    drop(island);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pixel_config::ScreenVideo;
    use windows::Win32::Foundation::RECT;

    fn monitor(left: i32, top: i32, right: i32, bottom: i32) -> system::Monitor {
        system::Monitor {
            screen: RECT {
                left,
                top,
                right,
                bottom,
            },
            work_left: left,
            work_top: top,
            work_right: right,
            work_bottom: bottom,
            scale: 1.0,
        }
    }

    #[test]
    fn every_screen_but_the_primary_gets_an_extra_island() {
        let primary = monitor(0, 0, 2560, 1440);
        let screens = vec![
            ("A".to_owned(), primary),
            ("B".to_owned(), monitor(-3840, 0, 0, 2160)),
            ("C".to_owned(), monitor(2560, 0, 4480, 1080)),
        ];
        assert_eq!(extra_screens(&screens, Some(primary)), ["B", "C"]);
        assert!(extra_screens(&screens[..1], Some(primary)).is_empty());
        // Without a primary, nothing is left out.
        assert_eq!(extra_screens(&screens, None).len(), 3);
    }

    #[test]
    fn an_extra_island_keeps_the_style_and_takes_its_own_screen() {
        let config = IslandConfig {
            all_monitors: true,
            monitor: "otra".into(),
            size_percent: 120,
            ..IslandConfig::default()
        };
        let mine = for_screen(&config, "B");
        assert_eq!(mine.monitor, "B");
        assert!(!mine.all_monitors);
        assert_eq!(mine.size_percent, 120);
    }

    #[test]
    fn with_everything_off_nothing_is_started() {
        let mut services = Services::default();
        services.apply(&Config::default());
        assert!(services.wallpaper.is_none());
        assert!(services.extra_islands.is_empty());
        // Switching the wallpaper on with no video still starts nothing.
        let mut config = Config::default();
        config.island.live_wallpaper.enabled = true;
        services.apply(&config);
        assert!(services.wallpaper.is_none());
    }

    #[test]
    fn the_wallpaper_needs_the_switch_and_a_video() {
        let mut config = LiveWallpaperConfig::default();
        assert!(!wallpaper_wanted(&config));
        config.enabled = true;
        assert!(!wallpaper_wanted(&config));
        config.screens.push(ScreenVideo {
            monitor: "A".into(),
            file: "uno.mp4".into(),
        });
        assert!(wallpaper_wanted(&config));
        config.screens.clear();
        config.file = "dos.mp4".into();
        assert!(wallpaper_wanted(&config));
        config.enabled = false;
        assert!(!wallpaper_wanted(&config));
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use pixel_shell::island_link::ISLAND_WINDOW_CLASS;
    use windows::Win32::{
        Foundation::{HWND, RECT},
        UI::WindowsAndMessaging::{FindWindowExW, GetWindowRect, IsWindowVisible},
    };

    /// Windows of the island class: (visible, rectangle).
    fn island_windows() -> Vec<(bool, RECT)> {
        let mut found = Vec::new();
        let mut after: Option<HWND> = None;
        for _ in 0..16 {
            // SAFETY: Read-only enumeration of windows by class.
            let Ok(hwnd) = (unsafe { FindWindowExW(None, after, ISLAND_WINDOW_CLASS, None) })
            else {
                break;
            };
            if hwnd.0.is_null() {
                break;
            }
            let mut rect = RECT::default();
            // SAFETY: Read-only queries.
            unsafe {
                let _ = GetWindowRect(hwnd, &mut rect);
                found.push((IsWindowVisible(hwnd).as_bool(), rect));
            }
            after = Some(hwnd);
        }
        found
    }

    /// Starts the island of the second screen for a moment and checks its window is there and goes away.
    #[test]
    #[ignore = "Briefly opens a real island window on the second screen; run by hand"]
    fn live_smoke_an_island_appears_on_the_other_screen_and_leaves() {
        let screens = system::monitors_with_ids();
        let extra = extra_screens(&screens, system::primary_monitor());
        let Some(id) = extra.first() else {
            println!("sólo hay una pantalla: prueba omitida");
            return;
        };
        let monitor = screens
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, m)| m.screen);
        let before = island_windows().len();
        let mut config = Config::default();
        config.island.all_monitors = true;
        let island = ExtraIsland::start(id.clone(), &config);
        let island = match island {
            Ok(island) => island,
            Err(error) => panic!("la isla de la otra pantalla no arrancó: {error:#}"),
        };
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let windows = island_windows();
        println!(
            "ventanas de isla antes {before}, con la extra {}: {windows:?}",
            windows.len()
        );
        assert_eq!(windows.len(), before + 1);
        if let Some(screen) = monitor {
            let on_screen = windows.iter().any(|(_, r)| {
                r.left >= screen.left - 1
                    && r.right <= screen.right + 1
                    && r.top >= screen.top - 1
                    && r.top <= screen.top + 1
            });
            assert!(
                on_screen,
                "ninguna ventana de isla está arriba de la pantalla {id}"
            );
        }
        drop(island);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(
            island_windows().len(),
            before,
            "la ventana de la isla extra sigue ahí"
        );
    }
}
