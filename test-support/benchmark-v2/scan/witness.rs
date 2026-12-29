#[test]
fn scan_capacity_at_publication() {
    use std::future::Future;
    use std::sync::mpsc::{Sender, channel};
    use std::task::{Context, Wake, Waker};
    use std::thread::{ThreadId, current};
    use std::time::Duration;
    struct FollowUp(ScheduleScanReadLane, Sender<ThreadId>);
    impl Wake for FollowUp {
        fn wake(self: Arc<Self>) {
            let sent = self.1.clone();
            drop(self.0.submit(move || {
                sent.send(current().id()).unwrap();
                Ok(())
            }));
        }
    }
    let lane = ScheduleScanReadLane::new();
    let (allow, start) = channel();
    let (sent, follow_up) = channel();
    let waker = Waker::from(Arc::new(FollowUp(lane.clone(), sent)));
    let mut first = lane.submit(move || {
        start.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(current().name(), Some("rustx-scan-read-0"));
        eprintln!("SCAN idle=primary");
        Ok(current().id())
    });
    assert!(
        std::pin::Pin::new(&mut first)
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    allow.send(()).unwrap();
    let next = follow_up.recv_timeout(Duration::from_secs(5)).unwrap();
    let initial = first.blocking_recv().unwrap().unwrap();
    assert_eq!(initial, next, "SCAN publication=backup");
    eprintln!("SCAN publication=primary");
}
