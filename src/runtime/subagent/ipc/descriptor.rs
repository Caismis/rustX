//! Private Unix descriptor transfers for the execution and Job relays.
use nix::sys::socket::{ControlMessage, ControlMessageOwned, MsgFlags, recvmsg, sendmsg};
use std::io::{self, IoSlice, IoSliceMut};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use tokio::io::Interest;

const TRANSFER: u8 = 1;

pub(crate) async fn send<const N: usize>(
    stream: &tokio::net::UnixStream,
    peers: [&UnixStream; N],
) -> io::Result<()> {
    let fds = peers.map(AsRawFd::as_raw_fd);
    tokio::time::timeout(
        rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT,
        stream.async_io(Interest::WRITABLE, || {
            let bytes = [TRANSFER];
            let iov = [IoSlice::new(&bytes)];
            let ancillary = [ControlMessage::ScmRights(&fds)];
            let size = sendmsg::<()>(
                stream.as_raw_fd(),
                &iov,
                &ancillary,
                MsgFlags::MSG_DONTWAIT,
                None,
            )?;
            if size != bytes.len() {
                return Err(io::ErrorKind::WriteZero.into());
            }
            Ok(())
        }),
    )
    .await
    .map_err(|_| io::ErrorKind::TimedOut)?
}

pub(crate) async fn receive<const N: usize>(
    stream: &tokio::net::UnixStream,
) -> io::Result<[UnixStream; N]> {
    tokio::time::timeout(
        rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT,
        accept(stream),
    )
    .await
    .map_err(|_| io::ErrorKind::TimedOut)?
}

pub(crate) async fn accept<const N: usize>(
    stream: &tokio::net::UnixStream,
) -> io::Result<[UnixStream; N]> {
    stream
        .async_io(Interest::READABLE, || {
            let mut bytes = [0u8];
            let mut iov = [IoSliceMut::new(&mut bytes)];
            let mut ancillary = nix::cmsg_space!([RawFd; 256]);
            let flags = MsgFlags::MSG_DONTWAIT;
            #[cfg(target_os = "linux")]
            let flags = flags | MsgFlags::MSG_CMSG_CLOEXEC;
            let message = recvmsg::<()>(stream.as_raw_fd(), &mut iov, Some(&mut ancillary), flags)?;
            let mut fds = Vec::new();
            let valid = message.bytes == 1
                && !message
                    .flags
                    .intersects(MsgFlags::MSG_CTRUNC | MsgFlags::MSG_TRUNC);
            for control in message.cmsgs()? {
                if let ControlMessageOwned::ScmRights(received) = control {
                    fds.extend(received.into_iter().map(take));
                }
            }
            if !valid || bytes != [TRANSFER] || fds.len() != N {
                return Err(io::ErrorKind::InvalidData.into());
            }
            for fd in &fds {
                use nix::fcntl::{FcntlArg, FdFlag, fcntl};
                fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
                nix::sys::socket::getpeername::<nix::sys::socket::UnixAddr>(fd.as_raw_fd())?;
            }
            let fds: [OwnedFd; N] = fds.try_into().map_err(|_| io::ErrorKind::InvalidData)?;
            Ok(fds.map(UnixStream::from))
        })
        .await
}

#[allow(unsafe_code)]
fn take(fd: RawFd) -> OwnedFd {
    // SAFETY: recvmsg(SCM_RIGHTS) returned a newly allocated, uniquely owned
    // descriptor. Adopt every received fd, including on a malformed transfer.
    unsafe { OwnedFd::from_raw_fd(fd) }
}
