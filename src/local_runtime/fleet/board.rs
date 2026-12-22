use super::{
    Connection, ConversationId, Deserialize, Failure, FleetAction, FleetCommand, FleetMember,
    JsonSchema, OptionalExtension, ProductRoot, Serialize, SessionId, TransactionBehavior,
    database, open, params, receipt,
};
use crate::runtime::identity::AttemptId;

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BoardTarget {
    All,
    Members { membership_ids: Vec<String> },
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BoardFile {
    pub path: String,
    pub description: Option<String>,
}

impl BoardFile {
    pub(super) fn resolve(&mut self, workspace: &std::path::Path) -> Result<(), String> {
        if self.path.trim().is_empty() {
            return Err("Expected a file path".into());
        }
        self.path = workspace
            .join(&self.path)
            .into_os_string()
            .into_string()
            .map_err(|_| "Expected a UTF-8 file path")?;
        Ok(())
    }
}

// Leave room for the RPC envelope, cursor and separators in a 1 MiB record.
const PAGE_BYTES: usize = 900 * 1024;

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BoardSender {
    User,
    Member { binding: FleetMember, name: String },
}

impl BoardSender {
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::User => "User",
            Self::Member { binding, .. } => &binding.membership_id,
        }
    }
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BoardPost {
    pub fleet_id: String,
    pub fleet_name: String,
    pub run_id: String,
    pub message_id: String,
    pub sender: BoardSender,
    pub recipient_names: std::collections::BTreeMap<String, String>,
    pub recipients: Vec<FleetMember>,
    pub body: String,
    pub files: Vec<BoardFile>,
}

