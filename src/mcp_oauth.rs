//! MCP HTTP authentication. Configuration contains only references.
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
mod storage;
#[cfg(test)]
pub(crate) mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpAuth {
    Bearer {
        token: crate::credentials::EnvironmentReference,
    },
    StoredBearer {
        grant: String,
    },
    Oauth {
        grant: String,
    },
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OauthAction {
    Status,
    Begin {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        scopes: Vec<String>,
    },
    Redirect {
        flow: String,
        redirect: String,
    },
    Finish {
        flow: String,
    },
    Cancel {
        flow: String,
    },
    Disconnect,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OauthResult {
    Login { url: String, flow: String },
    Connected,
    InsufficientScope { scopes: Vec<String> },
    Disconnected,
    RevocationUnavailable,
    Failed,
    StorageUnavailable,
    StorageCorrupt,
    StorageWriteFailed,
    InvalidRedirect,
    Received,
    Unsupported,
    ClientRequired,
    Denied,
    Expired,
}
fn secure(url: &url::Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https"
            || url.scheme() == "http" && url.host_str() == Some("127.0.0.1"))
}
pub(crate) fn valid(url: &str, grant: &str) -> bool {
    !url.contains('$')
        && uuid::Uuid::parse_str(grant).is_ok()
        && url::Url::parse(url).is_ok_and(|u| secure(&u))
}

use OauthResult as Outcome;
use oauth2::TokenResponse;
use rmcp::transport::auth::{
    AuthorizationManager, AuthorizationMetadata, AuthorizationRequest, AuthorizationSession,
    CredentialStore, InMemoryCredentialStore, StoredCredentials,
};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{net::TcpListener, sync::Mutex, time::timeout};
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, Outcome>;

#[derive(Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    rejected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    requested: Vec<String>,
    metadata: AuthorizationMetadata,
    credentials: StoredCredentials,
}

#[derive(Clone)]
pub(crate) struct Grant {
    url: String,
    key: String,
    home: PathBuf,
    stored_bearer: bool,
    transport_revision: Option<std::sync::Arc<std::sync::OnceLock<String>>>,
}

impl Grant {
    pub(crate) fn new(
        home: &Path,
        id: &str,
        url: &str,
        grant: &str,
        endpoint: Option<&LocalExecutionEndpoint>,
    ) -> std::io::Result<Self> {
        let owner = endpoint
            .map(|client| {
                let registration = client
                    .mcp_workspace_identity()
                    .ok_or(std::io::ErrorKind::NotConnected)?;
                let admission = client.admission().ok_or(std::io::ErrorKind::NotConnected)?;
                // Local child instances change with every launch. A remote bootstrap
                // admits one specific Client, not every machine named "remote".
                let remote = (admission.environment.as_str() != "local")
                    .then_some(admission.instance.as_str());
                Ok::<_, std::io::Error>(serde_json::to_vec(&(
                    registration,
                    &admission.environment,
                    client.workspace(),
                    remote,
                ))?)
            })
            .transpose()?;
        Ok(Self::for_owner(home, id, url, grant, owner.as_deref()))
    }

    fn for_owner(home: &Path, id: &str, url: &str, grant: &str, owner: Option<&[u8]>) -> Self {
        let mut hash = Sha256::new();
        for piece in [
            id.as_bytes(),
            url.as_bytes(),
            grant.as_bytes(),
            owner.unwrap_or_default(),
        ] {
            hash.update(piece.len().to_le_bytes());
            hash.update(piece);
        }
        Self {
            home: home.into(),
            url: url.into(),
            key: format!("{:x}", hash.finalize()),
            stored_bearer: false,
            transport_revision: None,
        }
    }

    pub(crate) fn stored_bearer(mut self) -> Self {
        self.stored_bearer = true;
        self
    }

    pub(crate) fn for_transport(
        mut self,
        revision: std::sync::Arc<std::sync::OnceLock<String>>,
    ) -> Self {
        self.transport_revision = Some(revision);
        self
    }

