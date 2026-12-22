use super::{
    Connection, Failure, FleetAuthority, OptionalExtension, ProductRoot, TransactionBehavior,
    database, existing, params,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FleetTaskRequest {
    List {
        after: Option<String>,
    },
    Inspect {
        task_id: String,
    },
    Create {
        operation_id: String,
        title: String,
        #[serde(default)]
        description: String,
    },
    Edit {
        operation_id: String,
        task_id: String,
        expected_revision: i64,
        title: String,
        description: String,
    },
    Claim {
        operation_id: String,
        task_id: String,
        expected_revision: i64,
    },
    Assign {
        operation_id: String,
        task_id: String,
        expected_revision: i64,
        membership_id: String,
    },
    Progress {
        operation_id: String,
        task_id: String,
        expected_revision: i64,
        progress: String,
    },
    Release {
        operation_id: String,
        task_id: String,
        expected_revision: i64,
    },
    Complete {
        operation_id: String,
        task_id: String,
        expected_revision: i64,
    },
    Cancel {
        operation_id: String,
        task_id: String,
        expected_revision: i64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FleetTaskResult {
    List {
        tasks: Vec<FleetTask>,
        next_after: Option<String>,
    },
    Task {
        task: FleetTask,
    },
    Conflict {
        task: FleetTask,
    },
}

#[derive(
    Clone,
    Copy,
    Debug,
    Eq,
    PartialEq,
    Serialize,
    Deserialize,
    JsonSchema,
    strum::EnumString,
    strum::AsRefStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum FleetTaskStatus {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FleetTask {
    pub fleet_id: String,
    pub task_id: String,
    pub title: String,
    pub description: String,
    pub creator: String,
    pub assignee: Option<String>,
    pub progress: Option<String>,
    pub status: FleetTaskStatus,
    pub revision: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

const SELECT: &str = "SELECT fleet,id,title,description,creator,assignee,progress,status,revision,created_at,updated_at FROM tasks WHERE fleet=?";
fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<FleetTask> {
    Ok(FleetTask {
        fleet_id: row.get(0)?,
        task_id: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        creator: row.get(4)?,
        assignee: row.get(5)?,
        progress: row.get(6)?,
        status: row
            .get::<_, String>(7)?
            .parse()
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        revision: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn inspect(db: &Connection, fleet: &str, id: &str) -> Result<FleetTask, Failure> {
    db.query_row(&format!("{SELECT} AND id=?"), [fleet, id], decode)
        .optional()?
        .ok_or(Failure::Rejected("Fleet task unavailable"))
}

fn page(db: &Connection, fleet: &str, after: Option<&str>) -> rusqlite::Result<FleetTaskResult> {
    // Even six-byte JSON escapes for every byte of title, description and progress fit in 1 MiB.
    const PAGE: usize = 12;
    let mut query = db.prepare(&format!("{SELECT} AND id>? ORDER BY id LIMIT ?"))?;
    let mut tasks = query
        .query_map(params![fleet, after.unwrap_or_default(), PAGE + 1], decode)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next_after = (tasks.len() > PAGE).then(|| tasks[PAGE - 1].task_id.clone());
    tasks.truncate(PAGE);
    Ok(FleetTaskResult::List { tasks, next_after })
}

#[derive(Debug)]
pub(crate) enum TaskError {
    Unconfirmed(String),
    Rejected(String),
}

impl From<String> for TaskError {
    fn from(message: String) -> Self {
        Self::Unconfirmed(message)
    }
}

impl From<TaskError> for String {
    fn from(error: TaskError) -> Self {
        match error {
            TaskError::Unconfirmed(message) | TaskError::Rejected(message) => message,
        }
    }
}

pub(crate) fn request(
    root: &ProductRoot,
    fleet_id: &str,
    grant: Option<&FleetAuthority>,
    request: FleetTaskRequest,
) -> Result<FleetTaskResult, TaskError> {
    use FleetTaskRequest::{
        Assign, Cancel, Claim, Complete, Create, Edit, Inspect, List, Progress, Release,
    };
    let mut db = existing(root)?.ok_or_else(|| "Fleet unavailable".to_owned())?;
    let behavior = match request {
        List { .. } | Inspect { .. } => TransactionBehavior::Deferred,
        _ => TransactionBehavior::Immediate,
    };
    let tx = db.transaction_with_behavior(behavior).map_err(database)?;
    let caller = if let Some(grant) = grant {
        if grant.fleet != fleet_id {
            return Err(TaskError::Unconfirmed("Fleet authority expired".into()));
        }
        super::member::check_grant(&tx, grant)?;
        grant.membership.as_str()
    } else {
        if !tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM fleets WHERE id=? AND closing IS NULL)",
                [fleet_id],
                |row| row.get::<_, bool>(0),
            )
            .map_err(database)?
        {
            return Err(TaskError::Unconfirmed("Fleet unavailable".into()));
        }
        "user"
    };
    match request {
        List { after } => return Ok(page(&tx, fleet_id, after.as_deref()).map_err(database)?),
        Inspect { task_id } => {
            return inspect(&tx, fleet_id, &task_id)
                .map(|task| FleetTaskResult::Task { task })
                .map_err(error)
                .map_err(Into::into);
        }
        _ => {}
    }
    let (operation, target) = match &request {
        List { .. } | Inspect { .. } => unreachable!(),
        Create { operation_id, .. } => (operation_id, None),
        Edit {
            operation_id,
            task_id,
            expected_revision,
            ..
        }
        | Claim {
            operation_id,
            task_id,
            expected_revision,
        }
        | Assign {
            operation_id,
            task_id,
            expected_revision,
            ..
        }
        | Progress {
            operation_id,
            task_id,
            expected_revision,
            ..
        }
        | Release {
            operation_id,
            task_id,
            expected_revision,
        }
        | Complete {
            operation_id,
            task_id,
            expected_revision,
        }
        | Cancel {
            operation_id,
            task_id,
            expected_revision,
        } => (operation_id, Some((task_id.as_str(), *expected_revision))),
    };
    write(tx, fleet_id, caller, operation, target, &request)
}

fn write(
    tx: rusqlite::Transaction<'_>,
    fleet_id: &str,
    caller: &str,
    operation: &str,
    target: Option<(&str, i64)>,
    request: &FleetTaskRequest,
) -> Result<FleetTaskResult, TaskError> {
    use sha2::{Digest, Sha256};
    if operation.trim().is_empty() || operation.len() > 256 {
        return Err(TaskError::Unconfirmed(
            "Invalid Fleet task operation ID".into(),
        ));
    }
    let payload = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(request).expect("Fleet task request"))
    );
    let prior = tx
        .query_row(
            "SELECT request,outcome FROM task_receipts WHERE fleet=? AND caller=? AND operation=?",
            params![fleet_id, caller, operation],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(database)?;
    if let Some((original, outcome)) = prior {
        if original != payload {
            return Err(TaskError::Unconfirmed(
                "Fleet task operation ID already used".into(),
            ));
        }
        let stored: Result<FleetTaskResult, String> =
            serde_json::from_str(&outcome).map_err(|_| "Invalid Fleet task receipt".to_owned())?;
        return stored.map_err(TaskError::Rejected);
    }
    let outcome = match mutate(&tx, fleet_id, caller, target, request) {
        Ok(result) => Ok(result),
        Err(Failure::Rejected(reason)) => Err(reason.to_owned()),
        Err(Failure::Database(e)) => return Err(database(e).into()),
    };
    let encoded = serde_json::to_string(&outcome).expect("Fleet task outcome");
    tx.execute(
        "INSERT INTO task_receipts(fleet,caller,operation,request,outcome) VALUES(?,?,?,?,?)",
        params![fleet_id, caller, operation, payload, encoded],
    )
    .map_err(database)?;
    tx.commit().map_err(database)?;
    outcome.map_err(TaskError::Rejected)
}

fn error(failure: Failure) -> String {
    match failure {
        Failure::Database(e) => database(e),
        Failure::Rejected(reason) => reason.into(),
    }
}

fn validate_text(title: &str, description: &str) -> Result<(), Failure> {
    if title.trim().is_empty() || title.len() > 256 || description.len() > 8192 {
        return Err(Failure::Rejected("Invalid Fleet task title or description"));
    }
    Ok(())
}

fn mutate(
    db: &Connection,
    fleet: &str,
    caller: &str,
    target: Option<(&str, i64)>,
    request: &FleetTaskRequest,
) -> Result<FleetTaskResult, Failure> {
    use FleetTaskRequest::{Assign, Cancel, Claim, Complete, Create, Edit, Progress, Release};
    use FleetTaskStatus::{Cancelled, Completed, InProgress, Pending};
    let now = chrono::Utc::now().timestamp_millis();
    if let Create {
        title, description, ..
    } = request
    {
        validate_text(title, description)?;
        let id = uuid::Uuid::now_v7().to_string();
        db.execute(
            "INSERT INTO tasks(fleet,id,title,description,creator,status,revision,created_at,updated_at)
             VALUES(?,?,?,?,?,'pending',1,?,?)",
            params![fleet, id, title, description, caller, now, now],
        )?;
        return Ok(FleetTaskResult::Task {
            task: inspect(db, fleet, &id)?,
        });
    }
    let (id, revision) = target.expect("Existing Fleet task");
    let mut task = inspect(db, fleet, id)?;
    if task.revision != revision {
        return Ok(FleetTaskResult::Conflict { task });
    }
    if matches!(task.status, Completed | Cancelled) {
        return Err(Failure::Rejected("Fleet task is closed"));
    }
    let user = caller == "user";
    let pending = task.status == Pending;
    let assignee = task.assignee.as_deref() == Some(caller);
    let creator = pending && task.creator == caller;
    match request {
        Edit {
            title, description, ..
        } if user || creator => {
            validate_text(title, description)?;
            task.title.clone_from(title);
            task.description.clone_from(description);
        }
        Claim { .. } if !user && pending => {
            task.status = InProgress;
            task.assignee = Some(caller.to_owned());
        }
        Assign { membership_id, .. } if user || pending => {
            let eligible = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM memberships m JOIN fleets f ON f.id=m.fleet
                 WHERE m.fleet=? AND m.id=? AND m.departed=0 AND
                   (f.closing IS NULL OR json_extract(f.closing,'$.command.action.membership_id')<>m.id) AND
                   (? OR EXISTS(SELECT 1 FROM edges e
                                WHERE e.fleet=m.fleet AND e.source=? AND e.target=m.id)))",
                params![fleet, membership_id, user, caller],
                |row| row.get::<_, bool>(0),
            )?;
            if !eligible {
                return Err(Failure::Rejected("Fleet task target unavailable"));
            }
            task.status = InProgress;
            task.assignee = Some(membership_id.clone());
        }
        Progress { progress, .. } if assignee => {
            if progress.trim().is_empty() || progress.len() > 4096 {
                return Err(Failure::Rejected("Invalid Fleet task progress"));
            }
            task.progress = Some(progress.clone());
        }
        Release { .. } if !pending && (user || assignee) => {
            task.status = Pending;
            task.assignee = None;
        }
        Complete { .. } if user || assignee => task.status = Completed,
        Cancel { .. } if user || assignee || creator => task.status = Cancelled,
        _ => return Err(Failure::Rejected("Fleet task change not permitted")),
    }
    let changed = db.execute(
        "UPDATE tasks SET title=?,description=?,assignee=?,progress=?,status=?,
             revision=revision+1,updated_at=max(?,updated_at+1)
         WHERE fleet=? AND id=? AND revision=? AND
             ((? AND status='pending' AND assignee IS NULL) OR
              (NOT ? AND status='in_progress' AND assignee IS NOT NULL))",
        params![
            task.title,
            task.description,
            task.assignee,
            task.progress,
            task.status.as_ref(),
            now,
            fleet,
            id,
            revision,
            pending,
            pending
        ],
    )?;
    let task = inspect(db, fleet, id)?;
    Ok(if changed == 1 {
        FleetTaskResult::Task { task }
    } else {
        FleetTaskResult::Conflict { task }
    })
}

pub(super) fn release_departing(
    db: &Connection,
    fleet_id: &str,
    membership_id: &str,
) -> rusqlite::Result<()> {
    db.execute("UPDATE tasks SET status='pending',assignee=NULL,revision=revision+1,updated_at=max(?,updated_at+1)
        WHERE fleet=? AND assignee=? AND status='in_progress'",params![chrono::Utc::now().timestamp_millis(),fleet_id,membership_id])?;
    Ok(())
}

#[cfg(test)]
mod tests;