impl BoardPost {
    pub(crate) fn key(&self, member: &FleetMember) -> String {
        format!(
            "fleet:{}:{}:{}:{}",
            self.fleet_id, self.run_id, self.message_id, member.membership_id
        )
    }
    pub(crate) fn text(&self, member: &FleetMember) -> String {
        let mut text = format!(
            "[Fleet {} ({}) · Run {} · {} · Message {} · Membership {} · Session {} · Conversation {}]\n{}",
            serde_json::to_string(&self.fleet_name).expect("name"),
            self.fleet_id,
            self.run_id,
            serde_json::to_string(&self.sender).expect("sender"),
            self.message_id,
            member.membership_id,
            member.session_id,
            member.conversation_id,
            self.body
        );
        if !self.files.is_empty() {
            text.push_str("\nShared file references (read on demand with your own permissions): ");
            text.push_str(&serde_json::to_string(&self.files).expect("Board files"));
        }
        text
    }
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BoardPage {
    pub posts: Vec<BoardPost>,
    pub before: Option<String>,
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum InterruptStatus {
    Idle,
    Pending,
    Failed,
    Unknown,
    Finished,
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Interruption {
    pub membership_id: String,
    pub attempt_id: Option<AttemptId>,
    pub status: InterruptStatus,
}

#[derive(Clone, Copy)]
pub(super) struct Publication<'a> {
    pub db: &'a Connection,
    pub catalog: Option<&'a crate::local_runtime::session::SessionCatalog>,
}

impl Publication<'_> {
    fn label(&self, session: &SessionId, claim: Option<String>) -> String {
        claim
            .or_else(|| {
                let summary = self.catalog?.summary(session).ok()?;
                summary
                    .name
                    .or_else(|| summary.generated_title.map(|title| title.text))
                    .or(summary.preview)
            })
            .unwrap_or_else(|| session.to_string())
    }
}

fn board_sender(
    publication: &Publication<'_>,
    fleet: &str,
    sender: Option<&str>,
) -> Result<BoardSender, Failure> {
    let sender = match sender {
        None => BoardSender::User,
        Some(id) => {
            let (session, conversation, name): (String, String, Option<String>) = publication.db.query_row(
                "SELECT m.session,m.conversation,c.name FROM memberships m LEFT JOIN member_claims c ON c.membership=m.id WHERE m.id=? AND m.fleet=? AND m.departed=0",
                [id, fleet], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            let session_id = SessionId::parse(session)
                .map_err(|_| Failure::Rejected("Invalid stored Session"))?;
            let name = publication.label(&session_id, name);
            BoardSender::Member {
                binding: FleetMember {
                    membership_id: id.to_owned(),
                    session_id,
                    conversation_id: ConversationId::parse(conversation)
                        .map_err(|_| Failure::Rejected("Invalid stored Conversation"))?,
                },
                name,
            }
        }
    };
    Ok(sender)
}

pub(super) fn publish(
    publication: Publication<'_>,
    fleet: &str,
    run: &str,
    sender: Option<&str>,
    target: &BoardTarget,
    body: &str,
    files: Vec<BoardFile>,
) -> Result<String, Failure> {
    let db = publication.db;
    if files.len() > 16
        || files.iter().any(|file| {
            !std::path::Path::new(&file.path).is_absolute()
                || file.path.contains('\0')
                || file.path.len() > 4096
                || file.description.as_ref().is_some_and(|d| d.len() > 1024)
        })
    {
        return Err(Failure::Rejected(
            "Expected up to 16 absolute file paths (4096 bytes each) with descriptions up to 1024 bytes",
        ));
    }
    if body.trim().is_empty() || body.len() > 65536 {
        return Err(Failure::Rejected(
            "Expected a Board message of 1–65536 bytes",
        ));
    }
    let name = db
        .query_row(
            "SELECT name FROM fleets WHERE id=? AND run=?",
            [fleet, run],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Failure::Rejected("Fleet Run is not active"))?;
    let mut stmt = db.prepare(
        "SELECT m.id,m.session,m.conversation,c.name FROM memberships m
         LEFT JOIN member_claims c ON c.membership=m.id
         JOIN fleets f ON f.id=m.fleet
         WHERE m.fleet=?1 AND m.departed=0
         AND (f.closing IS NULL OR json_extract(f.closing,'$.command.action.membership_id')<>m.id)
         AND (?2 IS NULL OR EXISTS (
             SELECT 1 FROM edges WHERE fleet=?1 AND source=?2 AND target=m.id
         )) ORDER BY m.rowid",
    )?;
    let mut rows = stmt.query(params![fleet, sender])?;
    let mut recipient_names = std::collections::BTreeMap::new();
    let mut recipients = vec![];
    while let Some(row) = rows.next()? {
        let membership_id: String = row.get(0)?;
        if let BoardTarget::Members { membership_ids } = target
            && !membership_ids.contains(&membership_id)
        {
            continue;
        }
        let session_id = SessionId::parse(row.get::<_, String>(1)?)
            .map_err(|_| Failure::Rejected("Invalid stored Session"))?;
        recipient_names.insert(
            membership_id.clone(),
            publication.label(&session_id, row.get(3)?),
        );
        recipients.push(FleetMember {
            membership_id,
            session_id,
            conversation_id: ConversationId::parse(row.get::<_, String>(2)?)
                .map_err(|_| Failure::Rejected("Invalid stored Conversation"))?,
        });
    }
    if let BoardTarget::Members { membership_ids } = target
        && membership_ids.len() != recipients.len()
    {
        return Err(Failure::Rejected(
            "Expected distinct reachable Fleet members",
        ));
    }
    let sender = board_sender(&publication, fleet, sender)?;
    let post = BoardPost {
        fleet_id: fleet.into(),
        fleet_name: name,
        run_id: run.into(),
        message_id: uuid::Uuid::now_v7().to_string(),
        sender,
        recipient_names,
        recipients,
        body: body.into(),
        files,
    };
    let published = serde_json::to_string(&post).expect("Board post");
    if published.len() > PAGE_BYTES {
        return Err(Failure::Rejected(
            "Board post and recipients exceed the page limit",
        ));
    }
    db.execute(
        "INSERT INTO board(fleet,run,message,published,settled) VALUES(?,?,?,?,?)",
        params![
            fleet,
            run,
            post.message_id,
            published,
            post.recipients.is_empty()
        ],
    )?;
    Ok(post.message_id)
}

fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, BoardPost)> {
    let text: String = row.get(1)?;
    Ok((
        row.get(0)?,
        serde_json::from_str(&text).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
        })?,
    ))
}

