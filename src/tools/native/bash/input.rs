use std::time::Duration;

use rustx_execution_protocol::Seconds;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::tools::native::input::decode;

#[derive(Debug, Default, Clone, Copy, Deserialize, serde::Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum JobKind {
    #[default]
    Ordinary,
    Service,
    ExpectedWait,
}

impl JobKind {
    pub(super) fn activity(self) -> rustx_transcript::context::status::JobActivity {
        rustx_transcript::context::status::JobActivity {
            service: matches!(self, Self::Service),
            waiting: matches!(self, Self::ExpectedWait),
            ..Default::default()
        }
    }
}

/// The canonical input contract of the Bash tool.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BashInput {
    /// One non-empty command for /bin/bash -c.
    #[schemars(length(min = 1))]
    pub command: String,
    /// A UI label only. Supply 1 to 160 Unicode characters, including non-whitespace.
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    #[schemars(length(min = 1, max = 160))]
    pub description: Option<String>,
    /// Positive seconds to wait in the foreground before the same process becomes a Job.
    /// Defaults to 120. Ignored for immediate background launches.
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    #[schemars(range(min = 0.001))]
    pub timeout_seconds: Option<Seconds>,
    /// Start a Job immediately. Defaults to false.
    #[serde(default)]
    pub run_in_background: bool,
    /// If this becomes a Job, continue after completion (default), monitor failures only, or record the outcome without waking the Agent.
    #[serde(default)]
    pub job_intent: rustx_transcript::tools::background::JobIntent,
    /// Expected Job behavior. Use `service` for a long-lived server or `expected_wait` for a command intended to wait quietly.
    #[serde(default)]
    pub job_kind: JobKind,
}

impl BashInput {
    /// Deserializes and semantically validates one Bash invocation.
    ///
    /// Nothing here touches the process plane: the supervisor unit is
    /// spawned only after the input contract holds.
    ///
    /// # Errors
    ///
    /// Returns the deterministic rejection message of the first input
    /// contract violation.
    pub(super) fn parse(arguments: &serde_json::Value) -> Result<Self, String> {
        let input: Self = decode(super::NAME, arguments)?;
        input.validate()?;
        Ok(input)
    }

    fn validate(&self) -> Result<(), String> {
        if self.command.is_empty() {
            return Err("bash requires a non-empty command".to_owned());
        }
        if let Some(description) = &self.description
            && (description.trim().is_empty() || description.chars().count() > 160)
        {
            return Err("bash description must contain 1 to 160 Unicode scalar values and must not be blank".to_owned());
        }
        if let Some(wait) = self.explicit_timeout()
            && (wait.is_zero() || std::time::Instant::now().checked_add(wait).is_none())
        {
            return Err(
                "bash timeout_seconds must be positive and within the clock range".to_owned(),
            );
        }
        Ok(())
    }

    pub(super) fn explicit_timeout(&self) -> Option<Duration> {
        self.timeout_seconds.map(Seconds::duration)
    }
}

#[cfg(test)]
mod tests {
    use super::BashInput;
    #[test]
    fn expected_behavior_is_independent_of_completion_policy() {
        for (kind, service, waiting) in [
            ("ordinary", false, false),
            ("service", true, false),
            ("expected_wait", false, true),
        ] {
            let input = BashInput::parse(
                &serde_json::json!({"command":"true","job_kind":kind,"job_intent":"record_only"}),
            )
            .unwrap();
            let activity = input.job_kind.activity();
            assert_eq!((activity.service, activity.waiting), (service, waiting));
            assert!(!activity.continuous_output);
        }
    }

    #[test]
    fn job_intent_is_typed_and_defaults_to_continuation() {
        use rustx_transcript::message::types::ProducerTrigger;
        use rustx_transcript::tools::background::BackgroundLifecycle;
        use serde_json::json;
        for (arguments, success, failure) in [
            (
                json!({"command":"true"}),
                Some(ProducerTrigger::Continuation),
                ProducerTrigger::Actionable,
            ),
            (
                json!({"command":"true","job_intent":"failure_only"}),
                None,
                ProducerTrigger::Actionable,
            ),
            (
                json!({"command":"true","job_intent":"record_only"}),
                Some(ProducerTrigger::Information),
                ProducerTrigger::Information,
            ),
        ] {
            let intent = BashInput::parse(&arguments).unwrap().job_intent;
            assert_eq!(intent.trigger(BackgroundLifecycle::Succeeded), success);
            assert_eq!(intent.trigger(BackgroundLifecycle::Failed), Some(failure));
            assert_eq!(
                intent.trigger(BackgroundLifecycle::Cancelled),
                Some(ProducerTrigger::Information)
            );
        }
        assert!(BashInput::parse(&json!({"command":"true","job_intent":"steer"})).is_err());
    }

    #[test]
    fn foreground_wait_is_positive_representable_and_uncapped() {
        use serde_json::json;
        for timeout in [
            json!(0),
            json!(-1),
            json!(1.0001),
            json!(u64::MAX),
            json!(null),
        ] {
            assert!(
                BashInput::parse(&json!({"command":"true", "timeout_seconds":timeout})).is_err()
            );
        }
        assert!(BashInput::parse(&json!({"command":"true","timeout":1})).is_err());
        let input =
            BashInput::parse(&json!({"command":"true", "timeout_seconds":7200.001})).unwrap();
        assert_eq!(
            input.explicit_timeout(),
            Some(std::time::Duration::from_millis(7_200_001))
        );
        assert!(!input.run_in_background);
    }

    #[test]
    fn description_is_bounded_unicode_presentation_only() {
        let command = "printf '%s' unchanged";
        for description in [
            None,
            Some("Run the check".to_owned()),
            Some("😀".repeat(160)),
            Some("\u{1b}[2J<script>".to_owned()),
        ] {
            let mut value = serde_json::json!({"command": command, "timeout_seconds": 42});
            if let Some(description) = description {
                value["description"] = description.into();
            }
            let input = BashInput::parse(&value).unwrap();
            assert_eq!(input.command, command);
            assert_eq!(
                input.explicit_timeout(),
                Some(std::time::Duration::from_secs(42))
            );
        }
        for description in [String::new(), " \t\n".to_owned(), "😀".repeat(161)] {
            assert!(
                BashInput::parse(
                    &serde_json::json!({"command": command, "description": description})
                )
                .is_err()
            );
        }
        assert!(
            BashInput::parse(&serde_json::json!({
                "command": command, "stdin": {"code": "print(1)", "inputs": {}}
            }))
            .is_err()
        );
        assert!(
            BashInput::parse(&serde_json::json!({"command": command, "justification": "please"}))
                .is_err()
        );
    }
}
