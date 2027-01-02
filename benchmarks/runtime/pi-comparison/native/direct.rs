macro_rules! meter_entry {
    ($store:ident, $tools:ident, $input:ident, $req:ident, $($arg:expr),+) => {{
        let mailbox = $tools.mailbox();
        let publication = mailbox.pending_publication();
        let draft = rustx_session::inbox::InboundDraft {
            message_id: Some($input.id),
            source: $input.source,
            kind: $input.kind,
            content: $input.content,
            timestamp: $input.timestamp.unwrap(),
            correlation: None,
        };
        let rustx_session::inbox::Submitted::Started(_, mut start) = $store
            .accept_and_start_attempt(draft, false)
            .unwrap() else { panic!("ordinary input must admit an attempt") };
        let adopted = publication.publish_adoption(start.adopted);
        drop(publication);
        for (prepared, _) in adopted.into_commits() {
            $req.conversation.install_prepared(prepared);
        }
        $req.initial_turn_trigger = InitialTurnTrigger::FreshInbound(
            crate::runtime::inbound::FreshInboundTurn::new(std::mem::take(&mut start.ready.input))
                .unwrap(),
        );
        AgentExecution::from_task(start.ready, $req, $($arg),+).unwrap()
    }};
}