pub(crate) fn page(
    root: &ProductRoot,
    fleet: &str,
    before: Option<&str>,
) -> Result<BoardPage, String> {
    let db = open(&root.root().join("fleet.sqlite3"))?;
    read_page(&db, fleet, before)
}

pub(super) fn read_page(
    db: &Connection,
    fleet: &str,
    before: Option<&str>,
) -> Result<BoardPage, String> {
    let cursor = before
        .map(str::parse::<i64>)
        .transpose()
        .map_err(|_| "Invalid Board cursor")?
        .unwrap_or(i64::MAX);
    let mut stmt = db.prepare(
        "SELECT seq,published,length(CAST(published AS BLOB)) FROM board WHERE fleet=? AND seq<? ORDER BY seq DESC LIMIT 33",
    ).map_err(database)?;
    let mut rows = stmt.query(params![fleet, cursor]).map_err(database)?;
    let mut posts = Vec::new();
    let mut remaining = PAGE_BYTES;
    let mut last = None;
    while let Some(row) = rows.next().map_err(database)? {
        let size: usize = row.get(2).map_err(database)?;
        if posts.len() == 32 || size > remaining {
            return Ok(BoardPage {
                posts,
                before: last,
            });
        }
        let (seq, post) = decode(row).map_err(database)?;
        remaining -= size;
        last = Some(seq.to_string());
        posts.push(post);
    }
    Ok(BoardPage {
        posts,
        before: None,
    })
}

pub(crate) fn head(root: &ProductRoot) -> Result<i64, String> {
    open(&root.root().join("fleet.sqlite3"))?
        .query_row("SELECT coalesce(max(seq),0) FROM board", [], |row| {
            row.get(0)
        })
        .map_err(database)
}

pub(crate) fn pending(
    root: &ProductRoot,
    after: i64,
    through: i64,
) -> Result<Vec<(i64, BoardPost)>, String> {
    let db = open(&root.root().join("fleet.sqlite3"))?;
    db.prepare("SELECT seq,published FROM board WHERE settled=0 AND seq>? AND seq<=? ORDER BY seq LIMIT 32")
        .map_err(database)?
        .query_map([after,through], decode)
        .map_err(database)?
        .collect::<Result<_, _>>()
        .map_err(database)
}

pub(crate) fn settle(root: &ProductRoot, seq: i64) -> Result<(), String> {
    open(&root.root().join("fleet.sqlite3"))?
        .execute("UPDATE board SET settled=1 WHERE seq=?", [seq])
        .map_err(database)?;
    Ok(())
}

