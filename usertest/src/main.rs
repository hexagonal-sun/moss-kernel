use colored::Colorize;
use std::{
    io::{Write, stdout},
    sync::{Arc, Barrier, Mutex},
    thread,
};

mod epoll;
#[cfg(target_arch = "aarch64")]
mod fpsimd;
mod fs;
mod futex;
mod futex2;
mod inotify;
mod pidfd;
mod sched;
mod signalfd;
mod signals;
mod socket;

pub struct Test {
    pub test_text: &'static str,
    pub test_fn: fn(),
}

inventory::collect!(Test);

#[macro_export]
macro_rules! register_test {
    ($name:ident) => {
        // Add to inventory
        inventory::submit! {
            $crate::Test {
                test_text: concat!(module_path!(), "::", stringify!($name)),
                test_fn: $name,
            }
        }
    };
    ($name:ident, $text:expr) => {
        // Add to inventory
        inventory::submit! {
            $crate::Test {
                test_text: $text,
                test_fn: $name,
            }
        }
    };
}
fn test_sync() {
    unsafe {
        libc::sync();
    }
}

register_test!(test_sync);

fn test_clock_sleep() {
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    const SLEEP_LEN: Duration = Duration::from_millis(100);

    let now = Instant::now();
    sleep(SLEEP_LEN);
    assert!(now.elapsed() >= SLEEP_LEN);
}

register_test!(test_clock_sleep);

fn test_fork() {
    unsafe {
        let pid = libc::fork();
        if pid < 0 {
            panic!("fork failed");
        } else if pid == 0 {
            // Child process
            libc::_exit(0);
        } else {
            // Parent process
            let mut status = 0;
            loop {
                let waited = libc::waitpid(pid, &mut status, 0);
                if waited == pid {
                    break;
                }
                let error = std::io::Error::last_os_error();
                if waited == -1 && error.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                panic!("waitpid({pid}) failed: {error}");
            }
        }
    }
}

register_test!(test_fork);

fn test_waitid_sibling_exits_first() {
    use std::{thread::sleep, time::Duration};

    let child_exiting_after = |ms| unsafe {
        let pid = libc::fork();
        if pid == 0 {
            sleep(Duration::from_millis(ms));
            libc::_exit(0);
        }
        pid
    };
    let slow = child_exiting_after(500);
    child_exiting_after(100);

    let ret = unsafe {
        let mut info = std::mem::zeroed();
        libc::waitid(libc::P_PID, slow as _, &mut info, libc::WEXITED)
    };
    assert_eq!(ret, 0);
}

register_test!(test_waitid_sibling_exits_first);

fn test_clone3_fallback() {
    // Until clone3 is implemented, ENOSYS tells libc to retry with clone.
    // Unsupported arguments must not reach the kernel's unknown-syscall panic.
    let result =
        unsafe { libc::syscall(libc::SYS_clone3, std::ptr::null::<libc::c_void>(), 0usize) };
    assert_eq!(result, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ENOSYS)
    );
}

register_test!(test_clone3_fallback);

#[expect(deprecated)]
fn test_vfork_exit() {
    unsafe {
        let pid = libc::vfork();
        if pid < 0 {
            panic!("vfork failed");
        } else if pid == 0 {
            libc::_exit(0);
        } else {
            let mut status = 0;
            libc::waitpid(pid, &mut status, 0);
            assert!(libc::WIFEXITED(status));
            assert_eq!(libc::WEXITSTATUS(status), 0);
        }
    }
}

register_test!(test_vfork_exit);

#[expect(deprecated)]
fn test_vfork_exec() {
    static TRUE_PATH: &[u8] = b"/bin/true\0";

    unsafe {
        let pid = libc::vfork();
        if pid < 0 {
            panic!("vfork failed");
        } else if pid == 0 {
            let argv = [TRUE_PATH.as_ptr().cast::<libc::c_char>(), core::ptr::null()];
            let envp = [core::ptr::null()];

            libc::execve(
                TRUE_PATH.as_ptr().cast::<libc::c_char>(),
                argv.as_ptr(),
                envp.as_ptr(),
            );
            libc::_exit(127);
        } else {
            let mut status = 0;
            libc::waitpid(pid, &mut status, 0);
            assert!(libc::WIFEXITED(status));
            assert_eq!(libc::WEXITSTATUS(status), 0);
        }
    }
}

register_test!(test_vfork_exec);

fn test_rust_thread() {
    let handle = thread::spawn(|| 24);

    assert_eq!(handle.join().unwrap(), 24);
}

