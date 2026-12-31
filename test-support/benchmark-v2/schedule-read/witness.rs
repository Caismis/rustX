#[test]
fn reopen_schedule_read_only() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scheduled.sqlite");
    let (_, binding, clock) = fixture();
    let id = binding.conversation_id.clone();
    let writer = SqliteConversationStore::open(id.clone(), &path).unwrap();
    let schedule = create(&writer, &binding, &clock, "reopen", after());
    let summary = writer.schedule_summary().unwrap();
    assert_eq!(summary.enabled, 1);
    drop(writer);

    let scope = Arc::new(crate::sqlite::schedule_read::ScheduleReadScope::default());
    let reader = SqliteConversationStore::open_schedule_reader(id, &path, &scope).unwrap();
    assert_eq!(reader.schedule_summary().unwrap(), summary);
    assert_eq!(
        reader.schedule_get(&schedule.id).unwrap().unwrap(),
        schedule
    );
    let connection = reader.lock().unwrap();
    assert!(connection.is_readonly(rusqlite::MAIN_DB).unwrap());
    let temporary: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_temp_schema)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    eprintln!("SCHEDULE read_only=true summary=true item=true temporary={temporary}");
}
