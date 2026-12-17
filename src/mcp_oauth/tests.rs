use super::*;
use axum::{
    Json, Router,
    extract::Form,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Clone, Default)]
pub(crate) struct Provider {
    refresh: Arc<AtomicUsize>,
    revoked: Arc<AtomicUsize>,
}

pub(crate) async fn provider() -> (String, Provider) {
    provider_with_gates(None, None).await
}

#[derive(Default, Clone)]
struct ProviderGate {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

async fn provider_with_gates(
    gate: Option<ProviderGate>,
    refresh: Option<ProviderGate>,
) -> (String, Provider) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let resource = format!("{base}/mcp");
    let counters = Provider::default();
    let count = counters.clone();
    let document = json!({"resource":resource,"authorization_servers":[base]});
    let metadata = json!({"issuer":base,"authorization_endpoint":format!("{base}/authorize"),
        "token_endpoint":format!("{base}/token"),"registration_endpoint":format!("{base}/register"),
        "revocation_endpoint":format!("{base}/revoke"),"response_types_supported":["code"],
        "code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"]});
    let router=Router::new()
        .route("/mcp",post(async |headers:http::HeaderMap|{
            match headers.get(http::header::AUTHORIZATION).and_then(|value|value.to_str().ok()){
                Some("Bearer access-first")=>(http::StatusCode::UNAUTHORIZED,[(http::header::WWW_AUTHENTICATE,"Bearer error=\"invalid_token\"")]),
                Some("Bearer access-next")=>(http::StatusCode::ACCEPTED,[(http::header::WWW_AUTHENTICATE,"Bearer")]),
                _=>panic!("missing or unexpected bearer credential")
            }
        }))
        .route("/.well-known/oauth-protected-resource/mcp",get(async move|| {
            if let Some(gate) = gate {
                gate.entered.notify_one();
                gate.release.notified().await;
            }
            Json(document)
        }))
        .route("/.well-known/oauth-authorization-server",get(async move||Json(metadata)))
        .route("/register",post(async |Json(input):Json<Value>|{
            assert_eq!(input["token_endpoint_auth_method"],"none");
            Json(json!({"client_id":"rustx-test","redirect_uris":input["redirect_uris"]}))
        }))
        .route("/token",post(async move |Form(fields):Form<HashMap<String,String>>|{
            if fields["grant_type"]=="refresh_token" {
                if let Some(gate) = refresh {
                    gate.entered.notify_one();
                    gate.release.notified().await;
                }
                count.refresh.fetch_add(1,Ordering::SeqCst);
                if fields["refresh_token"]!="refresh-first"{
                    return (http::StatusCode::BAD_REQUEST,Json(json!({"error":"invalid_grant"})))
                }
                return (http::StatusCode::OK,Json(json!({"access_token":"access-next","refresh_token":"refresh-next","token_type":"Bearer","expires_in":3600})))
            }
            assert!(fields.contains_key("code_verifier"));
            assert_eq!(fields["code"],"auth-code");
            (http::StatusCode::OK,Json(json!({"access_token":"access-first","refresh_token":"refresh-first","token_type":"Bearer","expires_in":3600})))
        }))
        .route("/revoke",post(async move |Form(fields):Form<HashMap<String,String>>|{
            assert!(matches!(fields["token"].as_str(), "access-first" | "refresh-first" | "refresh-next" | "access-next"));
            count.revoked.fetch_add(1,Ordering::SeqCst);
            http::StatusCode::OK
        }));
    tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    });
    (resource, counters)
}

fn grant(home: &Path, url: &str) -> Grant {
    Grant::for_owner(home, "notes", url, "grant", None)
}

