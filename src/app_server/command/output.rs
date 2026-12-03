pub(super) use crate::runtime::process_output::*;

#[cfg(test)]
mod tests {
    use rustx_execution_protocol::DecimalU64;
    use rustx_execution_protocol::process::{
        OperationState, ProcessStream, SettledDisposition, SettledSnapshot,
    };

    use super::*;

    fn delivery(sequence: u64, stream: ProcessStream, offset: u64, bytes: &[u8]) -> Delivery<'_> {
        Delivery {
            sequence,
            stream,
            offset,
            bytes,
            capped: false,
            last: false,
        }
    }

    /// A settled snapshot whose retained bytes are exactly `retained` per lane.
    fn settle(
        totals: (u64, u64),
        retained: (u64, u64),
        truncated: (bool, bool),
    ) -> SettledSnapshot {
        assert!(totals.0 >= retained.0 && totals.1 >= retained.1);
        SettledSnapshot {
            disposition: SettledDisposition::Known,
            physical_settlement_proven: true,
            exit_code: Some(0),
            stdout_total: DecimalU64::new(totals.0),
            stderr_total: DecimalU64::new(totals.1),
            stdout_truncated: truncated.0,
            stderr_truncated: truncated.1,
            final_sequence: DecimalU64::new(retained.0 + retained.1),
        }
    }

    #[test]
    fn many_tiny_fragments_sum_to_the_settled_totals() {
        let mut accounting = OutputAccounting::new(false, 4096);
        let mut lanes = [0_u64; 2];
        for index in 0..2_000_u64 {
            let (stream, lane) = if index % 3 == 0 {
                (ProcessStream::Stderr, STDERR)
            } else {
                (ProcessStream::Stdout, STDOUT)
            };
            let byte = [b'a' + u8::try_from(index % 26).unwrap()];
            let page = Delivery {
                sequence: accounting.cursor() + 1,
                stream,
                offset: lanes[lane],
                bytes: &byte,
                capped: false,
                last: false,
            };
            assert_eq!(accounting.admit(&page).unwrap(), lane);
            lanes[lane] += 1;
        }
        assert_eq!(lanes[0] + lanes[1], 2_000);
        accounting.end(2_000).unwrap();
        let settled = settle((lanes[0], lanes[1]), (lanes[0], lanes[1]), (false, false));
        accounting
            .observe(&OperationState::Settled(settled))
            .unwrap();
        accounting.finish(&settled).unwrap();
    }

    #[test]
    fn page_offsets_continue_each_stream_not_the_global_cursor() {
        let mut accounting = OutputAccounting::new(false, 64);
        accounting
            .admit(&delivery(2, ProcessStream::Stdout, 0, b"ab"))
            .unwrap();
        // Stderr starts at its own offset zero, not at the global cursor.
        accounting
            .admit(&delivery(3, ProcessStream::Stderr, 0, b"c"))
            .unwrap();
        assert!(
            accounting
                .admit(&delivery(4, ProcessStream::Stdout, 1, b"d"))
                .is_err()
        );
        accounting
            .admit(&delivery(4, ProcessStream::Stdout, 2, b"d"))
            .unwrap();
    }

    #[test]
    fn a_stream_outside_the_operation_mode_is_refused() {
        let mut pipes = OutputAccounting::new(false, 64);
        assert!(
            pipes
                .admit(&delivery(1, ProcessStream::Pty, 0, b"x"))
                .is_err()
        );
        let mut terminal = OutputAccounting::new(true, 64);
        assert!(
            terminal
                .admit(&delivery(1, ProcessStream::Stderr, 0, b"x"))
                .is_err()
        );
        assert_eq!(
            terminal.admit(&delivery(1, ProcessStream::Pty, 0, b"x")),
            Ok(0)
        );
    }

    #[test]
    fn cursor_regression_and_overflow_are_refused_without_changing_state() {
        let mut accounting = OutputAccounting::new(false, 64);
        accounting
            .admit(&delivery(4, ProcessStream::Stdout, 0, b"abcd"))
            .unwrap();
        assert!(
            accounting
                .admit(&delivery(3, ProcessStream::Stdout, 4, b"x"))
                .is_err()
        );
        assert!(
            accounting
                .admit(&delivery(u64::MAX, ProcessStream::Stdout, 4, b"x"))
                .is_err()
        );
        assert_eq!(accounting.cursor(), 4);
    }

    #[test]
    fn exact_cap_is_legitimate_and_one_byte_over_is_refused_then_truncated() {
        let mut exact = OutputAccounting::new(false, 4);
        exact
            .admit(&delivery(4, ProcessStream::Stdout, 0, b"abcd"))
            .unwrap();
        exact.end(4).unwrap();
        let settled = settle((4, 0), (4, 0), (false, false));
        exact.observe(&OperationState::Settled(settled)).unwrap();
        exact.finish(&settled).unwrap();

        let mut over = OutputAccounting::new(false, 4);
        over.admit(&delivery(4, ProcessStream::Stdout, 0, b"abcd"))
            .unwrap();
        // A fifth retained byte is never admitted.
        assert!(
            over.admit(&delivery(5, ProcessStream::Stdout, 4, b"e"))
                .is_err()
        );
        over.end(4).unwrap();
        let truncated = settle((5, 0), (4, 0), (true, false));
        over.observe(&OperationState::Settled(truncated)).unwrap();
        over.finish(&truncated).unwrap();
    }

    #[test]
    fn a_truncation_announcement_is_claimed_once_at_the_end_of_the_retained_prefix() {
        let mut accounting = OutputAccounting::new(false, 4);
        let mut first = delivery(4, ProcessStream::Stdout, 0, b"abcd");
        first.capped = true;
        accounting.admit(&first).unwrap();
        assert!(accounting.prefix_complete(STDOUT));
        assert!(accounting.announce(STDOUT));
        assert!(!accounting.announce(STDOUT));
        assert!(!accounting.prefix_complete(STDERR));
    }

    #[test]
    fn exact_cap_without_observed_truncation_is_not_announced_before_settlement() {
        let mut accounting = OutputAccounting::new(false, 4);
        accounting
            .admit(&delivery(4, ProcessStream::Stdout, 0, b"abcd"))
            .unwrap();
        assert!(!accounting.prefix_complete(STDOUT));
        accounting.end(4).unwrap();
        let settled = settle((4, 0), (4, 0), (false, false));
        accounting
            .observe(&OperationState::Settled(settled))
            .unwrap();
        accounting.finish(&settled).unwrap();
    }

    #[test]
    fn zero_output_settles_without_truncation() {
        let mut accounting = OutputAccounting::new(false, 16);
        accounting.end(0).unwrap();
        let settled = settle((0, 0), (0, 0), (false, false));
        accounting
            .observe(&OperationState::Settled(settled))
            .unwrap();
        accounting.finish(&settled).unwrap();
    }

    #[test]
    fn early_segment_truncation_is_legitimate_below_the_cap() {
        let mut accounting = OutputAccounting::new(false, 1024);
        let mut capped = delivery(3, ProcessStream::Stdout, 0, b"abc");
        capped.capped = true;
        accounting.admit(&capped).unwrap();
        accounting.end(3).unwrap();
        let settled = settle((9, 0), (3, 0), (true, false));
        accounting
            .observe(&OperationState::Settled(settled))
            .unwrap();
        accounting.finish(&settled).unwrap();
    }

    #[test]
    fn withdrawn_truncation_and_missing_snapshot_truncation_are_refused() {
        let mut accounting = OutputAccounting::new(false, 1024);
        let mut capped = delivery(1, ProcessStream::Stdout, 0, b"a");
        capped.capped = true;
        accounting.admit(&capped).unwrap();
        assert!(
            accounting
                .admit(&delivery(2, ProcessStream::Stdout, 1, b"b"))
                .is_err()
        );
        accounting.end(1).unwrap();
        let settled = settle((1, 0), (1, 0), (false, false));
        accounting
            .observe(&OperationState::Settled(settled))
            .unwrap();
        assert!(accounting.finish(&settled).is_err());
    }

    #[test]
    fn terminal_disagreements_are_refused() {
        let mut accounting = OutputAccounting::new(false, 64);
        accounting
            .admit(&delivery(2, ProcessStream::Stdout, 0, b"ab"))
            .unwrap();
        assert!(accounting.end(3).is_err());
        accounting.end(2).unwrap();
        let forged = SettledSnapshot {
            final_sequence: DecimalU64::new(9),
            ..settle((2, 0), (2, 0), (false, false))
        };
        assert!(
            accounting
                .observe(&OperationState::Settled(forged))
                .is_err()
        );
        assert!(
            accounting
                .admit(&delivery(3, ProcessStream::Stdout, 2, b"c"))
                .is_err()
        );
    }

    #[test]
    fn settlement_cannot_regress_or_be_described_as_pending() {
        let mut running = OutputAccounting::new(false, 64);
        running.observe(&OperationState::Running).unwrap();
        running.end(0).unwrap();
        assert!(running.observe(&OperationState::Running).is_err());
        assert!(running.pending_allowed().is_err());

        let mut pending = OutputAccounting::new(false, 64);
        pending.pending_allowed().unwrap();
        let settled = settle((0, 0), (0, 0), (false, false));
        pending.observe(&OperationState::Settled(settled)).unwrap();
        assert!(pending.pending_allowed().is_err());
    }

    #[test]
    fn an_unknown_outcome_never_carries_an_exit_code() {
        let unknown = SettledSnapshot {
            disposition: SettledDisposition::Unknown,
            ..settle((0, 0), (0, 0), (false, false))
        };
        let mut forged = OutputAccounting::new(false, 64);
        forged.end(0).unwrap();
        forged.observe(&OperationState::Settled(unknown)).unwrap();
        assert!(forged.finish(&unknown).is_err());

        let honest = SettledSnapshot {
            exit_code: None,
            ..unknown
        };
        let mut accounting = OutputAccounting::new(false, 64);
        accounting.end(0).unwrap();
        accounting
            .observe(&OperationState::Settled(honest))
            .unwrap();
        accounting.finish(&honest).unwrap();
    }

    #[test]
    fn a_pty_snapshot_reports_no_pipe_stderr() {
        let mut accounting = OutputAccounting::new(true, 64);
        accounting
            .admit(&delivery(1, ProcessStream::Pty, 0, b"x"))
            .unwrap();
        accounting.end(1).unwrap();
        let settled = settle((1, 4), (1, 0), (false, false));
        accounting
            .observe(&OperationState::Settled(settled))
            .unwrap();
        assert!(accounting.finish(&settled).is_err());
    }
}
