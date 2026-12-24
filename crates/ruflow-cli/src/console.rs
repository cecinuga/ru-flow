//! The Windows console window (`ruflow.exe` is a console program with a GUI command).
//!
//! From a terminal, `ruflow` shares the terminal's console. From Explorer or the
//! Start menu, Windows opens a new console window just for this process. That
//! window has to go away once the app is on screen, and has to stay long enough to
//! be read if the app could not start.

use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

/// True if Windows opened the console window only for this process.
pub fn is_ours() -> bool {
    let mut pids = [0u32; 2];
    // SAFETY: the pointer and the length describe `pids`.
    unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) == 1 }
}

/// Close the console window, unless it is a terminal that the user is working in.
#[cfg_attr(not(feature = "ui"), allow(dead_code))]
pub fn close() {
    if is_ours() {
        // SAFETY: no arguments; output written afterwards is discarded.
        unsafe { FreeConsole() };
    }
}

/// Wait for Enter, so that an error can be read before the console window closes.
pub fn keep_open() {
    if is_ours() {
        eprintln!("Press Enter to close this window.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}
