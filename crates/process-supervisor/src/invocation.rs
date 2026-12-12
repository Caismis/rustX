//! The physical invocation boundary between the root runtime and the
//! supervisor helpers.
//!
//! `ProgramInvocation` is the private launch data the runtime hands to a
//! spawned supervisor through `PROGRAM_INVOCATION_ENV`; it never comes
//! from the child environment. `companion_binary` locates the helper
//! executables (`bash-supervisor`, `interactive-supervisor`,
//! `workflow-renderer`) beside the running binary — the executable-sibling
//! contract the runtime and its tests stage against.

use std::path::PathBuf;

/// Private supervisor launch data. It never comes from the child environment.
/// The ordinary Bash path leaves this absent; standalone callers supply argv
/// without shell parsing and retain the same process-tree settlement owner.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ProgramInvocation {
    /// Direct executable and arguments. Shell invocations carry no argv.
    pub argv: Option<Vec<String>>,
    pub stdin_socket: Option<PathBuf>,
    pub terminal: Option<PathBuf>,
    /// Executable metadata verified by the Client before granting a hook START.
    pub hook_executable: Option<HookExecutableIdentity>,
    pub cwd_identity: (u64, u64),
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct HookExecutableIdentity {
    pub device: u64,
    pub inode: u64,
    pub changed_seconds: i64,
    pub changed_nanos: i64,
}

/// The environment variable carrying the serialized [`ProgramInvocation`].
pub const PROGRAM_INVOCATION_ENV: &str = "RUSTX_SUPERVISOR_PROGRAM";

/// The runner queues a single descriptor on its anonymous control socket
/// before spawning the supervisor. The inner supervisor takes it before READY,
/// so it cannot consume a byte from the subsequent START/TERMINATE stream.
#[cfg(unix)]
pub(crate) mod private_stdin {
    use std::io::{self, IoSlice, IoSliceMut};
    use std::mem::MaybeUninit;
    use std::os::fd::{AsFd, OwnedFd};

    use rustix::net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
    };

    pub(crate) const ENV: &str = "RUSTX_SUPERVISOR_STDIN_FD";

    pub(crate) fn send(channel: impl AsFd, input: OwnedFd) -> io::Result<()> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let descriptors = [input.as_fd()];
        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        if !ancillary.push(SendAncillaryMessage::ScmRights(&descriptors))
            || sendmsg(
                channel,
                &[IoSlice::new(b"I")],
                &mut ancillary,
                SendFlags::empty(),
            )? != 1
        {
            return Err(io::Error::other("cannot transfer private stdin"));
        }
        Ok(())
    }

    pub(crate) fn receive(channel: impl AsFd) -> io::Result<OwnedFd> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut space);
        let mut kind = [0];
        let received = recvmsg(
            channel,
            &mut [IoSliceMut::new(&mut kind)],
            &mut ancillary,
            RecvFlags::empty(),
        )?;
        let mut messages = ancillary.drain();
        if received.bytes == 1
            && kind == *b"I"
            && received.flags.is_empty()
            && let Some(RecvAncillaryMessage::ScmRights(mut files)) = messages.next()
            && let Some(input) = files.next()
            && files.next().is_none()
            && messages.next().is_none()
        {
            rustix::io::fcntl_setfd(&input, rustix::io::FdFlags::CLOEXEC)?;
            return Ok(input);
        }
        Err(io::Error::other("invalid private stdin descriptor"))
    }
}

/// Locates an installed companion beside the running executable.
pub fn companion_binary(name: &str) -> PathBuf {
    let executable = std::env::current_exe().expect("current executable");
    // macOS can report the launch symlink instead of the installed executable.
    #[cfg(target_os = "macos")]
    let executable = executable
        .canonicalize()
        .expect("resolve current executable");
    executable
        .parent()
        .expect("current executable directory")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Locates the `bash-supervisor` companion binary.
#[cfg(unix)]
pub fn supervisor_binary() -> PathBuf {
    companion_binary("bash-supervisor")
}

/// Locates the `interactive-supervisor` companion binary.
#[cfg(unix)]
pub fn interactive_supervisor_binary() -> PathBuf {
    companion_binary("interactive-supervisor")
}
