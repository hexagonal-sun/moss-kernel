use core::pin::Pin;

use alloc::boxed::Box;
use async_trait::async_trait;
use libkernel::{
    error::{FsError, KernelError, Result},
    fs::SeekFrom,
    memory::address::UA,
};

use crate::kernel::kpipe::KPipe;

use super::{dir::OpenFileDirIter, open_file::FileCtx, syscalls::iov::IoVec};

macro_rules! process_iovec {
    ($iovecs:expr, |$addr:ident, $count:ident| $call:expr) => {
        async {
            let mut total_bytes = 0;
            for vec in $iovecs {
                if vec.iov_len == 0 {
                    continue;
                }

                let $addr = vec.iov_base;
                let $count = vec.iov_len;

                let bytes = { $call }.await?;

                total_bytes += bytes;

                if bytes != vec.iov_len {
                    break;
                }
            }

            Ok::<usize, KernelError>(total_bytes)
        }
    };
}

#[async_trait]
pub trait FileOps: Send + Sync {
    /// Display name for `/proc/<pid>/fd` links to anonymous files. This is not
    /// a pathname: following the link uses the open file's inode instead.
    fn anonymous_name(&self) -> Option<&'static str> {
        None
    }

    /// Reads data from the current file position into `buf`.
    /// The file's cursor is advanced by the number of bytes read.
    async fn read(&self, ctx: &mut FileCtx, buf: UA, count: usize) -> Result<usize> {
        let total_bytes_read = self.readat(buf, count, *ctx.pos()).await?;
        *ctx.pos() += total_bytes_read as u64;
        Ok(total_bytes_read)
    }

    /// Reads up to `count` bytes at `offset` into `buf`.
    /// Doesn't use or move the file's cursor.
    async fn readat(&self, buf: UA, count: usize, offset: u64) -> Result<usize>;

    /// Writes data from `buf` to the current file position.
    /// The file's cursor is advanced by the number of bytes written.
    ///
    /// Regular files opened with `O_APPEND` write at the end of the file instead.
    async fn write(&self, ctx: &mut FileCtx, buf: UA, count: usize) -> Result<usize> {
        let total_bytes_written = self.writeat(buf, count, *ctx.pos()).await?;
        *ctx.pos() += total_bytes_written as u64;
        Ok(total_bytes_written)
    }

    /// Writes up to `count` bytes from `buf` at `offset`.
    /// Doesn't use or move the file's cursor.
    async fn writeat(&self, buf: UA, count: usize, offset: u64) -> Result<usize>;

    async fn readv(&self, ctx: &mut FileCtx, iovecs: &[IoVec]) -> Result<usize> {
        process_iovec!(iovecs, |addr, count| self.read(ctx, addr, count)).await
    }

    async fn readvat(&self, iovecs: &[IoVec], offset: u64) -> Result<usize> {
        process_iovec!(iovecs, |addr, count| self.readat(addr, count, offset)).await
    }

    async fn readdir<'a>(&'a self, _ctx: &'a mut FileCtx) -> Result<OpenFileDirIter<'a>> {
        Err(FsError::NotADirectory.into())
    }

    async fn writev(&self, ctx: &mut FileCtx, iovecs: &[IoVec]) -> Result<usize> {
        process_iovec!(iovecs, |addr, count| self.write(ctx, addr, count)).await
    }

    async fn writevat(&self, iovecs: &[IoVec], offset: u64) -> Result<usize> {
        process_iovec!(iovecs, |addr, count| self.writeat(addr, count, offset)).await
    }

    /// Puts the current task to sleep until a call to `read()` would no longer
    /// block.
    fn poll_read_ready(&self) -> Pin<Box<dyn Future<Output = Result<()>> + 'static + Send>> {
        Box::pin(async { Err(KernelError::NotSupported) })
    }

    /// Puts the current task to sleep until a call to `write()` would no longer
    /// block.
    fn poll_write_ready(&self) -> Pin<Box<dyn Future<Output = Result<()>> + 'static + Send>> {
        Box::pin(async { Err(KernelError::NotSupported) })
    }

    /// Moves the file's cursor to a new position.
    /// Returns the new position from the start of the file.
    async fn seek(&self, _ctx: &mut FileCtx, _pos: SeekFrom) -> Result<u64> {
        Err(KernelError::NotSupported)
    }

    /// Performs a device-specific control operation.
    async fn ioctl(&self, _request: usize, _argp: usize) -> Result<usize> {
        // ENOTTY is the standard error for "ioctl not supported by this file type".
        Err(KernelError::NotATty)
    }

    /// Truncate a file to a specified length
    async fn truncate(&self, _new_size: usize) -> Result<()> {
        Err(KernelError::InvalidValue)
    }

    /// Flushes any pending writes to the hardware.
    async fn flush(&self) -> Result<()> {
        Ok(())
    }

    /// Called just before the final reference to the file is going to be
    /// dropped. Allows for any cleanup in an async context.
    async fn release(&self) -> Result<()> {
        Ok(())
    }

    /// Moves up to `count` bytes from this file into `buf`, advancing the
    /// position.
    async fn splice_into(&self, _ctx: &mut FileCtx, _buf: &KPipe, _count: usize) -> Result<usize> {
        Err(KernelError::InvalidValue)
    }

    /// Moves up to `count` bytes from `buf` into this file, advancing the
    /// position.
    async fn splice_from(&self, _ctx: &mut FileCtx, _buf: &KPipe, _count: usize) -> Result<usize> {
        Err(KernelError::InvalidValue)
    }

    /// Whether this file has a position that `read`, `write` and `seek` share.
    ///
    /// Returning false allows for ops to proceed in parallel for non-cursor files
    /// such as pipes and sockets.
    fn has_cursor(&self) -> bool {
        true
    }

    fn as_socket(&self) -> Option<&dyn crate::net::SocketOps> {
        None
    }

    fn as_epoll(&self) -> Option<&dyn crate::process::epoll::EpollOps> {
        None
    }

    fn as_signalfd(&self) -> Option<&crate::process::thread_group::signal::signalfd::SignalFd> {
        None
    }

    fn as_inotify(&self) -> Option<&crate::process::inotify::Inotify> {
        None
    }
}
