use super::fops::FileOps;
use crate::{
    process::fd_table::select::PollFlags,
    sync::{AsyncMutexGuard, Mutex},
};
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::{
    future,
    pin::Pin,
    sync::atomic::{AtomicU32, Ordering},
    task::Poll,
};
use libkernel::{
    error::Result,
    fs::{Inode, OpenFlags, path::Path, pathbuf::PathBuf},
};

pub struct FileCtx<'a> {
    /// Snapshot of the flags when `Self` was created
    flags: OpenFlags,
    cursor: Pos<'a>,
}

enum Pos<'a> {
    /// The file's own cursor. Changes persist.
    Cursor(AsyncMutexGuard<'a, u64>),
    /// An unpersisted position only relevant to this context
    Temp(u64),
}

impl<'a> FileCtx<'a> {
    fn new_with_cursor(file: &'a OpenFile, cursor: AsyncMutexGuard<'a, u64>) -> Self {
        Self {
            flags: file.flags(),
            cursor: Pos::Cursor(cursor),
        }
    }

    pub fn new_with_temp_offset(file: &'a OpenFile, offset: u64) -> Self {
        Self {
            flags: file.flags(),
            cursor: Pos::Temp(offset),
        }
    }

    pub fn pos(&mut self) -> &mut u64 {
        match &mut self.cursor {
            Pos::Cursor(guard) => &mut *guard,
            Pos::Temp(v) => v,
        }
    }

    // NOTE: return a reference to prevent dumb bugs like `flags().insert(...)` that modify the copy
    pub fn flags(&self) -> &OpenFlags {
        &self.flags
    }
}

pub struct OpenFile {
    inode: Option<Arc<dyn Inode>>,
    path: Option<PathBuf>,
    ops: Box<dyn FileOps>,
    flags: AtomicU32,
    pos: Mutex<u64>,
}

impl OpenFile {
    pub fn new(ops: Box<dyn FileOps>, flags: OpenFlags) -> Self {
        Self {
            ops,
            inode: None,
            path: None,
            flags: AtomicU32::new(flags.bits()),
            pos: Mutex::new(0),
        }
    }

    pub fn update(&mut self, inode: Arc<dyn Inode>, path: PathBuf) {
        self.inode = Some(inode);
        self.path = Some(path);
    }

    /// Attaches an inode for a kernel-created file with no pathname.
    pub fn set_inode(&mut self, inode: Arc<dyn Inode>) {
        self.inode = Some(inode);
    }

    pub fn inode(&self) -> Option<Arc<dyn Inode>> {
        self.inode.clone()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Loads the atomic flags from the open file
    pub fn flags(&self) -> OpenFlags {
        OpenFlags::from_bits_retain(self.flags.load(Ordering::Acquire))
    }

    pub fn set_status_flags(&self, flags: OpenFlags) {
        // F_SETFL changes supported mutable status bits only. In particular,
        // retain the access mode and PIDFD_THREAD (O_EXCL); O_LARGEFILE added
        // by musl is an immutable open flag, not an invalid status request.
        let mutable = OpenFlags::O_APPEND | OpenFlags::O_NONBLOCK;
        self.flags
            .update(Ordering::Release, Ordering::Acquire, |old| {
                let old = OpenFlags::from_bits_retain(old);
                ((old & !mutable) | (flags & mutable)).bits()
            });
    }

    pub fn ops(&self) -> &dyn FileOps {
        self.ops.as_ref()
    }

    /// Locks the cursor if `Self::has_cursor` returns true
    pub async fn lock(&self) -> FileCtx<'_> {
        if self.ops.has_cursor() {
            let guard = self.pos.lock().await;
            FileCtx::new_with_cursor(self, guard)
        } else {
            FileCtx::new_with_temp_offset(self, 0)
        }
    }

    pub async fn poll(
        &self,
        flags: PollFlags,
    ) -> impl Future<Output = Result<PollFlags>> + Send + use<> {
        let mut futs = Vec::new();

        {
            let ops = self.ops();

            if flags.contains(PollFlags::POLLIN) {
                let read_fut = ops.poll_read_ready();

                futs.push(
                    Box::pin(async move { read_fut.await.map(|_| PollFlags::POLLIN) })
                        as Pin<Box<dyn Future<Output = _> + Send>>,
                );
            }

            if flags.contains(PollFlags::POLLOUT) {
                let write_fut = ops.poll_write_ready();

                futs.push(Box::pin(async move {
                    write_fut.await.map(|_| PollFlags::POLLOUT)
                }));
            }
        }

        future::poll_fn(move |cx| {
            let mut flags = PollFlags::empty();

            // If no events were requested, return immediately.
            if futs.is_empty() {
                return Poll::Ready(Ok(PollFlags::empty()));
            }

            for fut in futs.iter_mut() {
                match fut.as_mut().poll(cx) {
                    Poll::Ready(Ok(flag)) => flags.insert(flag),
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Pending => continue,
                }
            }

            if flags.is_empty() {
                Poll::Pending
            } else {
                Poll::Ready(Ok(flags))
            }
        })
    }
}
