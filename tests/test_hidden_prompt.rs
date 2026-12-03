//! The hidden prompt switches the terminal to raw mode; a signal that ends the
//! process during the read must not leave it that way. Runs the real binary
//! on a pseudo-terminal: `setup`, choice 1 (personal token), then signals it
//! while it waits at the hidden token prompt. No network, no browser.
#![cfg(unix)]

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn termios(fd: i32) -> libc::termios {
    let mut t = std::mem::MaybeUninit::<libc::termios>::uninit();
    assert_eq!(unsafe { libc::tcgetattr(fd, t.as_mut_ptr()) }, 0);
    unsafe { t.assume_init() }
}

fn echo_on(fd: i32) -> bool {
    let t = termios(fd);
    t.c_lflag & libc::ECHO != 0 && t.c_lflag & libc::ICANON != 0
}

fn open_pty() -> (OwnedFd, OwnedFd) {
    let (mut master, mut slave) = (-1, -1);
    let ret = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(ret, 0, "openpty: {}", std::io::Error::last_os_error());
    unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) }
}

fn signal_during_hidden_read(signal: libc::c_int) {
    let dir = TempDir::new().unwrap();
    let (master, slave) = open_pty();
    assert!(echo_on(slave.as_raw_fd()), "a fresh pty starts cooked");

    let stdio = |fd: &OwnedFd| Stdio::from(fd.try_clone().unwrap());
    let mut command = Command::new(env!("CARGO_BIN_EXE_clickup-cli"));
    command
        .arg("setup")
        .current_dir(dir.path())
        .env("CLICKUP_CONFIG", dir.path().join("config.toml"))
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env_remove("CLICKUP_TOKEN")
        .env_remove("CLICKUP_OAUTH_TOKEN")
        .env_remove("CLICKUP_WORKSPACE")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY")
        .stdin(stdio(&slave))
        .stdout(stdio(&slave))
        .stderr(stdio(&slave));
    // New session with the pty as controlling terminal, so /dev/tty is it.
    // SAFETY: setsid and ioctl are async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();

    // Answer the method question (choice 1: personal token).
    let answer = b"1\n";
    assert_eq!(
        unsafe { libc::write(master.as_raw_fd(), answer.as_ptr().cast(), answer.len()) },
        answer.len() as isize
    );
    // Drain the child's output so it never blocks on a full pty buffer, and
    // wait until it is at the hidden prompt (echo off).
    unsafe {
        let flags = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut output = Vec::new();
    loop {
        let mut buf = [0u8; 512];
        let n = unsafe { libc::read(master.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            output.extend_from_slice(&buf[..n as usize]);
        }
        if String::from_utf8_lossy(&output).contains("API Token") && !echo_on(slave.as_raw_fd()) {
            break;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "child exited early ({status}): {}",
                String::from_utf8_lossy(&output)
            );
        }
        assert!(
            Instant::now() < deadline,
            "never reached the hidden prompt: {}",
            String::from_utf8_lossy(&output)
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
    let status = child.wait().unwrap();
    assert_eq!(status.signal(), Some(signal), "ended by the signal");
    // The slave side is revoked once the session leader exits (macOS), but
    // the master reports the same line settings.
    assert!(
        echo_on(master.as_raw_fd()),
        "terminal left raw after signal {signal}"
    );
}

#[test]
fn sigterm_during_hidden_read_restores_the_terminal() {
    signal_during_hidden_read(libc::SIGTERM);
}

#[test]
fn sighup_during_hidden_read_restores_the_terminal() {
    signal_during_hidden_read(libc::SIGHUP);
}

#[test]
fn sigint_during_hidden_read_restores_the_terminal() {
    signal_during_hidden_read(libc::SIGINT);
}
