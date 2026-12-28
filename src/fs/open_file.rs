use super::fops::FileOps;
use crate::{
    kernel::kpipe::KPipe,
    process::fd_table::select::PollFlags,
    sync::{AsyncMutexGuard, Mutex},
};
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::{
    cmp::min,
    future,
    pin::Pin,
    sync::atomic::{AtomicU32, Ordering},
    task::Poll,
};
use libkernel::{
    error::{KernelError, Result},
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
    /// A position private to this context. Changes don't affect the file.
    /// Files without a cursor use `Offset(0)`.
    Offset(u64),
}

impl FileCtx<'_> {
    pub fn pos(&mut self) -> &mut u64 {
        match &mut self.cursor {
            Pos::Cursor(guard) => &mut *guard,
            Pos::Offset(v) => v,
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

    /// Continues from the file's current position, as `read` and `write` do.
    ///
    /// If the file has a cursor, the internal lock on it will be acquired.
    /// Files lacking a cursor (such as pipes) are lock-free (to obtain a context)
    /// so [`FileCtx::pos`] will return a placeholder
    pub async fn ctx(&self) -> FileCtx<'_> {
        let cursor = if self.ops.has_cursor() {
            Pos::Cursor(self.pos.lock().await)
        } else {
            Pos::Offset(0)
        };
        FileCtx {
            flags: self.flags(),
            cursor,
        }
    }

    /// Creates a context with the given offset.
    /// The file's own cursor is not locked or changed.
    ///
    /// Fails with `ESPIPE` if the file isn't seekable,
    /// such as a pipe, socket or tty.
    pub fn at_offset(&self, offset: u64) -> Result<FileCtx<'_>> {
        if !self.ops.has_cursor() {
            return Err(KernelError::SeekPipe);
        }
        Ok(FileCtx {
            flags: self.flags(),
            cursor: Pos::Offset(offset),
        })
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

/// Copies up to `count` bytes from `reader` to `writer`,
/// advancing both contexts by the number of bytes written.
pub async fn copy_between(
    reader: &OpenFile,
    reader_ctx: &mut FileCtx<'_>,
    writer: &OpenFile,
    writer_ctx: &mut FileCtx<'_>,
    count: usize,
) -> Result<usize> {
    let kpipe = KPipe::new()?;
    let start = *reader_ctx.pos();
    let mut total_written = 0;
    let mut error = None;

    'copy: while total_written < count {
        let chunk_sz = min(kpipe.capacity().get(), count - total_written);

        let mut to_write = match reader.ops().splice_into(reader_ctx, &kpipe, chunk_sz).await {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) => {
                error = Some(e);
                break;
            }
        };

        while to_write > 0 {
            match writer.ops().splice_from(writer_ctx, &kpipe, to_write).await {
                Ok(written) => {
                    to_write -= written;
                    total_written += written;
                }
                Err(e) => {
                    error = Some(e);
                    break 'copy;
                }
            }
        }
    }

    // A failed write can leave the reader past bytes that never reached the
    // output, so move it back to match what was written.
    *reader_ctx.pos() = start + total_written as u64;

    // Only fail if no bytes were transferred
    match error {
        Some(e) if total_written == 0 => Err(e),
        _ => Ok(total_written),
    }
}
