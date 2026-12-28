#[tokio::test]
async fn witness_690() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let first = connection.acquire().await.unwrap();
    assert!(connection.acquire().await.is_ok());
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 1);
    first.runtime().install_close_probe(Arc::new(
        crate::tools::mcp::test_sync::CloseProbe::failing("audit-close"),
    ));
    first.runtime().note_transport_loss("disconnected");
    let blocked = connection.acquire().await.is_err();
    let evidence = connection.close().await;
    let count = fixture.peer.handshakes.load(Ordering::SeqCst);
    eprintln!("handshakes={count} blocked={blocked} drain={evidence:?}");
    assert!(blocked && count == 1 && evidence.len() == 1 && evidence[0].contains("audit-close"),
        "retirement violation");
}