async fn start(login: &Login, grant: &Grant) -> (String, String) {
    let result = login
        .run(
            grant,
            OauthAction::Begin {
                client_id: None,
                scopes: vec![],
            },
        )
        .await
        .unwrap();
    let Outcome::Login { url, flow } = result else {
        panic!("{result:?}")
    };
    let url = url::Url::parse(&url).unwrap();
    let fields: HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(fields["code_challenge_method"], "S256");
    (
        flow,
        format!(
            "{}?code=auth-code&state={}",
            fields["redirect_uri"], fields["state"]
        ),
    )
}
pub(crate) async fn authorize(grant: &Grant, remote: bool) {
    let login = Login::default();
    let (flow, redirect) = start(&login, grant).await;
    if remote {
        assert_eq!(
            login
                .run(
                    grant,
                    OauthAction::Redirect {
                        flow: flow.clone(),
                        redirect
                    }
                )
                .await
                .unwrap(),
            Outcome::Received
        );
    } else {
        assert!(reqwest::get(redirect).await.unwrap().status().is_success());
    }
    let outcome = login
        .run(grant, OauthAction::Finish { flow })
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Connected);
    assert!(
        !serde_json::to_string(&outcome)
            .unwrap()
            .contains("access-first")
    );
}
async fn expire(grant: &Grant) {
    let (account, mut saved) = grant.account().await.unwrap().load().await.unwrap();
    saved.as_mut().unwrap().credentials.token_received_at = Some(1);
    account.commit(saved, false).await.unwrap();
}
#[tokio::test]
async fn loopback_and_pasted_login_restart_rotation_rejection_and_revocation() {
    let home = private_home();
    let (url, counters) = provider().await;
    authorize(&grant(home.path(), &url), false).await;
    let resumed = grant(home.path(), &url);
    assert_eq!(resumed.token().await.unwrap(), "access-first");
    expire(&resumed).await;
    let mut sessions = tokio::task::JoinSet::new();
    for _ in 0..12 {
        let fresh = grant(home.path(), &url);
        sessions.spawn(async move { fresh.token().await });
    }
    while let Some(result) = sessions.join_next().await {
        assert_eq!(result.unwrap().unwrap(), "access-next");
    }
    assert_eq!(counters.refresh.load(Ordering::SeqCst), 1);
    expire(&resumed).await;
    assert_eq!(resumed.token().await, Err(Outcome::Expired));
    authorize(&resumed, true).await;
    assert_eq!(resumed.disconnect().await, Ok(Outcome::Disconnected));
    assert_eq!(counters.revoked.load(Ordering::SeqCst), 2);
    assert_eq!(resumed.token().await, Err(Outcome::Disconnected));
    let text = fs::read_to_string(home.path().join("rustx/credentials/mcp-auth.json")).unwrap();
    assert!(!text.contains("refresh-first") && !text.contains("access-first"));
}
#[tokio::test]
async fn cancel_and_late_callback_cannot_restore_access() {
    let home = private_home();
    let (url, _) = provider().await;
    let target = grant(home.path(), &url);
    let login = Login::default();
    let (flow, redirect) = start(&login, &target).await;
    login
        .run(&target, OauthAction::Cancel { flow: flow.clone() })
        .await
        .unwrap();
    assert_eq!(
        login
            .run(&target, OauthAction::Redirect { flow, redirect })
            .await,
        Err(Outcome::Expired)
    );
    let (flow, redirect) = start(&login, &target).await;
    target.disconnect().await.unwrap();
    login
        .run(
            &target,
            OauthAction::Redirect {
                flow: flow.clone(),
                redirect,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        login.run(&target, OauthAction::Finish { flow }).await,
        Err(Outcome::Expired)
    );
    assert_eq!(target.token().await, Err(Outcome::Disconnected));
}
#[tokio::test]
async fn file_permissions_links_and_corruption_fail_closed() {
    let home = private_home();
    let target = grant(home.path(), "https://example.org/mcp");
    target.disconnect().await.unwrap();
    let dir = home.path().join("rustx/credentials");
    let path = dir.join("mcp-auth.json");
    assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(target.token().await, Err(Outcome::StorageUnavailable));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&path, "{").unwrap();
    assert_eq!(target.disconnect().await, Err(Outcome::StorageCorrupt));
    assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    fs::rename(&path, dir.join("other")).unwrap();
    symlink("other", &path).unwrap();
    assert_eq!(target.token().await, Err(Outcome::StorageUnavailable));
    fs::remove_file(&path).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(target.token().await, Err(Outcome::StorageUnavailable));
}
#[test]
fn callback_is_pinned_and_rejects_duplicate_parameters() {
    let base = "http://127.0.0.1:1234/callback";
    for addr in [
        "http://127.0.0.1:1235/callback?state=s&code=c",
        "http://127.0.0.1:1234/callback?state=s&code=a&code=b",
        "http://127.0.0.1:1234/callback?state=x&code=a",
    ] {
        assert!(parse_redirect(addr, base, "s").is_err());
    }
}

