//! The typed Agent Status section vocabulary and its canonical renderer.
//!
//! These are the accepted-status contract shared by the context engine
//! (composition), the durable journal (observation descriptors) and runtime
//! read projections — not engine state.

use super::code_mode::{CodeModeDirectory, SkillCatalogEntry, SkillReadTool};
use chrono::{DateTime, Utc};

/// The stable semantic identity of the active Todo reminder.
pub const TODO_STATUS_EMISSION_KEY: &str = "active_actionable";

/// Maximum rendered bytes for one Background job line in Agent Status.
pub const MAX_BACKGROUND_STATUS_TEXT_BYTES: usize = 256;
/// The global UTF-8 cap on one rendered Agent Status document.
pub const GLOBAL_AGENT_STATUS_BYTE_CAP: usize = 4096;
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

use crate::message::types::{AgentStatusGenerationMetadata, AgentStatusModuleId, UserContentBlock};
use crate::tools::background::BackgroundExecutionSnapshot;
use crate::tools::todo::{TodoStatusPresentation, TodoTask};
use crate::tools::types::ToolProgress;

/// One model-visible edit to the bounded Code Mode directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CodeModeChange {
    WithdrawnDirect {
        name: String,
    },
    RestoredDirect {
        name: String,
    },
    PendingDirect {
        name: String,
    },
    CancelledDirect {
        name: String,
    },
    SkillReader {
        reader: Option<SkillReadTool>,
    },
    AvailableSkill {
        entry: SkillCatalogEntry,
    },
    RemovedSkill {
        name: String,
    },
    AddedNamespace {
        name: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contract: Option<String>,
    },
    UpdatedNamespace {
        name: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contract: Option<String>,
    },
    RemovedNamespace {
        name: String,
    },
    AddedTool {
        name: String,
    },
    RemovedTool {
        name: String,
    },
    Omitted {
        omitted: bool,
    },
}

impl core::fmt::Display for CodeModeChange {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::WithdrawnDirect { name } => write!(
                f,
                "- Direct tool {name} is unavailable. Do not call it even if still declared."
            ),
            Self::RestoredDirect { name } => write!(f, "- Direct tool {name} is available again."),
            Self::PendingDirect { name } => write!(
                f,
                "- Direct tool {name} is pending until context compaction. Do not call it yet."
            ),
            Self::CancelledDirect { name } => write!(
                f,
                "- Direct tool {name} is no longer pending and is unavailable."
            ),
            Self::SkillReader { reader } => f.write_str(match reader {
                Some(SkillReadTool::Read) => {
                    "- Load matching skills with read at the listed location."
                }
                Some(SkillReadTool::Bash) => {
                    "- Load matching skills with bash at the listed location."
                }
                Some(SkillReadTool::Discovery) => {
                    "- Use tool_search to find a reader for matching skills."
                }
                None => "- No skills are available. Ignore the previous skill catalog.",
            }),
            Self::AvailableSkill { entry } => {
                let encode = |skill: &SkillCatalogEntry| {
                    serde_json::to_string(skill)
                        .map(|text| text.replace('<', r"\u003c").replace('>', r"\u003e"))
                        .map_err(|_| core::fmt::Error)
                };
                let prefix = "- Available skill (metadata only, supersedes earlier entries): ";
                let budget = GLOBAL_AGENT_STATUS_BYTE_CAP
                    - render_sections(&[]).len()
                    - CAPABILITY_HEADING.len()
                    - 1
                    - prefix.len();
                let mut metadata = encode(entry)?;
                if metadata.len() > budget {
                    metadata = encode(&SkillCatalogEntry {
                        name: entry.name.clone(),
                        location: entry.location.clone(),
                        description: "See SKILL.md for the description.".into(),
                    })?;
                }
                if metadata.len() <= budget {
                    write!(f, "{prefix}{metadata}")
                } else {
                    write!(
                        f,
                        "- Skill {} is available. Metadata exceeds the status limit.",
                        entry.name
                    )
                }
            }
            Self::RemovedSkill { name } => {
                write!(f, "- Skill {name} is unavailable. Do not load it.")
            }
            Self::AddedNamespace { name, summary, .. }
            | Self::UpdatedNamespace { name, summary, .. } => {
                let action = if matches!(self, Self::AddedNamespace { .. }) {
                    "Added"
                } else {
                    "Updated"
                };
                write!(f, "- {action} namespace {name}")?;
                if !summary.is_empty() {
                    write!(f, " — {summary}")?;
                }
                Ok(())
            }
            Self::RemovedNamespace { name } => write!(f, "- Removed namespace {name}"),
            Self::AddedTool { name } => write!(f, "- Added script tool {name}"),
            Self::RemovedTool { name } => write!(f, "- Removed script tool {name}"),
            Self::Omitted { omitted: true } => {
                f.write_str("- Directory shortened. Use tool_search for the current view.")
            }
            Self::Omitted { omitted: false } => f.write_str("- Directory now lists all entries."),
        }
    }
}

