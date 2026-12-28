//! One thread waiting for data on a pipe or socket must not stop other threads
//! from using the same fd.

use crate::register_test;
use std::{
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};

/// Runs `op` while another thread is blocked reading `fd` for up to 500ms.
/// The read is unblocked after 500ms by writing to `tx_fd`
#[track_caller]
fn assert_not_blocked(fd: i32, tx_fd: i32, op: impl FnOnce()) {
    let reader = thread::spawn(move || unsafe { libc::read(fd, [0u8].as_mut_ptr().cast(), 1) });
    let writer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        unsafe { libc::write(tx_fd, b"x".as_ptr().cast(), 1) }
    });
    thread::sleep(Duration::from_millis(100));

    let start = Instant::now();
    op();
    assert!(start.elapsed() < Duration::from_millis(200));

    assert_eq!(writer.join().unwrap(), 1);
    assert_eq!(reader.join().unwrap(), 1);
}

fn pipe() -> [i32; 2] {
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    fds
}

fn test_fcntl_during_blocked_read() {
    let [rx, tx] = pipe();
    assert_not_blocked(rx, tx, || {
        assert_ne!(unsafe { libc::fcntl(rx, libc::F_GETFL) }, -1);
    });
}

register_test!(test_fcntl_during_blocked_read);

fn test_poll_during_blocked_read() {
    let [rx, tx] = pipe();
    let mut pollfd = libc::pollfd {
        fd: rx,
        events: libc::POLLIN,
        revents: 0,
    };
    assert_not_blocked(rx, tx, || {
        assert_eq!(unsafe { libc::poll(&mut pollfd, 1, 0) }, 0);
    });
}

register_test!(test_poll_during_blocked_read);

fn test_socket_write_during_blocked_read() {
    let (client, server) = unsafe {
        let mut addr: libc::sockaddr_un = std::mem::zeroed();
        addr.sun_family = libc::AF_UNIX as _;
        for (dst, src) in addr.sun_path.iter_mut().zip(b"/tmp/blocked_read") {
            *dst = *src as _;
        }
        let (addr, len) = ((&raw const addr).cast(), size_of_val(&addr) as _);

        let listener = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        assert_eq!(libc::bind(listener, addr, len), 0);
        assert_eq!(libc::listen(listener, 1), 0);
        let client = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        assert_eq!(libc::connect(client, addr, len), 0);
        (client, libc::accept(listener, null_mut(), null_mut()))
    };
    assert_not_blocked(client, server, || {
        assert_eq!(unsafe { libc::write(client, b"y".as_ptr().cast(), 1) }, 1);
    });
}

register_test!(test_socket_write_during_blocked_read);