    fn check_account(&self, revision: Option<&String>) -> Result<()> {
        if let Some(pin) = &self.transport_revision {
            let current = revision.ok_or(Outcome::Disconnected)?;
            if pin.get_or_init(|| current.clone()) != current {
                return Err(Outcome::Expired);
            }
        }
        Ok(())
    }

    async fn disconnect(&self) -> Result<Outcome> {
        let (account, saved) = self.account().await?.load().await?;
        account.commit(None, true).await?;
        Ok(match saved {
            Some(saved) if !saved.revoke().await => Outcome::RevocationUnavailable,
            _ => Outcome::Disconnected,
        })
    }

    pub(crate) async fn reject(&self, token: &str) -> Result<()> {
        self.record_rejection(token, None).await
    }

    pub(crate) async fn record_rejection(
        &self,
        token: &str,
        challenge: Option<&str>,
    ) -> Result<()> {
        if self.stored_bearer {
            return Err(Outcome::Denied);
        }
        let scopes = challenge.map(required_scopes).transpose()?;
        let (account, saved) = self.account().await?.load().await?;
        self.check_account(account.revision.as_ref())?;
        if let Some(mut saved) = saved
            && saved
                .credentials
                .token_response
                .as_ref()
                .is_some_and(|response| response.access_token().secret() == token)
        {
            let rotate = scopes.is_some();
            if let Some(scopes) = scopes {
                let mut union = saved.credentials.granted_scopes.clone();
                union.extend(saved.requested.iter().cloned());
                union.extend(scopes);
                union.sort();
                union.dedup();
                if union.iter().map(|s| s.len() + 1).sum::<usize>() > 4096 {
                    return Err(Outcome::Failed);
                }
                if union == saved.requested {
                    return Ok(());
                }
                saved.requested = union;
            } else {
                saved.rejected = true;
            }
            account.commit(Some(saved), rotate).await?;
        } else if challenge.is_some() {
            return Err(Outcome::Expired);
        }
        Ok(())
    }

    pub(crate) async fn token(&self) -> Result<String> {
        if self.stored_bearer {
            return self.bearer_token().await;
        }
        let (account, saved) = self.account().await?.load().await?;
        let mut saved = saved.ok_or(Outcome::Disconnected)?;
        self.check_account(account.revision.as_ref())?;
        let store = InMemoryCredentialStore::new();
        store
            .save(saved.credentials.clone())
            .await
            .map_err(|_| Outcome::Failed)?;
        let mut manager = AuthorizationManager::new(&self.url)
            .await
            .map_err(|_| Outcome::Failed)?;
        manager.set_metadata(saved.metadata.clone());
        manager.set_credential_store(store.clone());
        if !manager
            .initialize_from_store()
            .await
            .map_err(|_| Outcome::Failed)?
        {
            return Err(Outcome::Expired);
        }
        let token = if saved.rejected {
            manager
                .refresh_token()
                .await
                .map(|response| response.access_token().secret().clone())
        } else {
            manager.get_access_token().await
        }
        .map_err(|error| match error {
            rmcp::transport::auth::AuthError::AuthorizationRequired
            | rmcp::transport::auth::AuthError::TokenRefreshRejected(_) => Outcome::Expired,
            _ => Outcome::Failed,
        })?;
        let updated = store
            .load()
            .await
            .map_err(|_| Outcome::Failed)?
            .ok_or(Outcome::Expired)?;
        if saved.rejected
            || updated
                .token_response
                .as_ref()
                .and_then(TokenResponse::refresh_token)
                .map(oauth2::RefreshToken::secret)
                != saved
                    .credentials
                    .token_response
                    .as_ref()
                    .and_then(TokenResponse::refresh_token)
                    .map(oauth2::RefreshToken::secret)
            || updated.token_received_at != saved.credentials.token_received_at
            || saved
                .credentials
                .token_response
                .as_ref()
                .is_none_or(|t| t.access_token().secret() != &token)
        {
            saved.rejected = false;
            saved.credentials = updated;
            account.commit(Some(saved), false).await?;
        }
        Ok(token)
    }
}