fn private_home() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

#[tokio::test]
async fn different_owners_overrides_and_late_rejections_are_isolated() {
    let home = private_home();
    let (url, _) = provider().await;
    let global = grant(home.path(), &url);
    authorize(&global, true).await;
    let workspace =
        |owner: &[u8]| Grant::for_owner(home.path(), "notes", &url, "grant", Some(owner));
    let first = workspace(b"local/workspace1");
    assert_eq!(first.token().await, Err(Outcome::Disconnected));
    authorize(&first, true).await;
    for other in [
        workspace(b"local/workspace2"),
        workspace(b"remote/workspace1"),
        grant(home.path(), &format!("{url}2")),
        Grant::for_owner(home.path(), "copy", &url, "grant", None),
    ] {
        assert_eq!(other.token().await, Err(Outcome::Disconnected));
    }
    first.reject("access-first").await.unwrap();
    assert_eq!(first.token().await.unwrap(), "access-next");
    first.reject("access-first").await.unwrap();
    assert_eq!(first.token().await.unwrap(), "access-next");
    assert_eq!(global.token().await.unwrap(), "access-first");
    let login = Login::default();
    let (flow, redirect) = start(&login, &first).await;
    login.close();
    assert_eq!(
        login
            .handle(first.clone(), OauthAction::Redirect { flow, redirect })
            .await,
        Outcome::Expired
    );
    assert_eq!(first.token().await.unwrap(), "access-next");
}

#[tokio::test]
async fn process_restart_and_abnormal_exit() {
    const VAR: &str = "RUSTX_MCP_TEST_HOME";
    if let Some(path) = std::env::var_os(VAR) {
        let account = grant(
            Path::new(&path),
            &std::env::var("RUSTX_MCP_TEST_URL").unwrap(),
        );
        assert_eq!(account.token().await.unwrap(), "access-first");
        let _lock = account.account().await.unwrap();
        std::process::exit(27);
    }
    let home = private_home();
    let (url, _) = provider().await;
    let account = grant(home.path(), &url);
    authorize(&account, false).await;
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "mcp_oauth::tests::process_restart_and_abnormal_exit",
        ])
        .env(VAR, home.path())
        .env("RUSTX_MCP_TEST_URL", &url)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(27));
    assert_eq!(account.token().await.unwrap(), "access-first");
    let path = home.path().join("rustx/credentials");
    let before = fs::read(path.join("mcp-auth.json")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(account.disconnect().await, Err(Outcome::StorageUnavailable));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(before, fs::read(path.join("mcp-auth.json")).unwrap());
}

#[tokio::test]
async fn presentation_edit_preserves_sign_in_but_destination_change_and_deletion_retire_it() {
    let home = private_home();
    let (url, _) = provider().await;
    let grant = "41cfeff8-6113-41d6-8fed-01dd066d9024";
    assert!(!valid("https://example.org/$TENANT/api", grant));
    let id = crate::runtime::identity::McpServerId::new("notes");
    let target = Grant::new(home.path(), "notes", &url, grant, None).unwrap();
    let source =
        format!("[mcp_servers.notes]\nurl='{url}'\nauth={{kind='oauth',grant='{grant}'}}\n");
    let updated = format!("{source}description='my notes'\n");
    let other = source.replace("/mcp", "/other");
    authorize(&target, true).await;
    retire_changed(
        home.path(),
        &id,
        Some(source.as_bytes()),
        Some(updated.as_bytes()),
        None,
    )
    .unwrap();
    assert_eq!(target.token().await.unwrap(), "access-first");
    retire_changed(
        home.path(),
        &id,
        Some(updated.as_bytes()),
        Some(other.as_bytes()),
        None,
    )
    .unwrap();
    assert_eq!(target.token().await, Err(Outcome::Disconnected));
    authorize(&target, false).await;
    retire_changed(home.path(), &id, Some(source.as_bytes()), None, None).unwrap();
    assert_eq!(target.token().await, Err(Outcome::Disconnected));
}

