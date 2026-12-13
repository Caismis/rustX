use std::cell::Cell;
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::Instant;

use rustx_code_mode_protocol::{EncodedMessage, HostMessage, read_host};

pub(crate) struct Input {
    receive: Receiver<io::Result<Option<HostMessage>>>,
    pub(crate) cancelled: Arc<AtomicBool>,
}

impl Input {
    pub(crate) fn spawn() -> io::Result<Self> {
        let (send, receive) = mpsc::sync_channel(0);
        let cancelled = Arc::new(AtomicBool::new(false));
        let signal = cancelled.clone();
        thread::Builder::new()
            .name("code-mode-input".into())
            .spawn(move || {
                let mut stdin = io::stdin().lock();
                loop {
                    let frame = read_host(&mut stdin);
                    let more = match frame {
                        Ok(Some(HostMessage::Cancel {})) => {
                            signal.store(true, Ordering::Relaxed);
                            false
                        }
                        Ok(Some(_)) => true,
                        Ok(None) | Err(_) => false,
                    };
                    if send.send(frame).is_err() || !more {
                        break;
                    }
                }
            })?;
        Ok(Self { receive, cancelled })
    }

    pub(crate) fn start(&self) -> io::Result<Option<HostMessage>> {
        self.receive.recv().unwrap_or_else(|_| Ok(None))
    }

    pub(crate) fn next(&self, deadline: Option<Instant>) -> io::Result<Option<HostMessage>> {
        let Some(deadline) = deadline else {
            return self.start();
        };
        match self
            .receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(frame) => frame,
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(io::ErrorKind::TimedOut.into()),
        }
    }
}

struct WriteFrame(EncodedMessage, mpsc::Sender<io::Result<()>>);

pub(crate) struct Output {
    send: SyncSender<WriteFrame>,
    failed: Cell<bool>,
}

impl Output {
    pub(crate) fn spawn() -> io::Result<Self> {
        let (send, receive) = mpsc::sync_channel::<WriteFrame>(1);
        thread::Builder::new()
            .name("code-mode-output".into())
            .spawn(move || {
                let mut stdout = io::stdout().lock();
                while let Ok(WriteFrame(frame, done)) = receive.recv() {
                    let result = frame.write_to(&mut stdout).and_then(|()| stdout.flush());
                    let failed = result.is_err();
                    if done.send(result).is_err() || failed {
                        break;
                    }
                }
            })?;
        Ok(Self {
            send,
            failed: Cell::new(false),
        })
    }

    pub(crate) fn write(&self, frame: EncodedMessage, deadline: Option<Instant>) -> io::Result<()> {
        if self.failed.get() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if deadline.is_some_and(|at| Instant::now() >= at) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let (done, written) = mpsc::channel();
        self.send
            .try_send(WriteFrame(frame, done))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        let result = if let Some(at) = deadline {
            match written.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(result) => result,
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::ErrorKind::BrokenPipe.into()),
                Err(mpsc::RecvTimeoutError::Timeout) => Err(io::ErrorKind::TimedOut.into()),
            }
        } else {
            written
                .recv()
                .unwrap_or_else(|_| Err(io::ErrorKind::BrokenPipe.into()))
        };
        // A failed write may have started a frame. Never reuse that stream.
        self.failed.set(result.is_err());
        result
    }
}
