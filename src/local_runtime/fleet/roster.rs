use super::Fleet;
use sha2::{Digest, Sha256};

// A binding with generated identifiers fits in 256 bytes. Allow ten bindings
// for each header, including a 256-byte name escaped as JSON control codes.
const PAGE: usize = 3000;
const HEADER: usize = 10;

pub(crate) fn page(
    fleets: Vec<Fleet>,
    after: Option<&str>,
) -> Result<(Vec<Fleet>, Option<String>), String> {
    let mut hash = Sha256::new();
    for team in &fleets {
        hash.update(team.fleet_id.as_bytes());
        hash.update(team.revision.as_bytes());
        hash.update([u8::from(team.closing)]);
    }
    let snapshot = format!("{:x}", hash.finalize());
    let (index, mut offset) = match after {
        None => (0, 0),
        Some(cursor) => {
            let (version, index, offset): (String, usize, usize) =
                serde_json::from_str(cursor).map_err(|_| "Invalid roster cursor")?;
            if version != snapshot {
                return Err("Fleet changed. Refresh the roster.".into());
            }
            if index >= fleets.len() {
                return Err("Invalid roster cursor".into());
            }
            (index, offset)
        }
    };
    let mut result = Vec::new();
    let mut remaining = PAGE;
    for (i, mut team) in fleets.into_iter().enumerate().skip(index) {
        let cursor = |position| Some(serde_json::json!([snapshot, i, position]).to_string());
        if remaining <= HEADER {
            return Ok((result, cursor(0)));
        }
        let members = team.members.len();
        let total = members + team.edges.len();
        if offset > total {
            return Err("Invalid roster cursor".into());
        }
        remaining -= HEADER;
        let end = total.min(offset + remaining);
        team.members.truncate(end);
        team.members.drain(..offset.min(members));
        team.edges.truncate(end.saturating_sub(members));
        team.edges.drain(..offset.saturating_sub(members));
        result.push(team);
        if end < total {
            return Ok((result, cursor(end)));
        }
        remaining -= end - offset;
        offset = 0;
    }
    Ok((result, None))
}

#[cfg(test)]
#[test]
fn dense_fleet_pages_preserve_all_edges_and_reject_mixed_revisions() {
    use super::{FleetEdge, FleetMember};
    use crate::runtime::identity::{ConversationId, SessionId};
    let members: Vec<_> = (0..120)
        .map(|_| FleetMember {
            membership_id: uuid::Uuid::now_v7().to_string(),
            session_id: SessionId::generate(),
            conversation_id: ConversationId::generate(),
        })
        .collect();
    let mut edges = Vec::new();
    for source in &members {
        for target in &members {
            if source != target {
                edges.push(FleetEdge {
                    source: source.membership_id.clone(),
                    target: target.membership_id.clone(),
                });
            }
        }
    }
    let mut team = Fleet {
        members,
        edges,
        name: "\u{1}".repeat(256),
        fleet_id: uuid::Uuid::now_v7().to_string(),
        revision: "1".into(),
        run_id: None,
        closing: false,
        max_active_members: 120,
    };
    let mut after = None;
    let mut collected = Vec::new();
    loop {
        let (mut teams, next) = page(vec![team.clone()], after.as_deref()).unwrap();
        assert!(serde_json::to_vec(&teams).unwrap().len() < 900 * 1024);
        collected.append(&mut teams[0].edges);
        if next.is_none() {
            break;
        }
        after = next;
    }
    assert_eq!(collected, team.edges);
    team.revision = "2".into();
    assert!(page(vec![team], after.as_deref()).is_err());
}