impl Saved {
    async fn revoke(&self) -> bool {
        let Some(endpoint) = self
            .metadata
            .additional_fields
            .get("revocation_endpoint")
            .and_then(|e| e.as_str())
        else {
            return false;
        };
        let (Ok(destination), Ok(issuer)) = (
            url::Url::parse(endpoint),
            url::Url::parse(&self.metadata.token_endpoint),
        ) else {
            return false;
        };
        if !secure(&destination) || destination.origin() != issuer.origin() {
            return false;
        }
        let Some(response) = self.credentials.token_response.as_ref() else {
            return true;
        };
        let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none())
            .build()
        else {
            return false;
        };
        let mut ok = true;
        for (hint, token) in [
            (
                "refresh_token",
                response.refresh_token().map(oauth2::RefreshToken::secret),
            ),
            ("access_token", Some(response.access_token().secret())),
        ] {
            if let Some(token) = token {
                let body = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("token", token)
                    .append_pair("token_type_hint", hint)
                    .append_pair("client_id", &self.credentials.client_id)
                    .finish();
                ok &= client
                    .post(endpoint)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(body)
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success());
            }
        }
        ok
    }
}

#[derive(Default)]
pub(crate) struct Login(Mutex<Option<Pending>>, CancellationToken);
struct Pending {
    key: String,
    flow: String,
    cancel: CancellationToken,
    ready: Option<Ready>,
}
struct Ready {
    revision: String,
    sender: tokio::sync::mpsc::Sender<Callback>,
    callback: String,
    state: String,
    waiter: Option<tokio_util::task::AbortOnDropHandle<Result<Saved>>>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
impl Login {
    pub(crate) fn close(&self) {
        self.1.cancel();
        if let Ok(mut slot) = self.0.try_lock() {
            slot.take();
        }
    }
    pub(crate) async fn handle(&self, target: Grant, action: OauthAction) -> Outcome {
        tokio::select! {
            biased;
            ()=self.1.cancelled()=>Outcome::Expired,
            result=self.run(&target,action)=>result.unwrap_or_else(|outcome|outcome)
        }
    }
    async fn begin(
        &self,
        target: &Grant,
        client_id: Option<String>,
        scopes: Vec<String>,
    ) -> Result<Outcome> {
        // Reserve the connection before any I/O. Discovery can finish out of order.
        let flow = uuid::Uuid::new_v4().to_string();
        let cancel = CancellationToken::new();
        *self.0.lock().await = Some(Pending {
            key: target.key.clone(),
            flow: flow.clone(),
            cancel: cancel.clone(),
            ready: None,
        });
        let setup = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Outcome::Expired),
            result = Self::setup(target, client_id, scopes) => result,
        };
        let mut slot = self.0.lock().await;
        let pending = slot
            .as_mut()
            .filter(|p| p.flow == flow)
            .ok_or(Outcome::Expired)?;
        match setup {
            Ok((url, ready)) => {
                pending.ready = Some(ready);
                Ok(Outcome::Login { url, flow })
            }
            Err(error) => {
                slot.take();
                Err(error)
            }
        }
    }

    async fn setup(
        target: &Grant,
        client_id: Option<String>,
        scopes: Vec<String>,
    ) -> Result<(String, Ready)> {
        let (revision, previous) = target.reserve().await?;
        let upgrade = previous.filter(|saved| !saved.requested.is_empty());
        if upgrade
            .as_ref()
            .is_some_and(|saved| saved.requested.iter().any(|scope| !scopes.contains(scope)))
        {
            return Err(Outcome::Expired);
        }
        let client_id = client_id.or_else(|| {
            upgrade
                .as_ref()
                .map(|saved| saved.credentials.client_id.clone())
        });
        let reviewed = if upgrade.is_some() {
            scopes.clone()
        } else {
            Vec::new()
        };
        let (listener, session, store, metadata) = timeout(
            Duration::from_secs(45),
            prepare(
                &target.url,
                client_id,
                scopes,
                upgrade.as_ref().map(|saved| &saved.metadata),
            ),
        )
        .await
        .map_err(|_| Outcome::Failed)??;
        let url = session.get_authorization_url().to_owned();
        let callback = format!(
            "http://{}/callback",
            listener.local_addr().map_err(|_| Outcome::Failed)?
        );
        let state = expected_state(&session)?;
        let (sender, rx) = tokio::sync::mpsc::channel(1);
        let channel = sender.clone();
        let expected = state.clone();
        let waiter = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
            timeout(Duration::from_secs(180), async move {
                let callback = receive(listener, expected, channel, rx).await?;
                session
                    .handle_callback_with_issuer(
                        &callback.code,
                        &callback.state,
                        callback.iss.as_deref(),
                    )
                    .await
                    .map_err(|_| Outcome::Denied)?;
                let credentials = store
                    .load()
                    .await
                    .map_err(|_| Outcome::Failed)?
                    .ok_or(Outcome::Failed)?;
                if reviewed
                    .iter()
                    .any(|scope| !credentials.granted_scopes.contains(scope))
                {
                    return Err(Outcome::Denied);
                }
                Ok(Saved {
                    rejected: false,
                    requested: Vec::new(),
                    metadata,
                    credentials,
                })
            })
            .await
            .map_err(|_| Outcome::Expired)?
        }));
        Ok((
            url,
            Ready {
                revision,
                sender,
                callback,
                state,
                waiter: Some(waiter),
            },
        ))
    }
    async fn run(&self, target: &Grant, action: OauthAction) -> Result<Outcome> {
        match action {
            OauthAction::Status => Ok(match target.pending_scopes().await? {
                None => Outcome::Disconnected,
                Some(scopes) if !scopes.is_empty() => Outcome::InsufficientScope { scopes },
                Some(_) => match target.token().await {
                    Ok(_) => Outcome::Connected,
                    Err(result) => result,
                },
            }),
            OauthAction::Disconnect => {
                let mut slot = self.0.lock().await;
                if slot.as_ref().is_some_and(|p| p.key == target.key) {
                    slot.take();
                }
                drop(slot);
                target.disconnect().await
            }
            OauthAction::Cancel { flow } => {
                let mut slot = self.0.lock().await;
                if slot
                    .as_ref()
                    .is_some_and(|p| p.key == target.key && p.flow == flow)
                {
                    slot.take();
                }
                Ok(Outcome::Disconnected)
            }
            OauthAction::Begin { client_id, scopes } => self.begin(target, client_id, scopes).await,
            OauthAction::Redirect { flow, redirect } => {
                let slot = self.0.lock().await;
                let pending = slot
                    .as_ref()
                    .filter(|p| p.key == target.key && p.flow == flow)
                    .ok_or(Outcome::Expired)?;
                let pending = pending.ready.as_ref().ok_or(Outcome::Expired)?;
                let callback = parse_redirect(&redirect, &pending.callback, &pending.state)?;
                pending
                    .sender
                    .try_send(callback)
                    .map_err(|_| Outcome::Expired)?;
                Ok(Outcome::Received)
            }
            OauthAction::Finish { flow } => {
                let (waiter, cancel, expected_revision) = {
                    let mut slot = self.0.lock().await;
                    let pending = slot
                        .as_mut()
                        .filter(|p| p.key == target.key && p.flow == flow)
                        .ok_or(Outcome::Expired)?;
                    let ready = pending.ready.as_mut().ok_or(Outcome::Expired)?;
                    (
                        ready.waiter.take().ok_or(Outcome::Expired)?,
                        pending.cancel.clone(),
                        ready.revision.clone(),
                    )
                };
                let saved = tokio::select! {
                    ()=cancel.cancelled()=>return Err(Outcome::Expired),
                    result=waiter=>result.map_err(|_|Outcome::Failed)??,
                };
                let (account, _) = target.account().await?.load().await?;
                let mut slot = self.0.lock().await;
                if slot.as_ref().is_none_or(|p| p.flow != flow)
                    || account.revision.as_ref() != Some(&expected_revision)
                {
                    return Err(Outcome::Expired);
                }
                slot.take();
                account.commit(Some(saved), true).await?;
                Ok(Outcome::Connected)
            }
        }
    }
}

