use super::*;

fn installed_guard(connection: &Connection) -> Guard {
    let transaction = connection.unchecked_transaction().unwrap();
    let schema = SchemaVersions::read(&transaction).unwrap();
    let guard = Guard::new(
        &transaction,
        schema,
        crate::sqlite::history_cache::Owner::new(None),
    );
    transaction.commit().unwrap();
    guard
}

#[test]
fn event_guard_reuses_only_the_installed_main_and_temp_schema() {
    let connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch("CREATE TABLE target(value INTEGER)")
        .unwrap();
    let guard = installed_guard(&connection);
    assert!(guard.installed.is_some());
    GUARD_SCANS.with(|count| count.set(0));
    for _ in 0..32 {
        assert!(guard.can_prepare(&connection).unwrap());
    }
    assert_eq!(GUARD_SCANS.with(std::cell::Cell::get), 0);
    for schema in ["", "TEMP "] {
        connection.execute_batch(&format!("CREATE {schema}TRIGGER observes_insert AFTER INSERT ON target BEGIN SELECT NEW.value; END")).unwrap();
        assert!(!guard.can_prepare(&connection).unwrap());
        connection
            .execute_batch("DROP TRIGGER observes_insert")
            .unwrap();
        assert!(guard.can_prepare(&connection).unwrap());
    }
    assert!(GUARD_SCANS.with(std::cell::Cell::get) >= 4);
}

#[test]
fn event_guard_does_not_seat_reused_savepoint_schema_versions() {
    let connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch("CREATE TABLE target(value INTEGER)")
        .unwrap();
    let guard = installed_guard(&connection);
    connection
        .execute_batch("SAVEPOINT change_schema; CREATE TABLE harmless(value INTEGER)")
        .unwrap();
    assert!(guard.can_prepare(&connection).unwrap());
    let abandoned = SchemaVersions::read(&connection).unwrap();
    connection.execute_batch("ROLLBACK TO change_schema; RELEASE change_schema; CREATE TRIGGER must_observe AFTER INSERT ON target BEGIN SELECT NEW.value; END").unwrap();
    assert_eq!(SchemaVersions::read(&connection).unwrap(), abandoned);
    assert!(!guard.can_prepare(&connection).unwrap());
    connection.execute_batch("DROP TRIGGER must_observe; SAVEPOINT temporary; CREATE TEMP TRIGGER temp_observer AFTER INSERT ON main.target BEGIN SELECT NEW.value; END").unwrap();
    assert!(!guard.can_prepare(&connection).unwrap());
    connection
        .execute_batch("ROLLBACK TO temporary; RELEASE temporary")
        .unwrap();
    assert!(guard.can_prepare(&connection).unwrap());
}

#[test]
fn event_guard_observes_external_schema_changes_in_the_current_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("schema.sqlite");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE target(value INTEGER)")
        .unwrap();
    let guard = installed_guard(&connection);
    let writer = Connection::open(&path).unwrap();
    let transaction = connection.unchecked_transaction().unwrap();
    assert!(guard.can_prepare(&transaction).unwrap());
    writer
        .execute_batch(
            "CREATE TRIGGER external_observer AFTER INSERT ON target BEGIN SELECT NEW.value; END",
        )
        .unwrap();
    assert!(guard.can_prepare(&transaction).unwrap());
    transaction.commit().unwrap();
    assert!(!guard.can_prepare(&connection).unwrap());
    writer
        .execute_batch("DROP TRIGGER external_observer")
        .unwrap();
    assert!(guard.can_prepare(&connection).unwrap());
}

#[test]
fn event_guard_does_not_trust_an_initial_custom_trigger() {
    let connection = Connection::open_in_memory().unwrap();
    connection.execute_batch("CREATE TABLE target(value INTEGER); CREATE TEMP TRIGGER custom_insert_observer AFTER INSERT ON main.target BEGIN SELECT NEW.value; END").unwrap();
    let guard = installed_guard(&connection);
    assert!(guard.installed.is_none());
    assert!(!guard.can_prepare(&connection).unwrap());
    connection
        .execute_batch("DROP TRIGGER custom_insert_observer")
        .unwrap();
    assert!(guard.can_prepare(&connection).unwrap());
}
