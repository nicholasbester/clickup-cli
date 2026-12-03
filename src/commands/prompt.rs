//! Terminal prompts for `setup` and `auth login`, behind a trait so the
//! decisions (when to prompt, what to ask, how to treat empty answers) can be
//! unit-tested with scripted answers instead of a real terminal.
use crate::error::CliError;
use std::io::{self, BufRead, IsTerminal, Write};

pub trait Prompter {
    /// Prompt only when both stdin and stderr are terminals: piped or
    /// redirected runs must never block on (or be confused by) a prompt.
    fn interactive(&self) -> bool;
    /// One line of guidance on stderr.
    fn note(&mut self, message: &str);
    /// Ask with echo. Returns the trimmed answer ("" at EOF).
    fn ask(&mut self, prompt: &str) -> Result<String, CliError>;
    /// Ask without echo (secrets). Returns the trimmed answer. An error means
    /// hidden input is unavailable here; callers turn it into a message that
    /// names a non-interactive alternative with [`hidden_input_failed`].
    fn ask_hidden(&mut self, prompt: &str) -> io::Result<String>;
}

/// Map a failed hidden read to an exit-1 error. `alternative` says how to
/// supply the value without a terminal. The I/O error never carries input.
pub(crate) fn hidden_input_failed(err: io::Error, alternative: &str) -> CliError {
    let message = if err.kind() == io::ErrorKind::Interrupted {
        "Interrupted".to_string()
    } else {
        format!(
            "Cannot read hidden input in this terminal; {} ({})",
            alternative, err
        )
    };
    CliError::ClientError { message, status: 0 }
}

/// The real terminal: prompts on stderr, answers from stdin / the TTY.
pub struct TerminalPrompter;

impl Prompter for TerminalPrompter {
    fn interactive(&self) -> bool {
        io::stdin().is_terminal() && io::stderr().is_terminal() && stdin_is_console()
    }

    fn note(&mut self, message: &str) {
        eprintln!("{}", message);
    }

    fn ask(&mut self, prompt: &str) -> Result<String, CliError> {
        eprint!("{}", prompt);
        io::stderr().flush()?;
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        Ok(line.trim().to_string())
    }

    fn ask_hidden(&mut self, prompt: &str) -> io::Result<String> {
        Ok(read_hidden(prompt)?.trim().to_string())
    }
}

/// Unix needs nothing beyond `is_terminal`.
#[cfg(not(windows))]
fn stdin_is_console() -> bool {
    true
}

/// Windows: `is_terminal` also reports MSYS/mintty ptys (Git Bash), but the
/// hidden read uses the console (CONIN$), which they do not provide. Only a
/// real console counts as interactive.
#[cfg(windows)]
fn stdin_is_console() -> bool {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, CONSOLE_MODE, STD_INPUT_HANDLE,
    };
    let mut mode: CONSOLE_MODE = 0;
    // SAFETY: GetStdHandle has no preconditions; GetConsoleMode only writes
    // `mode` and fails cleanly for a non-console handle.
    unsafe { GetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &mut mode) != 0 }
}

/// Windows: the console only echoes type-ahead when a cooked read consumes
/// it, and rpassword switches echo off before reading, so printing the
/// prompt first cannot leak input.
#[cfg(windows)]
fn read_hidden(prompt: &str) -> io::Result<String> {
    eprint!("{}", prompt);
    io::stderr().flush()?;
    rpassword::read_password()
}

#[cfg(unix)]
fn read_hidden(prompt: &str) -> io::Result<String> {
    unix::read_hidden(prompt)
}

#[cfg(not(any(unix, windows)))]
fn read_hidden(_prompt: &str) -> io::Result<String> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no hidden input on this platform",
    ))
}

#[cfg(unix)]
mod unix {
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::os::fd::AsRawFd;
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

    /// Restores the terminal settings on drop (normal return, error or
    /// unwinding panic), then removes the signal handlers.
    struct TermGuard {
        tty: File,
        original: libc::termios,
        signals: SignalRestore,
    }

    impl Drop for TermGuard {
        fn drop(&mut self) {
            // SAFETY: the fd is open for the guard's lifetime; `original`
            // came from tcgetattr on it.
            unsafe {
                libc::tcsetattr(self.tty.as_raw_fd(), libc::TCSANOW, &self.original);
            }
            // Only now drop the handlers: a signal arriving in between finds
            // the terminal already restored and re-restoring is harmless.
            self.signals.uninstall();
        }
    }

