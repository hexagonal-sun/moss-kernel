use crate::{
    fs::open_file::copy_between,
    memory::uaccess::{copy_from_user, copy_to_user},
    process::fd_table::Fd,
    sched::syscall_ctx::ProcessCtx,
};
use alloc::sync::Arc;
use libkernel::{
    error::{KernelError, Result},
    memory::address::TUA,
};

pub async fn sys_sendfile(
    ctx: &ProcessCtx,
    out_fd: Fd,
    in_fd: Fd,
    offset: TUA<u64>,
    count: usize,
) -> Result<usize> {
    let (reader, writer) = {
        let task = ctx.shared();
        let fds = task.fd_table.lock_save_irq();

        let reader = fds.get(in_fd).ok_or(KernelError::BadFd)?;
        let writer = fds.get(out_fd).ok_or(KernelError::BadFd)?;

        (reader, writer)
    };

    if Arc::ptr_eq(&reader, &writer) {
        return Err(KernelError::InvalidValue);
    }

    // If the offset pointer is NULL, we use (and update) the file cursor.
    let mut reader_ctx = if offset.is_null() {
        reader.ctx().await
    } else {
        reader.at_offset(copy_from_user(offset).await?)?
    };
    let mut writer_ctx = writer.ctx().await;

    let written = copy_between(&reader, &mut reader_ctx, &writer, &mut writer_ctx, count).await?;

    if !offset.is_null() {
        copy_to_user(offset, *reader_ctx.pos()).await?;
    }

    Ok(written)
}
