//! Pixel Isla: isla superior y barra inferior para Windows 11.
//!
//! Uso:
//! - `pixel-isla`                                inicia Pixel Isla (barra + isla)
//! - `pixel-isla --quit`                         cierra Pixel Isla
//! - `pixel-isla --restore`                      devuelve la barra de Windows y cierra Pixel Isla
//! - `pixel-isla --autostart on|off`             activa o desactiva el arranque con Windows
//! - `pixel-isla --island [--offset-x N] [--offset-y N] | --island --quit`  solo isla
//! - `pixel-isla --guard <pid>`                  proceso guardián interno
//! - `pixel-isla --tile <id> <título> [valor]`   pone un mosaico en la tarjeta de la isla
//! - `pixel-isla --permitir-fps`                 pide a Windows permiso para contar los FPS (grupo «Performance Log Users»)
//! - `pixel-isla --usage-worker`                 lector interno de límites de IA

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accessories;
mod alerts;
mod alt_tab;
mod bar;
mod cli;
mod gfx;
mod guard;
mod island;
mod media;
mod media_site;
mod recovery;
mod services;
mod snow;
mod stream;
mod strings;
mod strings_h;
mod usage;
mod web_drawer;
mod web_extensions;

use std::env;

use anyhow::{Context, Result, bail};
use pixel_shell::{autostart, island_link, taskbar};
use windows::{
    System::DispatcherQueueController,
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::{
            Com::CoIncrementMTAUsage,
            Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode},
            LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Threading::CreateMutexW,
            WinRT::{
                CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
                DispatcherQueueOptions,
            },
        },
        UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
    },
    core::{Owned, w},
};

fn main() -> Result<()> {
    // Suppress system modal error dialogs (missing DLLs, missing ordinals in 3rd-party shell extensions).
    // SAFETY: Affects process-level error mode without side effects on memory or concurrency.
    unsafe {
        let _ = SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }
    let args: Vec<String> = env::args().skip(1).collect();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    match refs.as_slice() {
        [] => run_app(false),
        [recovery::RECOVERED_FLAG] => run_app(true),
        ["--quit"] => {
            bar::request_quit();
            island::standalone::request_quit();
            Ok(())
        }
        ["--restore"] => {
            bar::request_quit();
            island::standalone::request_quit();
            taskbar::give_back();
            pixel_shell::flyout::restore_native();
            Ok(())
        }
        ["--permitir-fps"] => pixel_shell::present_trace::request_permission()
            .map_err(|motivo| anyhow::anyhow!("no se pudo pedir el permiso: {motivo}")),
        ["--tile", rest @ ..] => cli::tile(rest),
        ["--shelf", rest @ ..] => cli::shelf(rest),
        ["--autostart", "on"] => {
            let exe = env::current_exe().context("no se pudo localizar pixel-isla.exe")?;
            Ok(autostart::set(Some(&exe.to_string_lossy()))?)
        }
        ["--autostart", "off"] => Ok(autostart::set(None)?),
        [guard::FLAG, pid] => guard::run(pid.parse().context("pid no válido")?),
        ["--usage-worker"] => usage::worker_main(),
        [bar::weather::WORKER_FLAG] => bar::weather::worker_main(),
        [accessories::FLAG] => accessories::worker_main(None, true, false),
        [accessories::FLAG, visibility] => accessories::worker_main(Some(visibility), true, false),
        [accessories::BLUETOOTH_FLAG] => accessories::worker_main(None, false, true),
        [accessories::BLUETOOTH_FLAG, visibility] => {
            accessories::worker_main(Some(visibility), false, true)
        }
        [accessories::BLUETOOTH_FLAG, visibility, "legacy"] => {
            accessories::worker_main(Some(visibility), true, true)
        }
        [accessories::USB_FLAG] => accessories::usb_worker_main(),
        ["--island", rest @ ..] => island::standalone::run(rest),
        _ => bail!(
            "uso: pixel-isla [--quit | --restore | --autostart on|off | --tile <id> <título> [valor] | --shelf <ruta> | --island [--offset-x N] [--offset-y N]]"
        ),
    }
}

