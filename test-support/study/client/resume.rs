    #[test]
    fn witness_718() {
        use rustx_execution_protocol::machine::{ContextId, MachineRequest};
        let (_dir, workspace) = workspace();
        let session = SessionId::generate();
        let caps = BTreeSet::from([Capability::Connection, Capability::ReadLines]);
        let (endpoint, mut first, credential) = scripted_context_with_recovery(
            &session, &workspace, caps.clone(), control_peer_loop,
        );
        let expired = endpoint.read_page_admitted(
            Path::new("expired"), 1, None, false, Instant::now() - Duration::from_secs(1),
            endpoint.data_slots.clone().try_acquire_owned().unwrap(),
            endpoint.agent_writer.clone().try_acquire_owned().unwrap(),
            || Ok(()), || panic!("expired request reached the wire"),
        ).unwrap_err();
        assert_eq!(expired.kind(), io::ErrorKind::TimedOut);
        wire_is_closed(&mut first);
        let (mut peer, _) = pair_scripted_peer(machine_owner(&endpoint), caps, control_peer_loop, credential);
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let responder = std::thread::spawn(move || {
            let resume: MachineRequest = read_record(&mut peer).unwrap();
            assert_eq!(resume, MachineRequest::ResumeContext {
                context: ContextId {
                    session: rustx_execution_protocol::SessionId::new(session.as_str()),
                    generation: Generation::new(NonZeroU64::MIN),
                },
                workspace,
            });
            write_record(&mut peer, &ClientReply::ContextOpened).unwrap();
            answer_lines(peer, Path::new("fresh"))
        });
        let result = endpoint.read_lines(Path::new("fresh"), 1, None, None)
            .expect("fresh read after expired page");
        assert_eq!(result.1.text, "fresh\n");
        drop(responder.join().unwrap());
    }
