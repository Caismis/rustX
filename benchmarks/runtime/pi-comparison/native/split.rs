macro_rules! meter_entry {
    ($store:ident, $tools:ident, $input:ident, $req:ident, $($arg:expr),+) => {{
        let mailbox = $tools.mailbox();
        mailbox.enqueue($input.clone()).unwrap();
        let batch = mailbox.select_idle_batch().unwrap().unwrap();
        mailbox.adopt_pending_batch(&batch, None).unwrap();
        let fresh = $req.conversation.commit(MessageBlock::User($input)).unwrap();
        $req.initial_turn_trigger = InitialTurnTrigger::FreshInbound(
            crate::runtime::inbound::FreshInboundTurn::new(vec![fresh]).unwrap(),
        );
        AgentExecution::new($req, $($arg),+).unwrap()
    }};
}
