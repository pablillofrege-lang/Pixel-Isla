//! Main entry point for the Pixel Isla window.

use anyhow::{Context, Result, bail};
use pixel_shell::island_link::{ISLAND_WINDOW_CLASS, island_is_running, muelle_is_running};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, WPARAM},
        System::Threading::CreateMutexW,
        UI::WindowsAndMessaging::{
            DispatchMessageW, FindWindowExW, GetMessageW, MSG, PostMessageW, TranslateMessage,
            WM_CLOSE,
        },
    },
    core::{Owned, w},
};

use super::{Island, Placement};
use crate::gfx::Gfx;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub quit: bool,
    pub offset_x: i32,
    pub offset_y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Startup {
    Run,
    AlreadyRunning,
    MuelleRunning,
}

fn startup(mutex_existed: bool, window_exists: bool, muelle_running: bool) -> Startup {
    if muelle_running {
        Startup::MuelleRunning
    } else if mutex_existed || window_exists {
        Startup::AlreadyRunning
    } else {
        Startup::Run
    }
}

pub fn parse(args: &[&str]) -> Result<Args> {
    let mut parsed = Args::default();
    let mut iter = args.iter().copied();
    while let Some(arg) = iter.next() {
        match arg {
            "--quit" => parsed.quit = true,
            "--offset-x" => {
                let value = iter.next().context("falta el valor de --offset-x")?;
                parsed.offset_x = value.parse().context("--offset-x debe ser un entero")?;
            }
            "--offset-y" => {
                let value = iter.next().context("falta el valor de --offset-y")?;
                parsed.offset_y = value.parse().context("--offset-y debe ser un entero")?;
            }
            other => bail!("opción no reconocida: {other}"),
        }
    }
    Ok(parsed)
}

pub(crate) fn request_quit() {
    let mut after: Option<HWND> = None;
    for _ in 0..16 {
        // SAFETY: Read-only lookup and posting WM_CLOSE with no payload.
        let Ok(hwnd) = (unsafe { FindWindowExW(None, after, ISLAND_WINDOW_CLASS, None) }) else {
            break;
        };
        if hwnd.0.is_null() {
            break;
        }
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        after = Some(hwnd);
    }
}

pub fn run(args: &[&str]) -> Result<()> {
    let args = parse(args)?;
    if args.quit {
        request_quit();
        return Ok(());
    }

    // SAFETY: Dedicated mutex for standalone `--island` so it does not collide with `Local\PixelIsla`.
    let _single = unsafe { Owned::new(CreateMutexW(None, false, w!("Local\\PixelIsla.Island"))?) };
    // SAFETY: Reads the thread's last error immediately after CreateMutexW.
    let mutex_existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    match startup(mutex_existed, island_is_running(), muelle_is_running()) {
        Startup::MuelleRunning => {
            pixel_shell::log::line(
                "Muelle está en ejecución; se sale sin iniciar para evitar dos islas",
            );
            pixel_shell::log::flush();
            return Ok(());
        }
        Startup::AlreadyRunning => {
            pixel_shell::log::line("ya hay otra isla abierta; se sale sin iniciar");
            pixel_shell::log::flush();
            return Ok(());
        }
        Startup::Run => {}
    }

    let result = run_island(args);
    super::persist::flush_and_wait(super::persist::SHUTDOWN_FLUSH_TIMEOUT);
    if let Err(error) = &result {
        pixel_shell::log::line(&format!("la isla falló: {error:#}"));
    }
    pixel_shell::log::flush();
    result
}

fn run_island(args: Args) -> Result<()> {
    crate::recovery::configure(false);
    let _queue = crate::ui_thread()?;
    let config = pixel_config::load(&pixel_config::default_path())
        .ok()
        .flatten()
        .unwrap_or_default();
    let gfx = Gfx::new_with_mode(config.software_rendering)?
        .with_error_handler(crate::recovery::graphics_error);
    crate::strings::set_language(config.language);

    let _island = Island::create(
        &gfx,
        &config.island,
        Placement {
            offset_x: args.offset_x,
            offset_y: args.offset_y,
            standalone: true,
            secondary: false,
        },
    )?;

    let mut msg = MSG::default();
    // SAFETY: Standard Win32 message loop for the island thread.
    // GetMessageW returns -1 on error, which must end the loop as WM_QUIT does.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn island_arguments_are_parsed() -> Result<()> {
        assert_eq!(
            parse(&[])?,
            Args {
                quit: false,
                offset_x: 0,
                offset_y: 0,
            }
        );
        assert_eq!(
            parse(&["--offset-x", "-300", "--offset-y", "40"])?,
            Args {
                quit: false,
                offset_x: -300,
                offset_y: 40,
            }
        );
        assert!(parse(&["--quit"])?.quit);
        for bad in [&["--offset-x"][..], &["--offset-x", "abc"], &["--bogus"]] {
            assert!(parse(bad).is_err());
        }
        Ok(())
    }

    #[test]
    fn a_second_island_does_not_start() {
        assert_eq!(startup(false, false, false), Startup::Run);
        assert_eq!(startup(true, false, false), Startup::AlreadyRunning);
        assert_eq!(startup(false, true, false), Startup::AlreadyRunning);
        assert_eq!(startup(false, false, true), Startup::MuelleRunning);
        assert_eq!(startup(true, true, true), Startup::MuelleRunning);
    }
}