impl CodeModeChange {
    fn apply(&self, directory: &mut CodeModeDirectory) {
        match self {
            Self::WithdrawnDirect { name } => {
                directory.withdrawn.insert(name.clone());
            }
            Self::RestoredDirect { name } => {
                directory.withdrawn.remove(name);
            }
            Self::PendingDirect { name } => {
                directory.pending.insert(name.clone());
            }
            Self::CancelledDirect { name } => {
                directory.pending.remove(name);
            }
            Self::SkillReader { reader } => directory.reader = *reader,
            Self::AvailableSkill { entry } => {
                match directory
                    .skills
                    .binary_search_by(|old| old.name.cmp(&entry.name))
                {
                    Ok(index) => directory.skills[index] = entry.clone(),
                    Err(index) => directory.skills.insert(index, entry.clone()),
                }
            }
            Self::RemovedSkill { name } => directory.skills.retain(|entry| &entry.name != name),
            Self::AddedNamespace {
                name,
                summary,
                contract,
            }
            | Self::UpdatedNamespace {
                name,
                summary,
                contract,
            } => {
                directory.namespaces.insert(name.clone(), summary.clone());
                if let Some(contract) = contract {
                    directory.contracts.insert(name.clone(), contract.clone());
                } else {
                    directory.contracts.remove(name);
                }
            }
            Self::RemovedNamespace { name } => {
                directory.namespaces.remove(name);
                directory.contracts.remove(name);
            }
            Self::AddedTool { name } => {
                directory.tools.insert(name.clone());
            }
            Self::RemovedTool { name } => {
                directory.tools.remove(name);
            }
            Self::Omitted { omitted } => directory.omitted = *omitted,
        }
    }
}

pub const CODE_MODE_HEADING: &str = "Code Mode";
pub const CAPABILITY_HEADING: &str = "Capabilities";

pub fn directory_heading(changes: &[CodeModeChange]) -> &'static str {
    if changes.iter().any(|change| {
        matches!(
            change,
            CodeModeChange::SkillReader { .. }
                | CodeModeChange::AvailableSkill { .. }
                | CodeModeChange::RemovedSkill { .. }
                | CodeModeChange::WithdrawnDirect { .. }
                | CodeModeChange::RestoredDirect { .. }
                | CodeModeChange::PendingDirect { .. }
                | CodeModeChange::CancelledDirect { .. }
        )
    }) {
        CAPABILITY_HEADING
    } else {
        CODE_MODE_HEADING
    }
}

/// Remove the final directory section from a replacement history. A false
/// result means this message has no remaining status and should be dropped.
pub fn strip_code_mode(
    content: &mut [UserContentBlock],
    metadata: &mut AgentStatusGenerationMetadata,
) -> bool {
    if !metadata.contains(AgentStatusModuleId::CodeMode) {
        return true;
    }
    if metadata.modules().len() == 1 {
        return false;
    }
    let [UserContentBlock::Text(block)] = content else {
        return false;
    };
    let Some((prefix, _)) = block
        .text
        .rsplit_once(&format!("\n\n{CODE_MODE_HEADING}\n"))
        .or_else(|| {
            block
                .text
                .rsplit_once(&format!("\n\n{CAPABILITY_HEADING}\n"))
        })
    else {
        return false;
    };
    block.text = format!("{prefix}\n</system-reminder>");
    metadata.remove_code_mode();
    true
}

