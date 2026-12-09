//! E1 v12 control. Use the real authenticated UDS rig and the same metadata
//! and revision-checked directory calls the picker makes on each probe.

use super::{Binding, Child, Path, PathBuf, fs, private_dir, reservation};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use rustx_execution_server::{ChannelAccept, LocalConnection};
use serde::Serialize;
use std::os::fd::AsFd;
use std::os::unix::net::UnixListener;
use std::time::Instant;

#[derive(Serialize)]
struct Layer {
    ready_ns: u128,
    settled_ns: u128,
    rss_kib: u64,
    peak_kib: u64,
}

fn admit(listener: &UnixListener, binding: &Binding) -> LocalConnection {
    for _ in 0..2 {
        let mut ready = [PollFd::new(listener.as_fd(), PollFlags::POLLIN)];
        assert_eq!(poll(&mut ready, PollTimeout::from(5000_u16)).unwrap(), 1);
        match binding.accept_local(listener.accept().unwrap().0).unwrap() {
            ChannelAccept::Pending => (),
            ChannelAccept::Live(connection) => return connection,
            ChannelAccept::Rejected(reason) => panic!("admission refused: {reason}"),
        }
    }
    panic!("expected a paired Client");
}

fn probe(connection: &mut LocalConnection, path: &Path) {
    let stamp = connection.entry_metadata(path).unwrap();
    let page = connection
        .directory_page(path, 0, 128, Some(&stamp.stamp.revision))
        .unwrap();
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].name, "level");
    assert!(page.next_offset.is_none());
}

fn memory(child: &Child, name: &str) -> u64 {
    fs::read_to_string(format!("/proc/{}/status", child.id()))
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn run(root: &Path, paths: &[PathBuf], reuse: bool) -> Vec<Layer> {
    let (private, private_path) = private_dir();
    let socket = private_path.join("client.sock");
    let bootstrap = private_path.join("bootstrap");
    let mut measurements = Vec::new();
    for batch in paths.chunks(if reuse { paths.len() } else { 1 }) {
        let begin = Instant::now();
        let (binding, listener, _) =
            Binding::reserve_local(reservation(root), &socket, &bootstrap).unwrap();
        let mut child = super::client(&bootstrap, root).spawn().unwrap();
        let mut connection = admit(&listener, &binding);
        for (i, path) in batch.iter().enumerate() {
            let begin = if i == 0 { begin } else { Instant::now() };
            probe(&mut connection, path);
            let ready_ns = begin.elapsed().as_nanos();
            let rss_kib = memory(&child, "VmRSS:");
            let peak_kib = memory(&child, "VmHWM:");
            measurements.push(Layer {
                ready_ns,
                settled_ns: ready_ns,
                rss_kib,
                peak_kib,
            });
        }
        let settle_started = Instant::now();
        connection.control().unwrap().request_revoke().unwrap();
        assert!(child.wait().unwrap().success());
        measurements.last_mut().unwrap().settled_ns += settle_started.elapsed().as_nanos();
        drop(connection);
        drop(listener);
        drop(binding);
        // The same private directory is reused, with new binding credentials.
        for path in [&bootstrap, &socket] {
            if path.exists() {
                fs::remove_file(path).unwrap();
            }
        }
    }
    drop(private);
    measurements
}

#[test]
#[ignore = "manual real-binary E1 baseline; starts hundreds of processes"]
fn machine_picker_v12_baseline() {
    let (_temp, root) = private_dir();
    let mut relative = PathBuf::new();
    let paths: Vec<_> = (0..20)
        .map(|_| {
            let path = relative.clone();
            relative.push("level");
            fs::create_dir(root.join(&relative)).unwrap();
            path
        })
        .collect();
    let mut reused = Vec::new();
    let mut fresh = Vec::new();
    for _ in 0..12 {
        reused.push(run(&root, &paths, true));
        fresh.push(run(&root, &paths, false));
    }
    let data = serde_json::json!({"v12_reuse": reused, "v12_fresh": fresh});
    let output = std::env::var_os("RUSTX_MACHINE_BASELINE_OUT").expect("set baseline output path");
    fs::write(output, serde_json::to_vec(&data).unwrap()).unwrap();
}
