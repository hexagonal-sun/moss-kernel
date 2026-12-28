use alloc::sync::Arc;
use libkernel::error::KernelError;
use libkernel::memory::address::TUA;

use crate::fs::open_file::copy_between;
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

    // If an offset pointer is NULL, we use (and update) the file cursor in that direction.
    let mut reader_ctx = if off_in.is_null() {
        reader.ctx().await
    } else {
        reader.at_offset(in_off)?
    };

    let mut writer_ctx = if off_out.is_null() {
        writer.ctx().await
    } else {
        writer.at_offset(out_off)?
    };

    let written = copy_between(&reader, &mut reader_ctx, &writer, &mut writer_ctx, size).await?;

    if !off_in.is_null() {
        copy_to_user(off_in, *reader_ctx.pos() as i32).await?;
    }
    if !off_out.is_null() {
        copy_to_user(off_out, *writer_ctx.pos() as i32).await?;
    }

    Ok(written)
}