    /// Signals whose default action ends the process. With ISIG off, the
    /// keyboard cannot send them, but `kill`, a closed terminal (SIGHUP) or a
    /// supervisor can; without a handler the shell would be left raw.
    ///
    /// Known, accepted gaps:
    /// - An external SIGTSTP (`kill -TSTP`; Ctrl-Z cannot send it with ISIG
    ///   off) stops the process with the terminal still raw. Job-control
    ///   shells restore their own terminal settings when a job stops.
    /// - A handler that loaded `SAVED_FD` just before uninstall() cleared it
    ///   may call tcsetattr after the tty file is closed. If that fd number
    ///   was reused for another terminal in those few instructions, it gets
    ///   the saved settings; for anything else the call fails harmlessly. The
    ///   process is about to end from the re-raised signal either way.
    const SIGNALS: [libc::c_int; 4] = [libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT, libc::SIGINT];

    /// State shared with the signal handler.
    ///
    /// Invariants (what makes the `unsafe` below sound):
    /// - At most one hidden read runs at a time (prompts are sequential on
    ///   the main thread), so only one `SignalRestore` exists.
    /// - `TERMIOS` and `PREVIOUS` are written only while `SAVED_FD` is -1 and
    ///   before any handler is installed; `SAVED_FD` is then stored with
    ///   Release. The handler loads `SAVED_FD` with Acquire and only reads
    ///   them when it is >= 0. They are not written again until every handler
    ///   has been removed.
    /// - The handler calls only async-signal-safe functions: tcsetattr,
    ///   sigaction and raise.
    struct SharedCell<T>(std::cell::UnsafeCell<std::mem::MaybeUninit<T>>);
    // SAFETY: access is serialised by the invariants above.
    unsafe impl<T> Sync for SharedCell<T> {}

    static SAVED_FD: AtomicI32 = AtomicI32::new(-1);
    static TERMIOS: SharedCell<libc::termios> =
        SharedCell(std::cell::UnsafeCell::new(std::mem::MaybeUninit::uninit()));
    static PREVIOUS: SharedCell<[libc::sigaction; 4]> =
        SharedCell(std::cell::UnsafeCell::new(std::mem::MaybeUninit::uninit()));
    /// Bit i set: our handler is installed for SIGNALS[i].
    static INSTALLED: AtomicU32 = AtomicU32::new(0);

    extern "C" fn restore_and_reraise(signal: libc::c_int) {
        let fd = SAVED_FD.load(Ordering::Acquire);
        if fd < 0 {
            // Entered just as uninstall() released the state: the terminal is
            // already restored, but the signal must still end the process.
            // This handler is only ever installed over SIG_DFL, so resetting
            // to SIG_DFL and re-raising is exactly the default behaviour.
            // SAFETY: sigaction and raise are async-signal-safe; a zeroed
            // sigaction with SIG_DFL is a valid argument.
            unsafe {
                let mut default: libc::sigaction = std::mem::zeroed();
                default.sa_sigaction = libc::SIG_DFL;
                libc::sigemptyset(&mut default.sa_mask);
                libc::sigaction(signal, &default, std::ptr::null_mut());
                libc::raise(signal);
            }
            return;
        }
        // SAFETY: see the invariants on SharedCell; fd >= 0 means TERMIOS
        // and PREVIOUS are initialised and stable.
        unsafe {
            libc::tcsetattr(fd, libc::TCSANOW, (*TERMIOS.0.get()).as_ptr());
            if let Some(i) = SIGNALS.iter().position(|&s| s == signal) {
                let previous = &(*PREVIOUS.0.get()).assume_init_ref()[i];
                libc::sigaction(signal, previous, std::ptr::null_mut());
            }
            // The signal is blocked while this handler runs, so it is
            // delivered with the default action as soon as the handler returns.
            libc::raise(signal);
        }
    }

    struct SignalRestore;

    impl SignalRestore {
        /// Save the terminal state for the handler and install it for every
        /// signal still at its default action (an ignored signal, e.g. SIGHUP
        /// under nohup, stays ignored and needs nothing).
        fn install(fd: libc::c_int, original: &libc::termios) -> Self {
            debug_assert_eq!(SAVED_FD.load(Ordering::Acquire), -1);
            // SAFETY: SAVED_FD is -1 and no handler is installed (invariants),
            // so nothing reads these cells concurrently. sigaction structs are
            // plain data; zeroed is a valid starting value.
            unsafe {
                (*TERMIOS.0.get()).write(*original);
                let mut previous: [libc::sigaction; 4] = std::mem::zeroed();
                for (i, &signal) in SIGNALS.iter().enumerate() {
                    libc::sigaction(signal, std::ptr::null(), &mut previous[i]);
                }
                (*PREVIOUS.0.get()).write(previous);
                SAVED_FD.store(fd, Ordering::Release);
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = restore_and_reraise as extern "C" fn(libc::c_int) as usize;
                libc::sigemptyset(&mut action.sa_mask);
                let mut installed = 0u32;
                for (i, &signal) in SIGNALS.iter().enumerate() {
                    if previous[i].sa_sigaction == libc::SIG_DFL
                        && libc::sigaction(signal, &action, std::ptr::null_mut()) == 0
                    {
                        installed |= 1 << i;
                    }
                }
                INSTALLED.store(installed, Ordering::Release);
            }
            SignalRestore
        }

