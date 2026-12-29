use alloc::sync::Arc;
use libkernel::error::KernelError;
use libkernel::memory::address::TUA;

use crate::fs::open_file::{FileCtx, copy_between};
use crate::memory::uaccess::{copy_from_user, copy_to_user};
use crate::process::fd_table::Fd;
use crate::sched::syscall_ctx::ProcessCtx;

pub async fn sys_copy_file_range(
    ctx: &ProcessCtx,
    fd_in: Fd,
    off_in: TUA<i32>,
    fd_out: Fd,
    off_out: TUA<i32>,
    size: usize,
    flags: u32,
) -> libkernel::error::Result<usize> {
    if flags != 0 {
        return Err(KernelError::InvalidValue);
    }

    if size == 0 {
        return Ok(0);
    }

    let in_off: u64 = if off_in.is_null() {
        0
    } else {
        let v = copy_from_user(off_in).await? as i64;
        if v < 0 {
            return Err(KernelError::InvalidValue);
        }
        v as u64
    };

    let out_off: u64 = if off_out.is_null() {
        0
    } else {
        let v = copy_from_user(off_out).await? as i64;
        if v < 0 {
            return Err(KernelError::InvalidValue);
        }
        v as u64
    };

    let (reader, writer) = {
        let task = ctx.shared();
        let fds = task.fd_table.lock_save_irq();

        let reader = fds.get(fd_in).ok_or(KernelError::BadFd)?;
        let writer = fds.get(fd_out).ok_or(KernelError::BadFd)?;

        (reader, writer)
    };

    if Arc::ptr_eq(&reader, &writer) {
        return Err(KernelError::InvalidValue);
    }

    let (reader_ops, in_cursor) = &mut *reader.lock().await;
    let (writer_ops, out_cursor) = &mut *writer.lock().await;

    // If an offset pointer is NULL, we use (and update) the file cursor in that direction.
    let mut in_explicit = FileCtx {
        flags: in_cursor.flags,
        pos: in_off,
    };
    let mut out_explicit = FileCtx {
        flags: out_cursor.flags,
        pos: out_off,
    };
    let reader_ctx = if off_in.is_null() {
        in_cursor
    } else {
        &mut in_explicit
    };
    let writer_ctx = if off_out.is_null() {
        out_cursor
    } else {
        &mut out_explicit
    };

    let written = copy_between(
        &mut **reader_ops,
        reader_ctx,
        &mut **writer_ops,
        writer_ctx,
        size,
    )
    .await?;

    if !off_in.is_null() {
        copy_to_user(off_in, reader_ctx.pos as i32).await?;
    }
    if !off_out.is_null() {
        copy_to_user(off_out, writer_ctx.pos as i32).await?;
    }

    Ok(written)
}