register_test!(test_rust_thread);

fn test_rust_mutex() {
    const THREADS: usize = 32;
    const ITERS: usize = 1_000;

    let mtx = Arc::new(Mutex::new(0usize));
    let barrier = Arc::new(Barrier::new(THREADS));

    let mut handles = Vec::with_capacity(THREADS);

    for _ in 0..THREADS {
        let mtx = Arc::clone(&mtx);
        let barrier = Arc::clone(&barrier);

        handles.push(thread::spawn(move || {
            barrier.wait();

            for _ in 0..ITERS {
                let mut guard = mtx.lock().unwrap();
                *guard += 1;
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }

    let final_val = *mtx.lock().unwrap();

    assert_eq!(final_val, THREADS * ITERS);
}

register_test!(test_rust_mutex);

fn test_parking_lot_mutex_timeout() {
    use parking_lot::Mutex;
    use std::time::Duration;
    let mtx = Arc::new(Mutex::new(()));
    let mtx_clone = Arc::clone(&mtx);
    let guard = mtx.lock();
    // Now try to acquire the lock with a timeout in another thread
    let handle = thread::spawn(move || {
        let timeout = Duration::from_millis(100);
        let result = mtx_clone.try_lock_for(timeout);
        assert!(result.is_none(), "Expected to not acquire the lock");
    });
    handle.join().unwrap();
    drop(guard);
}

register_test!(test_parking_lot_mutex_timeout);

fn test_thread_with_name() {
    let handle = thread::Builder::new()
        .name("test_thread".to_string())
        .spawn(|| {
            let current_thread = thread::current();
            assert_eq!(current_thread.name(), Some("test_thread"));
        })
        .unwrap();
    handle.join().unwrap();
}

register_test!(test_thread_with_name);

fn test_mincore() {
    use std::ptr;

    unsafe {
        let page_size = libc::sysconf(libc::_SC_PAGESIZE) as usize;
        assert!(page_size > 0);

        // Map exactly one page, read-write, anonymous private
        let addr = libc::mmap(
            ptr::null_mut(),
            page_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        );
        if addr == libc::MAP_FAILED {
            panic!("mmap failed: {}", std::io::Error::last_os_error());
        }

        // Touch the page to fault it in. Use a volatile write so the
        // compiler can't elide the store.
        ptr::write_volatile(addr as *mut u8, 42);

        let mut vec_byte: u8 = 0;
        let ret = libc::mincore(addr as *mut _, page_size, &mut vec_byte as *mut u8);
        if ret != 0 {
            let err = std::io::Error::last_os_error();
            panic!("mincore failed: {}", err);
        }
        // LSB set indicates resident
        assert!(
            vec_byte & 0x1 == 0x1,
            "Expected page to be resident, vec={:02x}",
            vec_byte
        );

        // Cleanup
        let rc = libc::munmap(addr, page_size);
        assert_eq!(rc, 0, "munmap failed: {}", std::io::Error::last_os_error());
    }
}

register_test!(test_mincore);

fn test_mremap() {
    use std::ptr;

    unsafe {
        let page_size = libc::sysconf(libc::_SC_PAGESIZE) as usize;
        assert!(page_size > 0);

        let addr = libc::mmap(
            ptr::null_mut(),
            2 * page_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        );
        if addr == libc::MAP_FAILED {
            panic!("mmap failed: {}", std::io::Error::last_os_error());
        }

        let base = addr as *mut u8;
        ptr::write(base, 0x2a);
        ptr::write(base.add(page_size), 0x5a);

        let grown = libc::mremap(addr, 2 * page_size, 4 * page_size, libc::MREMAP_MAYMOVE);
        if grown == libc::MAP_FAILED {
            panic!("mremap grow failed: {}", std::io::Error::last_os_error());
        }

        let grown = grown as *mut u8;
        assert_eq!(ptr::read(grown), 0x2a);
        assert_eq!(ptr::read(grown.add(page_size)), 0x5a);
        ptr::write(grown.add(3 * page_size), 0x7b);
        assert_eq!(ptr::read(grown.add(3 * page_size)), 0x7b);

        let shrunk = libc::mremap(grown.cast(), 4 * page_size, page_size, 0);
        if shrunk == libc::MAP_FAILED {
            panic!("mremap shrink failed: {}", std::io::Error::last_os_error());
        }

        let shrunk = shrunk as *mut u8;
        assert_eq!(ptr::read(shrunk), 0x2a);

        let rc = libc::munmap(shrunk.cast(), page_size);
        assert_eq!(rc, 0, "munmap failed: {}", std::io::Error::last_os_error());
    }
}

register_test!(test_mremap);

fn test_itimer() {
    use libc::{ITIMER_REAL, itimerval};
    use std::mem::MaybeUninit;

    unsafe {
        // Set signal handler for SIGALRM to avoid process termination when the timer expires
        // We'll flip a bit in a static variable when the signal handler is called, and check that bit at the end of the test to verify the timer actually expired.
        static TIMER_EXPIRED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        extern "C" fn sigalrm_handler(_signum: libc::c_int) {
            TIMER_EXPIRED.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = sigalrm_handler as *const () as usize;
        sa.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut sa.sa_mask);
        if libc::sigaction(libc::SIGALRM, &sa, std::ptr::null_mut()) != 0 {
            panic!("sigaction failed: {}", std::io::Error::last_os_error());
        }

        let mut old_timer = MaybeUninit::<itimerval>::uninit();
        let new_timer = itimerval {
            it_interval: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            it_value: libc::timeval {
                tv_sec: 1,
                tv_usec: 0,
            },
        };
        let ret = libc::setitimer(
            ITIMER_REAL,
            &new_timer as *const itimerval,
            old_timer.as_mut_ptr(),
        );
        if ret != 0 {
            panic!("setitimer failed: {}", std::io::Error::last_os_error());
        }
        let old_timer = old_timer.assume_init();
        assert_eq!(old_timer.it_value.tv_sec, 0);
        assert_eq!(old_timer.it_value.tv_usec, 0);
        // Wait for 2 seconds to ensure the timer has time to expire
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert!(
            TIMER_EXPIRED.load(std::sync::atomic::Ordering::SeqCst),
            "Expected timer to have expired and signal handler to have been called"
        );
    }
}

register_test!(test_itimer);

fn run_test(test_fn: fn()) -> Result<(), i32> {
    // Fork a new process to run the test
    unsafe {
        let pid = libc::fork();
        if pid < 0 {
            panic!("fork failed");
        } else if pid == 0 {
            // Child process
            let result = std::panic::catch_unwind(|| {
                test_fn();
            });
            let exit_code = if let Err(e) = result {
                // Get the panic info
                eprintln!("Test panicked: {:?}", e);
                let error = std::io::Error::last_os_error();
                eprintln!("Last OS error: {}", error);
                1
            } else {
                0
            };
            libc::_exit(exit_code);
        } else {
            // Parent process
            let mut status = 0;
            loop {
                let waited = libc::waitpid(pid, &mut status, 0);
                if waited == pid {
                    break;
                }
                let error = std::io::Error::last_os_error();
                if waited == -1 && error.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                panic!("waitpid({pid}) failed: {error}");
            }
            if !libc::WIFEXITED(status) || libc::WEXITSTATUS(status) != 0 {
                Err(status)
            } else {
                Ok(())
            }
        }
    }
}

fn main() {
    println!("Running userspace tests ...");
    // Get all args
    let args: Vec<String> = std::env::args().collect();
    let filter = args.get(1).map(|s| s.as_str());
    let start = std::time::Instant::now();
    let mut failures = 0;
    let mut executed = 0;
    for test in inventory::iter::<Test> {
        if let Some(filter) = filter
            && !test.test_text.contains(filter)
        {
            continue;
        }
        print!("{} ...", test.test_text);
        executed += 1;
        let _ = stdout().flush();
        match run_test(test.test_fn) {
            Ok(()) => println!("{}", " OK".green()),
            Err(status) => {
                println!(" {}", "FAILED".red());
                if libc::WIFSIGNALED(status) {
                    eprintln!(
                        "Test '{}' terminated by signal {} (wait status {status})",
                        test.test_text,
                        libc::WTERMSIG(status)
                    );
                } else if libc::WIFEXITED(status) {
                    eprintln!(
                        "Test '{}' failed with exit code {}",
                        test.test_text,
                        libc::WEXITSTATUS(status)
                    );
                } else {
                    eprintln!("Test '{}' failed with wait status {status}", test.test_text);
                }
                failures += 1;
            }
        }
    }
    let end = std::time::Instant::now();
    if executed == 0 {
        eprintln!("No tests matched filter {filter:?}");
        std::process::exit(1);
    }
    if failures > 0 {
        eprintln!(
            "{failures} tests failed in {} ms",
            (end - start).as_millis()
        );
        std::process::exit(1);
    }
    println!("All tests passed in {} ms", (end - start).as_millis());
}