/// Execution-owner evidence. Missing observations never imply inactivity.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct JobActivity {
    pub started_at: Option<DateTime<Utc>>,
    pub last_output_at: Option<DateTime<Utc>>,
    pub last_progress_at: Option<DateTime<Utc>>,
    pub continuous_output: bool,
    pub waiting: bool,
    pub service: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobReminderReason {
    Restore,
    LongRunning,
    Quiet,
    UnchangedProgress,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct JobReminder {
    pub observed_at: DateTime<Utc>,
    pub job_id: crate::runtime::identity::JobId,
    pub activity: JobActivity,
    pub reasons: Vec<JobReminderReason>,
    pub repeat: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DelegatedWait {
    Approval,
    Questionnaire,
    Review,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DelegatedWork {
    pub subagent_id: crate::runtime::identity::SubagentId,
    pub agent_id: crate::runtime::identity::AgentId,
    pub task_name: Option<String>,
    pub agent: String,
    pub waiting_for: Option<DelegatedWait>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorkEvidence {
    pub jobs: Vec<JobReminder>,
    pub delegates: Vec<DelegatedWork>,
}

/// Independent triggers combined in one Time section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeReminderReason {
    FirstRequest,
    AfterCompaction,
    DateChanged,
    TimezoneChanged,
    Refresh,
}

/// Why the current Todo list was presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoReminderReason {
    Restore,
    Stale,
    Cleanup,
}

/// The structured data of one accepted Agent Status section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AgentStatusSectionData {
    /// The Time module's typed presentation payload.
    Temporal {
        /// The UTC clock instant captured for this generation.
        current_time: DateTime<Utc>,
        /// The configured IANA timezone, when known.
        timezone: Option<Tz>,
        reasons: Vec<TimeReminderReason>,
    },
    /// The Background module's typed presentation payload.
    BackgroundExecution {
        /// The bounded active execution entries in registry allocation order.
        executions: Vec<BackgroundExecutionSnapshot>,
        evidence: WorkEvidence,
        /// Active executions omitted by the module-local entry bound.
        omitted_count: usize,
    },
    /// The bounded conversation-owned Todo payload.
    Todo {
        /// The bounded semantic Todo presentation.
        presentation: TodoStatusPresentation,
        reason: TodoReminderReason,
    },
    /// Only edits admitted within the global status budget.
    CodeMode { changes: Vec<CodeModeChange> },
}

/// The stable identity of one Agent Status section.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentStatusSectionId(String);

impl AgentStatusSectionId {
    /// The stable Time section id.
    pub const TEMPORAL: &'static str = "temporal";
    /// The stable Background section id.
    pub const BACKGROUND_EXECUTION: &'static str = "background_execution";
    /// The stable Todo section id.
    pub const TODO: &'static str = "todo";

    pub const CODE_MODE: &'static str = "code_mode";

    /// Creates a section id for internal projection construction.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Returns the raw section id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl core::fmt::Display for AgentStatusSectionId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One accepted structured Agent Status section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentStatusSection {
    /// The stable section identity.
    pub id: AgentStatusSectionId,
    /// The typed section payload.
    pub data: AgentStatusSectionData,
}

/// One accepted Agent Status generation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentStatus {
    /// The one Agent Status clock instant used for this generation.
    pub generated_at: DateTime<Utc>,
    pub compaction_generation: u64,
    /// Sections in rustX semantic source order.
    pub sections: Vec<AgentStatusSection>,
}

impl AgentStatus {
    /// Fold a committed contribution into the last communicated view.
    pub fn apply_code_mode(&self, directory: &mut CodeModeDirectory) {
        for section in &self.sections {
            if let AgentStatusSectionData::CodeMode { changes } = &section.data {
                for change in changes {
                    change.apply(directory);
                }
            }
        }
    }