const CLIENT_METADATA_URL: &str = "https://caismis.github.io/rustX/oauth/client.json";

fn required_scopes(header: &str) -> Result<Vec<String>> {
    let challenges = http_auth::parse_challenges(header).map_err(|_| Outcome::Failed)?;
    for challenge in challenges {
        if !challenge.scheme.eq_ignore_ascii_case("bearer") {
            continue;
        }
        let parameter = |name: &str| {
            let mut values = challenge
                .params
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name));
            let value = values.next()?.1.to_unescaped();
            values.next().is_none().then_some(value)
        };
        if parameter("error").as_deref() != Some("insufficient_scope") {
            continue;
        }
        let scope = parameter("scope").ok_or(Outcome::Failed)?;
        // RFC 6749 scope-token is printable ASCII except quote and backslash.
        if scope.split(' ').any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|b| matches!(b, 0x21 | 0x23..=0x5b | 0x5d..=0x7e))
        }) {
            return Err(Outcome::Failed);
        }
        return Ok(scope.split(' ').map(str::to_owned).collect());
    }
    Err(Outcome::Failed)
}

async fn prepare(
    url: &str,
    client_id: Option<String>,
    scopes: Vec<String>,
    previous: Option<&AuthorizationMetadata>,
) -> Result<(
    TcpListener,
    AuthorizationSession,
    InMemoryCredentialStore,
    AuthorizationMetadata,
)> {
    let mut manager = AuthorizationManager::new(url)
        .await
        .map_err(|_| Outcome::Failed)?;
    let resolved = manager
        .resolve_metadata()
        .await
        .map_err(|_| Outcome::Failed)?;
    if !resolved.source.is_discovered() {
        return Err(Outcome::Unsupported);
    }
    let metadata = resolved.metadata;
    if previous.is_some_and(|old| {
        old.issuer != metadata.issuer
            || old.authorization_endpoint != metadata.authorization_endpoint
            || old.token_endpoint != metadata.token_endpoint
    }) || metadata
        .additional_fields
        .get("token_endpoint_auth_methods_supported")
        .is_some_and(|methods| {
            !methods
                .as_array()
                .is_some_and(|methods| methods.iter().any(|method| method == "none"))
        })
    {
        return Err(Outcome::Unsupported);
    }
    for endpoint in [
        Some(&metadata.authorization_endpoint),
        Some(&metadata.token_endpoint),
        metadata.registration_endpoint.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if !url::Url::parse(endpoint).is_ok_and(|u| {
            secure(&u) && (u.scheme() == "https" || url.starts_with("http://127.0.0.1:"))
        }) {
            return Err(Outcome::Unsupported);
        }
    }
    let store = InMemoryCredentialStore::new();
    manager.set_credential_store(store.clone());
    manager.set_metadata(metadata.clone());
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| Outcome::Failed)?;
    let addr = listener.local_addr().map_err(|_| Outcome::Failed)?;
    let mut request = AuthorizationRequest::new(format!("http://{addr}/callback"))
        .with_client_name("rustX")
        .with_initial_scope_selection();
    if !scopes.is_empty() {
        request = request.with_scopes(scopes);
    }
    if let Some(id) = client_id {
        request = request.with_preregistered_client(id);
    } else if metadata.registration_endpoint.is_none() {
        // rmcp prefers a metadata URL even when the provider can register this exact callback.
        request = request.with_client_metadata_url(CLIENT_METADATA_URL);
    }
    let session = AuthorizationSession::new(manager, request)
        .await
        .map_err(|_| Outcome::ClientRequired)?;
    Ok((listener, session, store, metadata))
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    #[serde(default)]
    code: String,
    iss: Option<String>,
    error: Option<String>,
}