#[tokio::test]
async fn publication_failure_does_not_replace_last_good_document() {
    let home = private_home();
    let target = grant(home.path(), "https://example.org/mcp");
    target.disconnect().await.unwrap();
    let dir = home.path().join("rustx/credentials");
    let path = dir.join("mcp-auth.json");
    let before = fs::read(&path).unwrap();
    let account = target.account().await.unwrap();
    fs::create_dir(dir.join(".mcp-auth.tmp")).unwrap();
    assert_eq!(
        account.commit(None, true).await,
        Err(Outcome::StorageWriteFailed)
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::remove_dir(dir.join(".mcp-auth.tmp")).unwrap();
    fs::write(dir.join(".mcp-auth.tmp"), b"interrupted").unwrap();
    fs::set_permissions(dir.join(".mcp-auth.tmp"), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(!target.has_entry().await.unwrap());
    assert!(!dir.join(".mcp-auth.tmp").exists());
}

#[tokio::test]
async fn http_runtime_attaches_current_token_and_does_not_replay_rejected_requests() {
    use rmcp::transport::streamable_http_client::{StreamableHttpClient, StreamableHttpError};
    let home = private_home();
    let (url, counters) = provider().await;
    let target = grant(home.path(), &url);
    authorize(&target, true).await;
    let (mut client, _) = crate::tools::mcp::streamable_http::McpHttpClient::new().unwrap();
    let credentials = crate::credentials::SourceCredentials::default();
    client.oauth = Some((target.clone(), credentials.oauth_redactions.clone()));
    let send = || {
        client.post_message(
            Arc::from(url.as_str()),
            serde_json::from_value(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
                .unwrap(),
            None,
            None,
            HashMap::new(),
        )
    };
    assert!(matches!(
        send().await,
        Err(StreamableHttpError::AuthRequired(_))
    ));
    assert_eq!(counters.refresh.load(Ordering::SeqCst), 0);
    send().await.unwrap();
    assert_eq!(
        credentials.redact("access-first/access-next"),
        "<redacted>/<redacted>"
    );
    assert!(!format!("{credentials:?}").contains("access-"));
    assert!(
        !serde_json::to_string(&credentials)
            .unwrap()
            .contains("access-")
    );
    assert_eq!(counters.refresh.load(Ordering::SeqCst), 1);
    target.disconnect().await.unwrap();
    assert!(send().await.is_err());
}

#[tokio::test]
async fn shared_product_directory_keeps_its_mode_and_rejects_substituted_credentials() {
    let home = private_home();
    let product = home.path().join("rustx");
    fs::create_dir(&product).unwrap();
    fs::set_permissions(&product, fs::Permissions::from_mode(0o775)).unwrap();
    let (url, _) = provider().await;
    let account = grant(home.path(), &url);
    authorize(&account, true).await;
    assert_eq!(account.token().await.unwrap(), "access-first");
    let dir = product.join("credentials");
    assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
    let saved = product.join("saved");
    fs::rename(&dir, &saved).unwrap();
    symlink(&saved, &dir).unwrap();
    assert_eq!(account.token().await, Err(Outcome::StorageUnavailable));
    fs::remove_file(&dir).unwrap();
    fs::rename(&saved, &dir).unwrap();
    account.disconnect().await.unwrap();
    assert_eq!(fs::metadata(product).unwrap().mode() & 0o777, 0o775);
}

#[tokio::test]
async fn stale_setup_cannot_displace_a_newer_login() {
    let home = private_home();
    let gate = ProviderGate::default();
    let (slow, _) = provider_with_gates(Some(gate.clone()), None).await;
    let (fast, _) = provider().await;
    let a = grant(home.path(), &slow);
    let b = grant(home.path(), &fast);
    let login = Login::default();
    let first = login.run(
        &a,
        OauthAction::Begin {
            client_id: None,
            scopes: vec![],
        },
    );
    tokio::pin!(first);
    tokio::select! {
        result = &mut first => panic!("discovery did not wait: {result:?}"),
        () = gate.entered.notified() => {}
    }
    let (flow, redirect) = start(&login, &b).await;
    let finish = login.run(&b, OauthAction::Finish { flow: flow.clone() });
    tokio::pin!(finish);
    assert!(futures_util::poll!(&mut finish).is_pending());
    gate.release.notify_one();
    let stale = first.await;
    assert_eq!(
        login
            .run(&b, OauthAction::Redirect { flow, redirect })
            .await,
        Ok(Outcome::Received)
    );
    assert_eq!(finish.await, Ok(Outcome::Connected));
    assert_eq!(stale, Err(Outcome::Expired));
    assert_eq!(b.token().await.unwrap(), "access-first");
    assert!(!a.has_entry().await.unwrap());
}

#[tokio::test]
async fn retiring_unused_grants_leaves_no_per_grant_state() {
    let home = private_home();
    let (url, _) = provider().await;
    let target = grant(home.path(), &url);
    let login = Login::default();
    let (flow, redirect) = start(&login, &target).await;
    target.retire().unwrap();
    let dir = home.path().join("rustx/credentials");
    let before = fs::read_dir(&dir).unwrap().count();
    for i in 0..64 {
        Grant::for_owner(home.path(), "notes", &url, &i.to_string(), None)
            .retire()
            .unwrap();
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), before);
    let records: Value =
        serde_json::from_slice(&fs::read(dir.join("mcp-auth.json")).unwrap()).unwrap();
    assert_eq!(records["revisions"], json!({}));
    assert_eq!(records["entries"], json!({}));
    let other = Login::default();
    let _next = start(&other, &target).await;
    login
        .run(
            &target,
            OauthAction::Redirect {
                flow: flow.clone(),
                redirect,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        login.run(&target, OauthAction::Finish { flow }).await,
        Err(Outcome::Expired)
    );
    assert!(!target.has_entry().await.unwrap());
}

pub(crate) async fn gated_refresh(
    home: &Path,
    target: &Grant,
) -> (
    Grant,
    Arc<tokio::sync::Notify>,
    tokio::task::JoinHandle<Result<String>>,
) {
    let gate = ProviderGate::default();
    let (url, _) = provider_with_gates(None, Some(gate.clone())).await;
    let account = (0..65536)
        .map(|i| Grant::for_owner(home, "slow", &url, &i.to_string(), None))
        .find(|candidate| candidate.key[..2] == target.key[..2])
        .unwrap();
    authorize(&account, true).await;
    expire(&account).await;
    let slow = account.clone();
    let refresh = tokio::spawn(async move { slow.token().await });
    gate.entered.notified().await;
    (account, gate.release, refresh)
}

#[tokio::test]
async fn retired_account_rejects_a_refresh_that_already_started() {
    let home = private_home();
    let other = grant(home.path(), "https://example.org/mcp");
    let (account, release, refresh) = gated_refresh(home.path(), &other).await;
    let retired = account.clone();
    let task = tokio::task::spawn_blocking(move || retired.retire());
    let result = timeout(Duration::from_secs(3), task).await;
    release.notify_one();
    result.unwrap().unwrap().unwrap();
    assert_eq!(refresh.await.unwrap(), Err(Outcome::Expired));
    assert!(!account.has_entry().await.unwrap());
}