        /// Put the previous dispositions back, then release the shared state.
        fn uninstall(&mut self) {
            let installed = INSTALLED.swap(0, Ordering::AcqRel);
            // SAFETY: PREVIOUS was initialised by install and is not written
            // while handlers may run.
            unsafe {
                let previous = (*PREVIOUS.0.get()).assume_init_ref();
                for (i, &signal) in SIGNALS.iter().enumerate() {
                    if installed & (1 << i) != 0 {
                        libc::sigaction(signal, &previous[i], std::ptr::null_mut());
                    }
                }
            }
            SAVED_FD.store(-1, Ordering::Release);
        }
    }

    fn os_result(ret: libc::c_int) -> io::Result<()> {
        if ret == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Echo goes off *before* the prompt is printed, so input typed or pasted
    /// the moment the prompt appears is never echoed. TCSANOW (not
    /// TCSAFLUSH) keeps type-ahead: it is read as part of the answer.
    pub(super) fn read_hidden(prompt: &str) -> io::Result<String> {
        let tty = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
        let fd = tty.as_raw_fd();
        let mut original = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr fills the struct on success.
        os_result(unsafe { libc::tcgetattr(fd, original.as_mut_ptr()) })?;
        // SAFETY: initialised by the successful tcgetattr above.
        let original = unsafe { original.assume_init() };
        let mut raw = original;
        // No echo, byte at a time, and Ctrl-C arrives as a byte so the
        // terminal is restored before the process is interrupted.
        raw.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        // Handlers first, so the terminal is never raw without them; the
        // guard owns both from here on (it also covers a failed tcsetattr).
        let signals = SignalRestore::install(fd, &original);
        let mut guard = TermGuard {
            tty,
            original,
            signals,
        };
        // SAFETY: valid fd and termios.
        os_result(unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) })?;

        eprint!("{}", prompt);
        io::stderr().flush()?;
        let outcome = super::read_hidden_line(&mut guard.tty);
        drop(guard);
        eprintln!();
        match outcome? {
            super::HiddenLine::Line(line) => Ok(line),
            super::HiddenLine::Interrupted => {
                // Like Ctrl-C at any other prompt: the terminal is already
                // restored, so deliver SIGINT (the default action exits).
                // SAFETY: raise has no preconditions.
                unsafe {
                    libc::raise(libc::SIGINT);
                }
                Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"))
            }
        }
    }
}

#[cfg(any(unix, test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HiddenLine {
    Line(String),
    Interrupted,
}