    pub fn strip_code_mode(&mut self) {
        self.sections
            .retain(|section| !matches!(section.data, AgentStatusSectionData::CodeMode { .. }));
    }

    /// Returns the durable descriptor attached to the canonical Agent Status
    /// message for this generation.
    ///
    /// # Panics
    ///
    /// Panics if called on a hand-constructed `AgentStatus` that contains no
    /// valid closed-engine sections. Production generations are assembled by
    /// the closed engine and always satisfy this invariant.
    #[must_use]
    pub fn generation_metadata(&self) -> AgentStatusGenerationMetadata {
        self.checked_generation_metadata()
            .expect("validated Agent Status generation")
    }

    pub fn checked_generation_metadata(&self) -> Result<AgentStatusGenerationMetadata, String> {
        let mut work = None;
        let mut timezone = None;
        let mut time_reasons = Vec::new();
        let mut todo_reason = None;
        let mut todo_progress_key = None;
        let modules =
            self.sections
                .iter()
                .map(|section| match (section.id.as_str(), &section.data) {
                    (
                        AgentStatusSectionId::TEMPORAL,
                        AgentStatusSectionData::Temporal {
                            current_time,
                            timezone: zone,
                            reasons,
                        },
                    ) if *current_time == self.generated_at => {
                        timezone = Some(effective_status_timezone(*zone));
                        time_reasons.clone_from(reasons);
                        Ok(AgentStatusModuleId::Time)
                    }
                    (
                        AgentStatusSectionId::BACKGROUND_EXECUTION,
                        AgentStatusSectionData::BackgroundExecution { evidence, .. },
                    ) => {
                        work = Some(Box::new(evidence.clone()));
                        Ok(AgentStatusModuleId::Background)
                    }
                    (
                        AgentStatusSectionId::TODO,
                        AgentStatusSectionData::Todo {
                            reason,
                            presentation,
                        },
                    ) => {
                        todo_progress_key = Some(presentation.progress_key);
                        todo_reason = Some(*reason);
                        Ok(AgentStatusModuleId::Todo)
                    }
                    (
                        AgentStatusSectionId::CODE_MODE,
                        AgentStatusSectionData::CodeMode { changes },
                    ) if !changes.is_empty() => Ok(AgentStatusModuleId::CodeMode),
                    _ => Err("unknown or inconsistent typed status section".to_owned()),
                })
                .collect::<Result<Vec<_>, _>>()?;
        AgentStatusGenerationMetadata::from_sections(
            self.generated_at,
            modules,
            self.compaction_generation,
            timezone,
            time_reasons,
            todo_reason,
            todo_progress_key,
        )
        .map(|mut metadata| {
            metadata.work = work;
            metadata
        })
        .map_err(|error| error.to_string())
    }
}

#[must_use]
pub fn bound_background_snapshot(
    mut snapshot: BackgroundExecutionSnapshot,
) -> BackgroundExecutionSnapshot {
    snapshot.tool_name = bound_status_text(
        snapshot
            .tool_name
            .chars()
            .take(MAX_BACKGROUND_STATUS_TEXT_BYTES)
            .collect(),
    )
    .into();
    snapshot.bash = None;
    snapshot.result = None;
    snapshot.progress = snapshot.progress.map(|progress| ToolProgress {
        message: None,
        completed: progress.completed,
        total: progress.total,
    });
    snapshot
}

fn bound_status_text(text: String) -> String {
    bound_status_text_to(text, MAX_BACKGROUND_STATUS_TEXT_BYTES)
}

fn bound_status_text_to(text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let marker = "…";
    let limit = max_bytes.saturating_sub(marker.len());
    let mut end = limit.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = text[..end].to_owned();
    bounded.push_str(marker);
    bounded
}

