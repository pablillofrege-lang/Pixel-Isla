//! Network side of the streaming options: the link to OBS Studio on this PC
//! and the live chat of Twitch and YouTube. Every client is a thread that
//! exists only while its option is on, and each one stops on `Drop`.

pub mod chat;
pub mod obs;

use std::{
    net::TcpStream,
    os::windows::io::{AsRawSocket, RawSocket},
    sync::{
        Condvar, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::PostMessageW,
};

/// Wakes the island's window when a client has something new.
#[derive(Clone, Copy, Debug)]
pub struct Notify {
    pub hwnd: isize,
    pub msg: u32,
}

impl Notify {
    pub fn post(self) {
        // SAFETY: Posting a plain message; a window that is gone just ignores it.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as *mut _)),
                self.msg,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

/// How a client thread rests and how it is stopped. A thread never wakes on a
/// tick: it blocks in a network read or in [`StopGate::wait`] until something
/// real happens (data, a command, the end of a back-off, `stop`).
#[derive(Default)]
pub struct StopGate {
    stopped: Mutex<bool>,
    wake: Condvar,
    /// Sockets the thread is blocked on (as raw handles); `stop` cancels their reads. See [`Registered`] for why a handle never goes stale.
    sockets: Mutex<Vec<RawSocket>>,
    /// How many times the thread woke up (a test counts them).
    wakeups: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps a socket registered in a [`StopGate`]. Dropping it removes the socket,
/// taking the gate's lock, so `stop` can never shut a handle that has already
/// been closed (and maybe reused by another socket).
pub struct Registered<'a> {
    gate: &'a StopGate,
    raw: RawSocket,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        lock(&self.gate.sockets).retain(|raw| *raw != self.raw);
    }
}

impl StopGate {
    #[must_use]
    pub fn stopped(&self) -> bool {
        *lock(&self.stopped)
    }

    /// Stops: wakes a thread resting in `wait` and interrupts one stuck in a read.
    pub fn stop(&self) {
        *lock(&self.stopped) = true;
        self.wake.notify_all();
        self.interrupt();
    }

    /// Interrupts the reads pending on the registered sockets. On Windows a
    /// `shutdown` does not wake a blocked `recv`; cancelling its I/O does. The
    /// lock is held while doing it: a thread cannot close a socket (its
    /// `Registered` guard needs this lock first), so the handle is valid.
    fn interrupt(&self) {
        for raw in lock(&self.sockets).iter() {
            // SAFETY: `raw` is a live socket of the thread (see above).
            unsafe {
                let _ = windows::Win32::System::IO::CancelIoEx(
                    windows::Win32::Foundation::HANDLE(*raw as usize as *mut _),
                    None,
                );
            }
        }
    }

    /// Stops and waits for the threads. A read the thread had not started yet
    /// when `stop` interrupted would block for good, so the interruption is
    /// repeated until each thread is gone.
    pub fn stop_and_join(&self, threads: impl IntoIterator<Item = std::thread::JoinHandle<()>>) {
        self.stop();
        for thread in threads {
            while !thread.is_finished() {
                self.interrupt();
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = thread.join();
        }
    }

    /// Rests for `ms`, or until `stop`. `true` if it was stopped.
    pub fn wait(&self, ms: u64) -> bool {
        let deadline = Instant::now() + Duration::from_millis(ms);
        let mut stopped = lock(&self.stopped);
        while !*stopped {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            stopped = self
                .wake
                .wait_timeout(stopped, left)
                .map_or_else(|e| e.into_inner().0, |(guard, _)| guard);
        }
        self.wakeups.fetch_add(1, Ordering::Relaxed);
        *stopped
    }

    /// Registers the socket the thread is about to block on, until the returned
    /// guard is dropped. Declare the guard AFTER the stream so it is dropped
    /// first. If the gate is already stopped, the thread's loop sees it.
    pub fn watch<'a>(&'a self, socket: &TcpStream) -> Registered<'a> {
        let raw = socket.as_raw_socket();
        lock(&self.sockets).push(raw);
        Registered { gate: self, raw }
    }

    /// Counts one wake-up of the thread.
    pub fn woke(&self) {
        self.wakeups.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    #[must_use]
    pub fn wakeups(&self) -> u64 {
        self.wakeups.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::{io::Read, net::TcpListener, sync::Arc};

    use super::*;

    #[test]
    fn stop_wakes_a_thread_resting_and_one_blocked_in_a_read() {
        let gate = Arc::new(StopGate::default());
        // Resting for a minute: stop cuts it short and reports it.
        let resting = {
            let gate = Arc::clone(&gate);
            std::thread::spawn(move || gate.wait(60_000))
        };
        // Blocked in a read with no timeout on a socket that never speaks.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_server, _) = listener.accept().unwrap();
        let reading = {
            let gate = Arc::clone(&gate);
            std::thread::spawn(move || {
                let mut client = client;
                let _registered = gate.watch(&client);
                let mut byte = [0u8; 1];
                client.read(&mut byte).unwrap_or(0)
            })
        };
        std::thread::sleep(Duration::from_millis(200));
        let began = Instant::now();
        gate.stop();
        assert!(resting.join().unwrap());
        assert_eq!(reading.join().unwrap(), 0);
        assert!(began.elapsed() < Duration::from_secs(2));
        // Once stopped, waiting returns at once.
        assert!(gate.wait(60_000));
    }
}