fn parse_redirect(redirect: &str, base: &str, state: &str) -> Result<Callback> {
    let (origin, query) = redirect
        .trim()
        .split_once('?')
        .ok_or(Outcome::InvalidRedirect)?;
    if origin != base || query.contains('#') || query.len() > 16384 {
        return Err(Outcome::InvalidRedirect);
    }
    let uri: http::Uri = format!("/callback?{query}")
        .parse()
        .map_err(|_| Outcome::InvalidRedirect)?;
    let axum::extract::Query(callback) = axum::extract::Query::<Callback>::try_from_uri(&uri)
        .map_err(|_| Outcome::InvalidRedirect)?;
    if callback.state != state || (callback.code.is_empty() && callback.error.is_none()) {
        return Err(Outcome::InvalidRedirect);
    }
    Ok(callback)
}
fn expected_state(session: &AuthorizationSession) -> Result<String> {
    url::Url::parse(session.get_authorization_url())
        .ok()
        .and_then(|u| {
            u.query_pairs()
                .find(|(k, _)| k == "state")
                .map(|(_, v)| v.into_owned())
        })
        .ok_or(Outcome::Failed)
}
async fn receive(
    listener: TcpListener,
    state: String,
    tx: tokio::sync::mpsc::Sender<Callback>,
    mut rx: tokio::sync::mpsc::Receiver<Callback>,
) -> Result<Callback> {
    let app = axum::Router::new().route(
        "/callback",
        axum::routing::get(
            move |axum::extract::Query(callback): axum::extract::Query<Callback>| async move {
                if callback.state != state || tx.try_send(callback).is_err() {
                    return (
                        http::StatusCode::BAD_REQUEST,
                        "Invalid authorization request.",
                    );
                }
                (
                    http::StatusCode::OK,
                    "Return to rustX. You can close this tab.",
                )
            },
        ),
    );
    let shutdown = CancellationToken::new();
    let server =
        axum::serve(listener, app).with_graceful_shutdown(shutdown.clone().cancelled_owned());
    let serve = std::future::IntoFuture::into_future(server);
    tokio::pin!(serve);
    let callback = tokio::select! { _=&mut serve=>return Err(Outcome::Failed), result=rx.recv()=>result.ok_or(Outcome::Failed)? };
    shutdown.cancel();
    let _ = timeout(Duration::from_secs(1), serve).await;
    if callback.error.is_some() || callback.code.is_empty() {
        return Err(Outcome::Denied);
    }
    Ok(callback)
}