/// Line editing for the raw (no echo, non-canonical) read: Enter ends the
/// line, Backspace/DEL removes a character, Ctrl-U clears, Ctrl-C
/// interrupts, Ctrl-D on an empty line (or EOF) ends input, escape sequences
/// (arrow keys) and other control bytes are ignored.
#[cfg(any(unix, test))]
pub(crate) fn read_hidden_line(input: &mut impl io::Read) -> io::Result<HiddenLine> {
    fn next(input: &mut impl io::Read) -> io::Result<Option<u8>> {
        let mut byte = [0u8; 1];
        loop {
            match input.read(&mut byte) {
                Ok(0) => return Ok(None),
                Ok(_) => return Ok(Some(byte[0])),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }
    let mut buf: Vec<u8> = Vec::new();
    // A byte read after Esc that does not start a sequence is handled as
    // ordinary input on the next turn instead of being dropped.
    let mut pending: Option<u8> = None;
    loop {
        let byte = match pending.take() {
            Some(byte) => byte,
            None => match next(input)? {
                Some(byte) => byte,
                None => break,
            },
        };
        match byte {
            b'\n' | b'\r' => break,
            0x7f | 0x08 => {
                // Drop one whole UTF-8 character.
                while let Some(b) = buf.pop() {
                    if b & 0xC0 != 0x80 {
                        break;
                    }
                }
            }
            0x15 => buf.clear(),
            0x03 => return Ok(HiddenLine::Interrupted),
            0x04 if buf.is_empty() => break,
            0x1b => match next(input)? {
                // CSI / SS3 (arrow keys etc.): skip through the final byte.
                Some(b'[' | b'O') => {
                    while let Some(b) = next(input)? {
                        if (0x40..=0x7e).contains(&b) {
                            break;
                        }
                    }
                }
                // A lone Esc: ignore it, keep what follows.
                Some(other) => pending = Some(other),
                None => break,
            },
            b if b < 0x20 => {}
            b => buf.push(b),
        }
    }
    String::from_utf8(buf)
        .map(HiddenLine::Line)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "input is not valid UTF-8"))
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::collections::VecDeque;

    /// Scripted answers; records every prompt (and whether it was hidden).
    #[derive(Default)]
    pub struct FakePrompter {
        pub tty: bool,
        pub answers: VecDeque<String>,
        pub asked: Vec<(String, bool)>,
        pub notes: Vec<String>,
        /// When set, hidden prompts fail like a terminal without hidden input.
        pub hidden_fails: bool,
    }

    impl FakePrompter {
        pub fn new(tty: bool, answers: &[&str]) -> Self {
            Self {
                tty,
                answers: answers.iter().map(|a| a.to_string()).collect(),
                ..Default::default()
            }
        }
    }

    impl Prompter for FakePrompter {
        fn interactive(&self) -> bool {
            self.tty
        }
        fn note(&mut self, message: &str) {
            self.notes.push(message.to_string());
        }
        fn ask(&mut self, prompt: &str) -> Result<String, CliError> {
            self.asked.push((prompt.to_string(), false));
            Ok(self.answers.pop_front().unwrap_or_default())
        }
        fn ask_hidden(&mut self, prompt: &str) -> io::Result<String> {
            self.asked.push((prompt.to_string(), true));
            if self.hidden_fails {
                return Err(io::Error::other("The handle is invalid."));
            }
            Ok(self.answers.pop_front().unwrap_or_default())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(bytes: &[u8]) -> HiddenLine {
        read_hidden_line(&mut io::Cursor::new(bytes.to_vec())).unwrap()
    }

    #[test]
    fn hidden_line_editing() {
        assert_eq!(line(b"secret\n"), HiddenLine::Line("secret".into()));
        assert_eq!(line(b"secret\r"), HiddenLine::Line("secret".into()));
        assert_eq!(line(b"secret"), HiddenLine::Line("secret".into()), "EOF");
        assert_eq!(line(b"secx\x7ft\n"), HiddenLine::Line("sect".into()));
        assert_eq!(line(b"s\xc3\xa9\x08x\n"), HiddenLine::Line("sx".into()));
        assert_eq!(line(b"junk\x15ok\n"), HiddenLine::Line("ok".into()));
        assert_eq!(line(b"a\x1b[Db\x1bOAc\n"), HiddenLine::Line("abc".into()));
        assert_eq!(line(b"a\tb\n"), HiddenLine::Line("ab".into()));
        assert_eq!(line(b"\x04rest"), HiddenLine::Line(String::new()));
        assert_eq!(line(b"ab\x03cd\n"), HiddenLine::Interrupted);
        // A lone Esc swallows nothing.
        assert_eq!(line(b"\x1bSECRET\n"), HiddenLine::Line("SECRET".into()));
        assert_eq!(line(b"ab\x1b\n"), HiddenLine::Line("ab".into()));
        assert_eq!(line(b"ab\x1b\x03"), HiddenLine::Interrupted);
        assert_eq!(line(b"ab\x1b\x1b[Cc\n"), HiddenLine::Line("abc".into()));
        assert_eq!(
            line(b"ab\x1b"),
            HiddenLine::Line("ab".into()),
            "EOF after Esc"
        );
        // Type-ahead after Enter is left for the next read.
        let mut input = io::Cursor::new(b"one\ntwo\n".to_vec());
        assert_eq!(
            read_hidden_line(&mut input).unwrap(),
            HiddenLine::Line("one".into())
        );
        assert_eq!(
            read_hidden_line(&mut input).unwrap(),
            HiddenLine::Line("two".into())
        );
    }

    #[test]
    fn hidden_input_failure_names_the_alternative() {
        let err = hidden_input_failed(io::Error::other("bad handle"), "use X");
        assert_eq!(err.exit_code(), 1);
        assert_eq!(
            err.to_string(),
            "Cannot read hidden input in this terminal; use X (bad handle)"
        );
        let err = hidden_input_failed(io::Error::from(io::ErrorKind::Interrupted), "use X");
        assert_eq!(err.to_string(), "Interrupted");
    }
}