fn run_app(recovered: bool) -> Result<()> {
    if island_link::muelle_is_running() {
        pixel_shell::log::line(
            "Muelle está en ejecución; se sale sin iniciar para evitar dos islas o barras",
        );
        pixel_shell::log::flush();
        return Ok(());
    }

    // SAFETY: The static name is valid; the handle is released when the process exits.
    let _single = unsafe { Owned::new(CreateMutexW(None, false, w!("Local\\PixelIsla"))?) };
    // SAFETY: Reads the thread's last error immediately after CreateMutexW.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        guard::recover_existing()?;
        return Ok(());
    }

    recovery::configure(recovered);
    let startup = std::time::Instant::now();
    pixel_shell::log::line(concat!(
        "Pixel Isla iniciado, versión ",
        env!("CARGO_PKG_VERSION")
    ));
    // Keep the watchdog channels alive through startup errors and final cleanup.
    let _guard_channels = guard::spawn()?;
    // A previous run killed together with its guard may have left it transparent.
    pixel_shell::flyout::restore_native();
    let result = initialize_app();
    if let Err(error) = &result {
        recovery::graphics_error(error);
        pixel_shell::log::line(&format!(
            "Pixel Isla falló tras {} ms desde el inicio: {error:#}",
            startup.elapsed().as_millis()
        ));
    }
    island::persist::flush_and_wait(island::persist::SHUTDOWN_FLUSH_TIMEOUT);
    taskbar::give_back_on_exit();
    pixel_shell::log::flush();
    result
}

fn initialize_app() -> Result<()> {
    let _queue = ui_thread()?;
    let _ = std::thread::Builder::new()
        .name("pixel-isla-autostart".into())
        .spawn(autostart::migrate);
    bar::run()
}

/// Keeps what draws the island in memory until the process ends. Without this, the
/// first background thread to finish with COM takes the last multithreaded apartment
/// with it, and Windows unloads `dcomp.dll` while the interface is being created.
fn keep_windows_parts_loaded() {
    // SAFETY: Both are deliberately never released, so nothing can use them after
    // they are gone. A failure leaves things as they were.
    let (apartment, library) = unsafe {
        (
            CoIncrementMTAUsage(),
            LoadLibraryExW(w!("dcomp.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32),
        )
    };
    for error in [apartment.err(), library.err()].into_iter().flatten() {
        pixel_shell::log::line(&format!(
            "No se pudo dejar cargada la parte gráfica: {error}"
        ));
    }
}

pub(crate) fn ui_thread() -> Result<DispatcherQueueController> {
    // SAFETY: Sets DPI awareness (if not already locked by the application manifest)
    // and initializes the dispatcher before creating windows.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // The compositor requires a dispatcher queue on its thread; this also
        // initializes COM, which icon extraction requires.
        let queue = CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?;
        keep_windows_parts_loaded();
        Ok(queue)
    }
}

#[cfg(test)]
mod tests {
    use std::{env, process::Command, sync::mpsc, thread};

    use anyhow::{Result, ensure};
    use windows::{
        UI::Composition::Compositor,
        Win32::System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            TaskScheduler::{ITaskService, TaskScheduler},
            WinRT::Composition::ICompositorInterop,
        },
        core::Interface,
    };

    const CHILD: &str = "PIXEL_ISLA_TEST_STARTUP";

    /// The autostart check can finish while the interface is being created. In its
    /// own process: when this breaks it is an access violation, not a failed assert.
    #[test]
    fn a_background_thread_that_ends_does_not_unload_the_compositor() -> Result<()> {
        if env::var_os(CHILD).is_none() {
            let output = Command::new(env::current_exe()?)
                .args([
                    "--exact",
                    "tests::a_background_thread_that_ends_does_not_unload_the_compositor",
                ])
                .env(CHILD, "1")
                .output()?;
            ensure!(output.status.success(), "{}", output.status);
            // A renamed test would run nothing and still succeed.
            ensure!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return Ok(());
        }
        let _queue = super::ui_thread()?;
        let (started, wait_start) = mpsc::channel();
        let (finish, wait_finish) = mpsc::channel::<()>();
        let worker = thread::spawn(move || {
            // SAFETY: COM is balanced on this thread and the service goes first.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let service: windows::core::Result<ITaskService> =
                    CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER);
                let _ = started.send(());
                let _ = wait_finish.recv();
                drop(service);
                CoUninitialize();
            }
        });
        wait_start.recv()?;
        let compositor = Compositor::new()?;
        finish.send(())?;
        ensure!(worker.join().is_ok());
        compositor.cast::<ICompositorInterop>()?;
        Ok(())
    }
}