pub(crate) fn eligible(
    root: &ProductRoot,
    post: &BoardPost,
    m: &FleetMember,
) -> Result<bool, String> {
    let db = open(&root.root().join("fleet.sqlite3"))?;
    let closing = db
        .query_row(
            "SELECT f.closing FROM fleets f JOIN memberships m ON f.id=m.fleet
         WHERE f.id=? AND f.run=? AND m.id=? AND m.session=? AND m.conversation=? AND m.departed=0",
            params![
                post.fleet_id,
                post.run_id,
                m.membership_id,
                m.session_id.as_str(),
                m.conversation_id.as_str()
            ],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(database)?;
    match closing {
        None => Ok(false),
        Some(None) => Ok(true),
        Some(Some(json)) => {
            let intent: Closing =
                serde_json::from_str(&json).map_err(|_| "Invalid Fleet close intent")?;
            if intent.members.contains(m) {
                Err("Fleet closure pending".into())
            } else {
                Ok(true)
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Closing {
    pub agent_payload: Option<String>,
    pub command: FleetCommand,
    pub members: Vec<FleetMember>,
    pub interruptions: Vec<Interruption>,
}

impl Closing {
    pub(crate) fn persist_targets(&self, root: &ProductRoot) -> Result<(), String> {
        let db = open(&root.root().join("fleet.sqlite3"))?;
        let updated=db.execute(
            "UPDATE fleets SET closing=? WHERE id=? AND json_extract(closing,'$.command.command_id')=?
             AND json_array_length(closing,'$.interruptions')=0",
            params![serde_json::to_string(self).expect("Fleet close intent"),self.command.action.fleet_id(),self.command.command_id],
        ).map_err(database)?;
        if updated != 1 {
            return Err("Fleet interruption targets changed".into());
        }
        Ok(())
    }
}

pub(crate) fn closing(root: &ProductRoot) -> Result<Vec<Closing>, String> {
    let db = open(&root.root().join("fleet.sqlite3"))?;
    db.prepare("SELECT closing FROM fleets WHERE closing IS NOT NULL")
        .map_err(database)?
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(database)?
        .map(|row| {
            serde_json::from_str(&row.map_err(database)?)
                .map_err(|_| "Invalid Fleet close intent".into())
        })
        .collect()
}

impl FleetAction {
    pub(crate) fn fleet_id(&self) -> Option<&str> {
        match self {
            Self::Create { .. } => None,
            Self::Join { fleet_id, .. }
            | Self::Remove { fleet_id, .. }
            | Self::Disband { fleet_id, .. }
            | Self::Start { fleet_id, .. }
            | Self::Stop { fleet_id, .. }
            | Self::Post { fleet_id, .. }
            | Self::SetEdge { fleet_id, .. }
            | Self::SetLimit { fleet_id, .. } => Some(fleet_id),
        }
    }
}

fn conflicting_close(db: &Connection, command: &FleetCommand) -> Result<Option<String>, String> {
    db.query_row(
        "SELECT closing FROM fleets WHERE closing IS NOT NULL AND
         (id=? OR json_extract(closing,'$.command.command_id')=?)",
        params![command.action.fleet_id(), command.command_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(database)
}

pub(super) fn check_closing(
    db: &Connection,
    command: &FleetCommand,
    finishing: bool,
) -> Result<(), String> {
    if let Some(json) = conflicting_close(db, command)? {
        let intent: Closing =
            serde_json::from_str(&json).map_err(|_| "Invalid Fleet close intent")?;
        if !finishing || &intent.command != command {
            return Err("Fleet closure pending".into());
        }
    } else if finishing {
        return Err("Missing Fleet close intent".into());
    } else if matches!(
        command.action,
        FleetAction::Stop { .. } | FleetAction::Remove { .. } | FleetAction::Disband { .. }
    ) && db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM fleets WHERE id=? AND run IS NOT NULL)",
            [command.action.fleet_id()],
            |row| row.get::<_, bool>(0),
        )
        .map_err(database)?
    {
        return Err("Fleet changed. Refresh before confirming.".into());
    }
    Ok(())
}

pub(crate) fn begin_close(
    root: &ProductRoot,
    intent: &Closing,
    revision: &str,
) -> Result<bool, String> {
    let command = &intent.command;
    super::validate_command_id(&command.command_id)?;
    let mut db = open(&root.root().join("fleet.sqlite3"))?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(database)?;
    if receipt(
        &tx,
        &command.command_id,
        &serde_json::to_string(&command.action).expect("Fleet action"),
    )?
    .is_some()
    {
        return Ok(false);
    }
    if conflicting_close(&tx, command)?.is_some() {
        return Err("Fleet closure pending".into());
    }
    let n = tx.execute(
        "UPDATE fleets SET closing=? WHERE id=? AND CAST(revision AS TEXT)=? AND run IS NOT NULL",
        params![serde_json::to_string(intent).expect("close intent"),command.action.fleet_id(),revision],
    ).map_err(database)?;
    tx.commit().map_err(database)?;
    Ok(n == 1)
}