fn render_instant(instant: DateTime<Utc>, timezone: Option<Tz>) -> String {
    let timezone = effective_status_timezone(timezone);
    instant
        .with_timezone(&timezone)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn render_job(execution: &BackgroundExecutionSnapshot, evidence: &WorkEvidence) -> String {
    let mut line = format!(
        "- {} {} | {} | {}",
        "job",
        execution.job_id,
        execution.tool_name,
        execution.state.name()
    );
    if let Some(job) = evidence
        .jobs
        .iter()
        .find(|job| job.job_id == execution.job_id)
    {
        append_reminder(&mut line, job);
    }
    if let Some(progress) = &execution.progress
        && let Some(message) = &progress.message
    {
        line.push_str(" | ");
        line.push_str(message);
    }
    line
}

fn append_reminder(line: &mut String, job: &JobReminder) {
    let activity = job.activity;
    let minutes = |at: DateTime<Utc>| (job.observed_at - at).num_minutes().max(0);
    if activity.service {
        line.push_str(" | service");
    }
    if activity.waiting {
        line.push_str(" | expected wait");
    }
    for reason in &job.reasons {
        let detail = match reason {
            JobReminderReason::Restore => "active after compaction".to_owned(),
            JobReminderReason::LongRunning => format!(
                "running {} min",
                minutes(activity.started_at.unwrap_or(job.observed_at))
            ),
            JobReminderReason::Quiet => format!(
                "no output for {} min",
                minutes(
                    activity
                        .last_output_at
                        .or(activity.started_at)
                        .unwrap_or(job.observed_at)
                )
            ),
            JobReminderReason::UnchangedProgress => format!(
                "measured progress unchanged for {} min",
                minutes(activity.last_progress_at.unwrap_or(job.observed_at))
            ),
        };
        line.push_str(" | ");
        line.push_str(&detail);
    }
}

#[must_use]
pub fn render_sections(sections: &[AgentStatusSection]) -> String {
    let mut lines = Vec::new();
    for section in sections {
        match &section.data {
            AgentStatusSectionData::Temporal {
                current_time,
                timezone,
                ..
            } => {
                lines.push(format!(
                    "Timezone: {}",
                    effective_status_timezone(*timezone).name()
                ));
                lines.push(format!(
                    "Current time: {}",
                    render_instant(*current_time, *timezone)
                ));
            }
            AgentStatusSectionData::BackgroundExecution {
                executions,
                evidence,
                omitted_count,
            } => {
                if executions.is_empty() && evidence.delegates.is_empty() && *omitted_count == 0 {
                    continue;
                }
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                lines.push("Background jobs:".to_owned());
                for execution in executions {
                    lines.push(render_job(execution, evidence));
                }
                for child in &evidence.delegates {
                    let state = match child.waiting_for {
                        Some(DelegatedWait::Approval) => "waiting for approval",
                        Some(DelegatedWait::Questionnaire) => "waiting for input",
                        Some(DelegatedWait::Review) => "waiting for review",
                        None => "active",
                    };
                    lines.push(format!(
                        "- agent {} | {} | {state}",
                        child.agent_id,
                        child.task_name.as_deref().unwrap_or(&child.agent)
                    ));
                }
                if *omitted_count > 0 {
                    lines.push(format!("- … and {omitted_count} more active executions"));
                }
            }
            AgentStatusSectionData::CodeMode { changes } => {
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                lines.push(directory_heading(changes).to_owned());
                lines.extend(changes.iter().map(ToString::to_string));
            }
            AgentStatusSectionData::Todo { presentation, .. } => {
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                if presentation.active_count == 0 {
                    lines.push(format!(
                        "Todo: {} completed, none remaining. Clear the list or revise it if work remains.",
                        presentation.completed_count
                    ));
                    continue;
                }
                lines.push(format!(
                    "Todo: {} active ({} completed)",
                    presentation.active_count, presentation.completed_count,
                ));
                if let Some(current) = &presentation.current {
                    lines.push(format_todo_task("Current", current));
                }
                for task in &presentation.tasks {
                    lines.push(format_todo_task("Next", task));
                }
                if presentation.omitted_count > 0 {
                    lines.push(format!(
                        "- … and {} more active Todo tasks",
                        presentation.omitted_count
                    ));
                }
            }
        }
    }
    let mut rendered = String::from("<system-reminder>\n");
    rendered.push_str(&lines.join("\n"));
    rendered.push('\n');
    rendered.push_str("</system-reminder>");
    rendered
}

fn format_todo_task(label: &str, task: &TodoTask) -> String {
    format!("- {label} | {} | {}", task.content, task.status)
}

/// Renders the already-admitted Agent Status generation.
///
/// The engine performs whole-section admission before this function is
/// called. The assertion protects the canonical renderer if a future caller
/// constructs a status outside the engine.
///
/// # Panics
///
/// Panics if the supplied status renders above the global UTF-8-byte cap.
#[must_use]
pub fn render_agent_status(status: &AgentStatus) -> String {
    let rendered = render_sections(&status.sections);
    assert!(
        rendered.len() <= GLOBAL_AGENT_STATUS_BYTE_CAP,
        "Agent Status renderer exceeded its global UTF-8 byte cap"
    );
    rendered
}
/// distinct labels: the returned value compares by exact zone identity.
#[must_use]
pub const fn effective_status_timezone(timezone: Option<Tz>) -> Tz {
    match timezone {
        Some(zone) => zone,
        None => chrono_tz::UTC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::content::TextBlock;

    #[test]
    fn skill_reminders_keep_the_location_and_use_the_full_byte_budget() {
        for repeats in [105, 125] {
            let entry = SkillCatalogEntry {
                name: "html".into(),
                description: "<i>示例</i>".repeat(repeats),
                location: "/workspace/.agents/skills/html/SKILL.md".into(),
            };
            let text = render_sections(&[AgentStatusSection {
                id: AgentStatusSectionId::new("code_mode"),
                data: AgentStatusSectionData::CodeMode {
                    changes: vec![CodeModeChange::AvailableSkill {
                        entry: entry.clone(),
                    }],
                },
            }]);
            assert!(text.len() <= GLOBAL_AGENT_STATUS_BYTE_CAP);
            assert!(text.contains(&entry.location));
            assert_eq!(
                text.matches("示例").count(),
                if repeats == 105 { repeats } else { 0 }
            );
            assert!(!text.contains("<i>"));
        }
    }

    #[test]
    fn replacement_history_preserves_typed_reminder_evidence() {
        let mut metadata = AgentStatusGenerationMetadata::from_sections(
            DateTime::from_timestamp(1_754_000_000, 0).unwrap(),
            vec![
                AgentStatusModuleId::Time,
                AgentStatusModuleId::Todo,
                AgentStatusModuleId::CodeMode,
            ],
            2,
            Some(chrono_tz::Asia::Tokyo),
            vec![
                TimeReminderReason::AfterCompaction,
                TimeReminderReason::Refresh,
            ],
            Some(TodoReminderReason::Cleanup),
            Some([9; 32]),
        )
        .unwrap();
        let mut content = [UserContentBlock::Text(TextBlock {
            text: "<system-reminder>\nTime and Todo\n\nCode Mode\n- Added script tool read\n</system-reminder>".to_owned(),
        })];
        assert!(strip_code_mode(&mut content, &mut metadata));
        let restored: AgentStatusGenerationMetadata =
            serde_json::from_value(serde_json::to_value(&metadata).unwrap()).unwrap();
        assert_eq!(
            restored.modules(),
            &[AgentStatusModuleId::Time, AgentStatusModuleId::Todo]
        );
        assert_eq!(restored.compaction_generation(), 2);
        assert_eq!(restored.timezone(), Some(chrono_tz::Asia::Tokyo));
        assert_eq!(
            restored.time_reasons(),
            &[
                TimeReminderReason::AfterCompaction,
                TimeReminderReason::Refresh
            ]
        );
        assert_eq!(restored.todo_reason(), Some(TodoReminderReason::Cleanup));
    }
}