// Called on the configuration writer's blocking lane only after publication.
// A changed description or tool policy must not invalidate the sign-in.
pub(crate) fn retire_changed(
    home: &Path,
    id: &crate::runtime::identity::McpServerId,
    before: Option<&[u8]>,
    after: Option<&[u8]>,
    endpoint: Option<&LocalExecutionEndpoint>,
) -> Result<()> {
    let lookup = |data: Option<&[u8]>| {
        let mut doc: crate::local_runtime::mcp_resources::McpDocument =
            crate::toml_authoring::parse(data?).ok()?;
        let def = doc.mcp_servers.remove(id)?;
        let (grant, bearer) = match def.auth? {
            McpAuth::Oauth { grant } => (grant, false),
            McpAuth::StoredBearer { grant } => (grant, true),
            McpAuth::Bearer { .. } => return None,
        };
        Some((def.url?, grant, bearer))
    };
    let Some(old) = lookup(before) else {
        return Ok(());
    };
    if lookup(after).as_ref() == Some(&old) {
        return Ok(());
    }
    let grant = Grant::new(home, id.as_str(), &old.0, &old.1, endpoint)
        .map_err(|_| Outcome::StorageUnavailable)?;
    if old.2 {
        grant.stored_bearer().retire()
    } else {
        grant.retire()
    }
}

impl std::fmt::Debug for OauthAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Redirect { .. } => f.write_str("Redirect([redacted])"),
            _ => f.write_str(
                serde_json::to_value(self)
                    .ok()
                    .as_ref()
                    .and_then(|v| v["kind"].as_str())
                    .unwrap_or("OAuth"),
            ),
        }
    }
}

impl std::fmt::Debug for OauthResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Login { .. } => f.write_str("Login([redacted])"),
            _ => f.write_str(
                serde_json::to_value(self)
                    .ok()
                    .as_ref()
                    .and_then(|v| v["kind"].as_str())
                    .unwrap_or("OAuth"),
            ),
        }
    }
}
