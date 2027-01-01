//! Issue #42: the session view model read/update contract.
//!
//! Standalone conversation clients control their in-memory model without
//! reading `rustx.toml`, without rebuilding the runtime, and without
//! inferring "which model is this attempt actually using" from event
//! ordering. It must also never expose a credential.

use super::super::{common, support};
use support::session_view_conformance::one_turn_stop;

use std::sync::Arc;

use rustx::model::invocation::ModelBindingRegistry;
use rustx::model::session::{
    AuxiliaryModelView, SessionModelConfig, SessionModelState, SessionModelView,
};

use rustx::session_view::{ViewCursor, ViewError, ViewHost};
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::UserContentBlock;
use support::fake::{FakeModel, FakeStep};
use support::model::{FixtureModel, MappedAdapterFactory, fixture_catalog_document};
use {
    rustx::model::catalog::{CredentialSourceView, MapCredentialEnvironment, ModelCatalog},
    rustx_declarations::model::catalog::{ModelProfileId, ModelRef, ProviderId},
};
use {
    rustx_declarations::model::protocol::ModelProtocol, rustx_host::adapter::ModelAdapter,
    rustx_model::event::ModelEvent, rustx_transcript::model::finish::ModelFinishReason,
};

fn model_source<T: serde::de::DeserializeOwned + schemars::JsonSchema>(
    attachment: &rustx::session_view::RuntimeAttachment,
    page: &rustx::session_view::checkpoint::CheckpointPage,
    item_offset: u64,
) -> T {
    use base64::Engine as _;
    let mut bytes = Vec::new();
    let mut offset = 0;
    loop {
        let response = attachment.checkpoint_value_read(
            &page.read_cut,
            &page.domain,
            item_offset,
            &Vec::new(),
            offset,
            65_536,
        );
        let Ok(chunk) = response else {
            panic!("same-cut original model bytes: {:?}", response.err());
        };
        assert_eq!(chunk.cut, page.read_cut);
        assert_eq!(chunk.domain, page.domain);
        assert_eq!(chunk.item_offset, item_offset);
        assert_eq!(chunk.path, [] as [std::string::String; 0]);
        assert_eq!(chunk.offset, offset);
        assert_eq!(
            chunk.representation,
            rustx::session_view::checkpoint::CheckpointValueRepresentation::CanonicalJsonV1
        );
        assert!(chunk.bytes_base64.len() <= 87_384);
        let part = base64::engine::general_purpose::STANDARD
            .decode(chunk.bytes_base64)
            .unwrap();
        assert!(part.len() <= 65_536);
        bytes.extend_from_slice(&part);
        assert!(bytes.len() <= 786_432, "finite original model fixture");
        let Some(next) = chunk.next_offset else {
            assert_eq!(bytes.len() as u64, chunk.readable_end);
            break;
        };
        assert!(next > offset);
        assert_eq!(next, bytes.len() as u64);
        offset = next;
    }
    rustx_observation::structural_json::decode(serde_json::from_slice(&bytes).unwrap())
        .expect("exact original native model value")
}

fn model_value(
    attachment: &rustx::session_view::RuntimeAttachment,
    page: &rustx::session_view::checkpoint::CheckpointPage,
) -> SessionModelView {
    assert_eq!(page.domain, "model");
    assert_eq!(page.items.len(), 1);
    assert!(page.next_offset.is_none());
    model_source(attachment, page, page.items[0].offset)
}

pub(super) fn read_model(attachment: &rustx::session_view::RuntimeAttachment) -> SessionModelView {
    model_value(attachment, &attachment.model_get().unwrap())
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CatalogHeader {
    #[serde(flatten)]
    model: rustx::model::catalog::CatalogModelView,
    profile_count: u64,
    profiles_deferred: bool,
}

fn catalog_profiles(
    attachment: &rustx::session_view::RuntimeAttachment,
    cut: &rustx::observation::cut::ViewSources,
    model_offset: u64,
    total: u64,
) -> Vec<rustx::model::catalog::ModelProfileView> {
    let mut profiles = Vec::new();
    let mut offset = 0;
    loop {
        let domain = format!("model_catalog.models.{model_offset}.profiles");
        let response = attachment.checkpoint_page(cut, &domain, offset, 32);
        let Ok(page) = response else {
            panic!("same-cut native profile page: {:?}", response.err())
        };
        assert_eq!(page.read_cut, *cut);
        assert_eq!(page.domain, domain);
        assert_eq!(page.total, total);
        assert!(page.items.len() <= 32);
        for item in &page.items {
            assert_eq!(item.offset, profiles.len() as u64);
            profiles.push(model_source(attachment, &page, item.offset));
        }
        let Some(next) = page.next_offset else {
            assert_eq!(profiles.len() as u64, total);
            return profiles;
        };
        assert!(next > offset);
        assert_eq!(next, profiles.len() as u64);
        offset = next;
    }
}

fn catalog_value(
    attachment: &rustx::session_view::RuntimeAttachment,
    page: &rustx::session_view::checkpoint::CheckpointPage,
) -> rustx::model::catalog::ModelCatalogView {
    assert_eq!(page.domain, "model_catalog.models");
    assert!(
        page.next_offset.is_none(),
        "the small fixture fits one page"
    );
    let models = page
        .items
        .iter()
        .map(|item| {
            let mut header: CatalogHeader = model_source(attachment, page, item.offset);
            assert!(header.model.profiles.len() <= 32);
            assert_eq!(
                header.profiles_deferred,
                (header.model.profiles.len() as u64) < header.profile_count
            );
            if header.profile_count > 0 {
                let frontier = page
                    .collections
                    .iter()
                    .find(|frontier| {
                        frontier.domain == format!("model_catalog.models.{}.profiles", item.offset)
                    })
                    .expect("advertised native profile frontier");
                assert_eq!(frontier.total, header.profile_count);
                assert_eq!(frontier.loaded, 0);
                assert_eq!(frontier.next_offset, Some(0));
                let profiles = catalog_profiles(
                    attachment,
                    &page.read_cut,
                    item.offset,
                    header.profile_count,
                );
                for inline in &header.model.profiles {
                    assert_eq!(
                        profiles.iter().find(|profile| profile.id == inline.id),
                        Some(inline),
                        "the finite header preserves original profile semantics"
                    );
                }
                if !header.profiles_deferred {
                    assert_eq!(header.model.profiles, profiles);
                }
                header.model.profiles = profiles;
            }
            header.model
        })
        .collect();
    rustx::model::catalog::ModelCatalogView { models }
}

const FIXTURE_SECRET: &str = "fixture-key-alpha";

fn fixture_models() -> Vec<FixtureModel> {
    vec![
        FixtureModel::text("alpha/model-a", ModelProtocol::OpenAiChatCompletions)
            .with_context_window(128_000)
            .with_max_output_tokens(4_096)

            .with_profiles("on", serde_json::json!({
                "off": {"maxOutputTokens": 2_048,
                        "requestParams": {"thinking": {"type": "disabled"}, "temperature": 0.2}},
                "on": {"requestParams": {"thinking": {"type": "enabled"}, "temperature": 0.2}}
            }))
            .claiming_input("image"),
        FixtureModel::text("beta/model-b", ModelProtocol::OpenAiChatCompletions)
            .with_context_window(32_000)
            .with_max_output_tokens(2_048),
        FixtureModel::text(
            "summary/summary-model",
            ModelProtocol::OpenAiChatCompletions,
        )
        .with_context_window(16_000)
        .with_max_output_tokens(1_024),
        FixtureModel::text("always/always-on", ModelProtocol::OpenAiChatCompletions)
            .with_context_window(64_000)
            .with_max_output_tokens(512)
            ,
    ]
}

fn model_ref(value: &str) -> ModelRef {
    ModelRef::parse(value).expect("valid fixture reference")
}

fn session_model(scripts: Vec<Vec<FakeStep>>) -> (Arc<FakeModel>, SessionModelState) {
    let handle = Arc::new(FakeModel::new(scripts));
    let adapter: Arc<dyn ModelAdapter> = Arc::clone(&handle) as Arc<dyn ModelAdapter>;
    let factory = MappedAdapterFactory::new(move |_provider: &ProviderId, _protocol| {
        Some(Arc::clone(&adapter))
    });
    let catalog = ModelCatalog::from_document(fixture_catalog_document(&fixture_models()))
        .expect("the fixture catalog validates");
    let resolved = catalog
        .resolve(&MapCredentialEnvironment::default())
        .expect("literal fixture credentials resolve");
    let registry = ModelBindingRegistry::new_with_scripted_adapters(resolved, &factory)
        .expect("bindings resolve");
    let state =
        SessionModelState::new(registry, SessionModelConfig::of(model_ref("alpha/model-a")))
            .expect("the initial selection resolves");
    (handle, state)
}

pub(super) async fn runtime(scripts: Vec<Vec<FakeStep>>) -> (Arc<FakeModel>, ViewHost) {
    let (handle, model) = session_model(scripts);
    let host = support::session_view_fixture::ViewFixture::builder(
        "conv_95b1a03d-ab33-7d8c-98d3-934561e7386b",
    )
    .session_model(model)
    .build()
    .await
    .into_parts()
    .1;
    (handle, host)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn standalone_model_selection_remains_writable_through_host_attachment_and_request() {
    let (provider, host) = runtime(vec![]).await;
    let attachment = host.attach().unwrap();
    let initial_cursor = host.checkpoint().unwrap().cursor;
    let b = SessionModelConfig::of(model_ref("beta/model-b"));
    host.model_set(b.clone()).unwrap();
    assert_eq!(
        model_value(&attachment, &host.model_get().unwrap()).configured,
        b
    );
    let a = SessionModelConfig::of(model_ref("alpha/model-a"));
    attachment.model_set(a.clone()).unwrap();
    assert_eq!(read_model(&attachment).configured, a);
    attachment
        .model_set(b.clone())
        .expect("request model selection");
    assert_eq!(read_model(&attachment).configured, b);
    let checkpoint = host.checkpoint().unwrap();
    assert_eq!(checkpoint.snapshot.model.unwrap().configured, b);
    assert!(checkpoint.cursor > initial_cursor);
    assert_eq!(
        provider.requests(),
        [] as [rustx_model::types::ModelRequest; 0]
    );
    host.shutdown().await.unwrap();
}

use super::{current_view, is_settled};
fn text(value: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(TextBlock {
        text: value.to_owned(),
    })]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_identity_receipt_and_checkpoint_keep_the_redacted_session_model() {
    let (_model, host) = runtime(vec![one_turn_stop()]).await;
    let _attachment = host.attach().expect("attach");

    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("explicit checkpoint read");
    let model = snapshot.model.as_ref().unwrap();
    assert_eq!(model.configured.model, model_ref("alpha/model-a"));
    assert_eq!(
        model.effective.as_ref().unwrap().protocol,
        ModelProtocol::OpenAiChatCompletions
    );
    assert_eq!(model.effective.as_ref().unwrap().context_window, 128_000);
    assert_eq!(model.effective.as_ref().unwrap().max_output_tokens, 4_096);
    assert_eq!(
        model.effective.as_ref().unwrap().profile,
        Some(ModelProfileId::new("on")),
        "the model's declared default profile is selected"
    );
    assert!(matches!(
        model.auxiliary,
        Some(AuxiliaryModelView::Session { .. })
    ));

    assert!(
        model
            .effective
            .as_ref()
            .unwrap()
            .declared_capabilities
            .input_modalities
            .contains(&rustx_model::capabilities::Modality::Image),
        "the catalog claim is preserved for explanation"
    );
    assert!(
        model
            .effective
            .as_ref()
            .unwrap()
            .capabilities
            .input_modalities
            .contains(&rustx_model::capabilities::Modality::Image),
        "declared Image input is admitted by the implemented Chat image path"
    );

    assert_eq!(
        model.effective.as_ref().unwrap().request_params["temperature"],
        serde_json::json!(0.2)
    );
    assert_eq!(
        model.effective.as_ref().unwrap().request_params["thinking"],
        serde_json::json!({"type": "enabled"})
    );

    let serialized = serde_json::to_string(&snapshot).expect("the snapshot serializes");
    assert!(
        !serialized.contains(FIXTURE_SECRET),
        "no credential may appear in the snapshot"
    );
    assert!(!serialized.contains("apiKey") && !serialized.contains("api_key"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_catalog_query_exposes_safe_selectable_models() {
    let (_model, host) = runtime(vec![one_turn_stop()]).await;
    let attachment = host.attach().expect("attach");
    let response = attachment.model_catalog();
    let catalog = catalog_value(&attachment, &response.unwrap());

    let references: Vec<String> = catalog
        .models
        .iter()
        .map(|model| model.model.to_string())
        .collect();
    assert_eq!(
        references,
        vec![
            "alpha/model-a",
            "always/always-on",
            "beta/model-b",
            "summary/summary-model",
        ],
        "every selectable model is listed in deterministic reference order"
    );

    let primary = &catalog.models[0];
    assert_eq!(primary.protocol, ModelProtocol::OpenAiChatCompletions);
    assert_eq!(primary.context_window, 128_000);
    assert_eq!(primary.max_output_tokens, 4_096);
    assert_eq!(primary.default_profile, Some(ModelProfileId::new("on")));
    let profiles: Vec<(String, Option<u32>)> = primary
        .profiles
        .iter()
        .map(|profile| (profile.id.to_string(), profile.max_output_tokens))
        .collect();
    assert_eq!(
        profiles,
        vec![("off".to_owned(), Some(2_048)), ("on".to_owned(), None)],
        "profile identities and output defaults are exposed"
    );
    assert!(
        primary
            .declared_capabilities
            .input_modalities
            .contains(&rustx_model::capabilities::Modality::Image)
            && primary
                .effective_capabilities
                .input_modalities
                .contains(&rustx_model::capabilities::Modality::Image),
        "the view reports both the declared Image intent and effective Chat Image support"
    );
    assert_eq!(primary.credential_source, CredentialSourceView::Literal);

    let serialized = serde_json::to_string(&catalog).expect("the catalog view serializes");
    assert!(!serialized.contains(FIXTURE_SECRET));
    assert!(
        !serialized.contains("baseUrl") && !serialized.contains("base_url"),
        "provider endpoints are not part of the selectable-model contract"
    );
    assert!(
        !serialized.contains("requestParams") && !serialized.contains("compat"),
        "adapter internals and compat objects stay out of the catalog view"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_valid_update_publishes_exactly_one_coherent_change() {
    let (_model, host) = runtime(vec![one_turn_stop()]).await;
    let attachment = host.attach().expect("attach");
    let subscription = attachment
        .subscribe_view(ViewCursor::new(0))
        .expect("subscribe");

    let desired = SessionModelConfig {
        profile: Some(ModelProfileId::new("off")),
        request_params: common::request_params(serde_json::json!({"top_k": 40})),
        max_output_tokens: Some(1_000),
        ..SessionModelConfig::of(model_ref("alpha/model-a"))
    };
    let response = attachment.model_set(desired.clone());
    assert!(response.is_ok(), "{response:?}");
    let model = read_model(&attachment);
    assert_eq!(model.configured, desired);
    assert_eq!(model.effective.as_ref().unwrap().max_output_tokens, 1_000);
    assert_eq!(
        model.effective.as_ref().unwrap().request_params["thinking"],
        serde_json::json!({"type": "disabled"}),
        "the selected profile's parameters replaced the previous profile's"
    );
    assert_eq!(
        model.effective.as_ref().unwrap().request_params["top_k"],
        serde_json::json!(40)
    );
    assert_eq!(
        model.effective.as_ref().unwrap().request_params["temperature"],
        serde_json::json!(0.2),
        "the selected profile is a complete preset under the session overlay"
    );

    let changed = current_view(&subscription, |view| {
        view.snapshot.model.as_ref() == Some(&model)
    })
    .await;
    assert_eq!(changed.snapshot.model.as_ref(), Some(&model));

    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(snapshot.model, Some(model));
    let serialized = serde_json::to_string(&changed).expect("view serializes");
    assert!(!serialized.contains(FIXTURE_SECRET));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn model_get_returns_the_authoritative_session_state() {
    let (_model, host) = runtime(vec![one_turn_stop()]).await;
    let attachment = host.attach().expect("attach");

    let read = || {
        let response = attachment.model_get();
        model_value(&attachment, &response.unwrap())
    };

    let before = read();
    assert_eq!(before.configured.model, model_ref("alpha/model-a"));
    assert_eq!(before.effective.as_ref().unwrap().context_window, 128_000);

    let response = attachment.model_set(SessionModelConfig::of(model_ref("beta/model-b")));
    assert!(response.is_ok(), "{response:?}");

    let after = read();
    assert_eq!(after.configured.model, model_ref("beta/model-b"));
    assert_eq!(
        after.effective.as_ref().unwrap().context_window,
        32_000,
        "the context window follows the selected model"
    );
    assert_eq!(after.effective.as_ref().unwrap().max_output_tokens, 2_048);
    assert_eq!(
        after.effective.as_ref().unwrap().profile,
        None,
        "a model that declares no profiles selects none"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn primary_model_selection_resets_primary_overrides_and_preserves_summary_policy() {
    let (_model, host) = runtime(vec![one_turn_stop()]).await;
    let attachment = host.attach().expect("attach");

    let summary_policy = rustx::model::session::AuxiliaryModelPolicy::Explicit {
        model: model_ref("summary/summary-model"),
        profile: crate::model::AuxiliaryProfileSelection::ModelDefault,
        request_params: common::request_params(serde_json::json!({"summary_tag": "keep"})),
        max_output_tokens: None,
    };
    let initial = SessionModelConfig {
        model: model_ref("alpha/model-a"),
        profile: Some(ModelProfileId::new("off")),
        request_params: common::request_params(serde_json::json!({"top_k": 40})),
        max_output_tokens: Some(1_000),
        auxiliary: summary_policy.clone(),
    };
    let initial_response = attachment.model_set(initial);
    assert!(initial_response.is_ok(), "{initial_response:?}");

    let selected = SessionModelConfig {
        model: model_ref("beta/model-b"),
        profile: None,
        request_params: rustx_declarations::model::request_params::RequestParams::new(),
        max_output_tokens: None,
        auxiliary: summary_policy.clone(),
    };
    let response = attachment.model_set(selected.clone());
    assert!(response.is_ok(), "{response:?}");
    let model = read_model(&attachment);

    assert_eq!(model.configured, selected);
    assert_eq!(
        model.effective.as_ref().unwrap().model,
        model_ref("beta/model-b")
    );
    assert_eq!(model.effective.as_ref().unwrap().profile, None);
    assert_eq!(model.effective.as_ref().unwrap().max_output_tokens, 2_048);
    assert!(model.effective.as_ref().unwrap().request_params.is_empty());
    let Some(AuxiliaryModelView::Explicit { effective: summary }) = model.auxiliary else {
        panic!("the explicit summary policy survives the primary switch");
    };
    assert_eq!(summary.model, model_ref("summary/summary-model"));
    assert_eq!(summary.max_output_tokens, 1024);
    assert_eq!(
        summary.request_params["summary_tag"],
        serde_json::json!("keep")
    );

    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(snapshot.model.as_ref().unwrap().configured, selected);
    assert_eq!(
        snapshot.model.as_ref().unwrap().auxiliary,
        Some(AuxiliaryModelView::Explicit { effective: summary })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_view_lists_a_model_without_synthetic_profiles() {
    let (_model, host) = runtime(vec![one_turn_stop()]).await;
    let attachment = host.attach().expect("attach");
    let response = attachment.model_set(SessionModelConfig::of(model_ref("always/always-on")));
    assert!(response.is_ok(), "{response:?}");
    let model = read_model(&attachment);
    assert_eq!(model.effective.as_ref().unwrap().profile, None);

    let catalog_response = attachment.model_catalog();
    let catalog = catalog_value(&attachment, &catalog_response.unwrap());
    let always_on = catalog
        .models
        .iter()
        .find(|model| model.model == model_ref("always/always-on"))
        .expect("always-on model is listed");
    assert_eq!(
        always_on.profiles,
        [] as [crate::model::catalog::ModelProfileView; 0]
    );
    assert_eq!(always_on.default_profile, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reconnecting_client_recovers_model_state_from_the_snapshot() {
    let (_model, host) = runtime(vec![one_turn_stop()]).await;
    let first = host.attach().expect("attach");
    let desired = SessionModelConfig {
        max_output_tokens: Some(777),
        ..SessionModelConfig::of(model_ref("beta/model-b"))
    };
    assert!(first.model_set(desired.clone()).is_ok());
    drop(first);

    let _second = host.attach().expect("re-attach");
    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("explicit reconnect checkpoint read");
    assert_eq!(snapshot.model.as_ref().unwrap().configured, desired);
    assert_eq!(
        snapshot
            .model
            .as_ref()
            .unwrap()
            .effective
            .as_ref()
            .unwrap()
            .max_output_tokens,
        777
    );
    assert_eq!(
        snapshot
            .model
            .as_ref()
            .unwrap()
            .effective
            .as_ref()
            .unwrap()
            .context_window,
        32_000
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_attempt_view_reports_the_model_it_was_admitted_with() {
    let (_model, host) = runtime(vec![one_turn_stop()]).await;
    let attachment = host.attach().expect("attach");
    let subscription = attachment
        .subscribe_view(ViewCursor::new(0))
        .expect("subscribe");

    assert!(attachment.submit_inbound(text("hello")).await.is_ok());
    current_view(&subscription, is_settled).await;

    assert!(
        attachment
            .model_set(SessionModelConfig::of(model_ref("beta/model-b")))
            .is_ok()
    );

    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(
        snapshot.model.as_ref().unwrap().configured.model,
        model_ref("beta/model-b")
    );
    let attempt = snapshot.attempt.as_ref().expect("the latest attempt");
    assert_eq!(
        attempt.model.as_ref().unwrap().primary.model,
        model_ref("alpha/model-a"),
        "the settled attempt still reports the model it ran with"
    );
    assert!(matches!(
        attempt.model.as_ref().unwrap().summary,
        AuxiliaryModelView::Session { .. }
    ));
}

/// The incremental A -> B invariant, proven from the event stream alone.
///
/// A continuously subscribed client must be able to answer "which model is
/// the running attempt actually using" without another bounded checkpoint read and
/// without inferring anything from ordering. `attempt_started` therefore
/// carries the frozen attempt model:
///
/// ```text
/// session = A ; attempt admitted -> attempt_started(model = A)
/// model_set(B) accepted while the attempt runs
///     -> session_model_changed(B), and no second attempt_started for A
/// next attempt admitted    -> attempt_started(model = B)
/// ```
///
/// Synchronization is the scripted model's park barrier and the observation
/// stream itself; nothing here sleeps.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attempt_started_freezes_the_model_across_a_mid_attempt_switch() {
    let (release, release_rx) = support::fake::model_release();
    let (model, host) = runtime(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::ParkUntilReleased(release_rx),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ],
        one_turn_stop(),
    ])
    .await;
    let attachment = host.attach().expect("attach");
    let subscription = attachment
        .subscribe_view(ViewCursor::new(0))
        .expect("subscribe");

    assert!(attachment.submit_inbound(text("first")).await.is_ok());
    let observed = current_view(&subscription, |view| {
        view.snapshot
            .attempt
            .as_ref()
            .is_some_and(|a| a.model.is_some())
    })
    .await;
    let first = observed.snapshot.attempt.as_ref().unwrap();
    let first_attempt = first.attempt_id.clone().unwrap();
    let first_model = first.model.as_ref().unwrap();
    assert_eq!(
        first_model.primary.model,
        model_ref("alpha/model-a"),
        "the start event carries the model the attempt froze at admission"
    );

    support::session_view_conformance::await_model_parked(&model).await;

    let response = attachment.model_set(SessionModelConfig::of(model_ref("beta/model-b")));
    assert!(response.is_ok(), "live selection commits: {response:?}");
    let changed = current_view(&subscription, |view| {
        view.snapshot.model.as_ref().unwrap().configured.model == model_ref("beta/model-b")
    })
    .await;
    assert_eq!(
        changed
            .snapshot
            .attempt
            .as_ref()
            .unwrap()
            .attempt_id
            .as_ref(),
        Some(&first_attempt)
    );

    let (during, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    let attempt = during.attempt.as_ref().expect("the running attempt");
    assert_eq!(attempt.attempt_id.as_ref(), Some(&first_attempt));
    assert_eq!(
        attempt.model.as_ref().unwrap().primary.model,
        model_ref("alpha/model-a"),
        "desired session model = B, active attempt model = A"
    );
    assert_eq!(
        during.model.as_ref().unwrap().configured.model,
        model_ref("beta/model-b")
    );

    release.send_replace(true);
    current_view(&subscription, is_settled).await;

    assert!(attachment.submit_inbound(text("second")).await.is_ok());
    let next = current_view(&subscription, |view| {
        view.snapshot
            .attempt
            .as_ref()
            .is_some_and(|a| a.attempt_id.as_ref() != Some(&first_attempt) && a.model.is_some())
    })
    .await;
    let second = next.snapshot.attempt.as_ref().unwrap();
    let second_attempt = second.attempt_id.clone().unwrap();
    let second_model = second.model.as_ref().unwrap();
    assert_ne!(second_attempt, first_attempt);
    assert_eq!(
        second_model.primary.model,
        model_ref("beta/model-b"),
        "the next attempt freezes the model the session moved to"
    );
    assert_eq!(second_model.primary.context_window, 32_000);
}

#[tokio::test]
async fn model_set_protected_keys_use_serialization_neutral_diagnostics() {
    let (_model, host) = runtime(vec![]).await;
    let attachment = host.attach().expect("attach");
    let (before, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    for (config, layer) in [
        (
            serde_json::json!({"model": "alpha/model-a", "requestParams": {"messages": []}}),
            "session",
        ),
        (
            serde_json::json!({"model": "alpha/model-a", "auxiliary": {
                "mode": "explicit", "model": "summary/summary-model", "request_params": {"messages": []}
            }}),
            "auxiliary",
        ),
    ] {
        let config: SessionModelConfig =
            rustx_observation::structural_json::decode(config).expect("session view JSON");
        let response = attachment.model_set(config);
        let Err(ViewError::InvalidModelConfiguration { message }) = response else {
            panic!("protected key must fail Session validation: {response:?}");
        };
        assert!(message.contains(layer), "{message}");
        assert!(message.contains("request-parameter overrides"), "{message}");
        assert!(
            message.contains("protected wire key \"messages\""),
            "{message}"
        );
        for spelling in ["request_params", "requestParams", "TOML", "toml"] {
            assert!(!message.contains(spelling), "{message}");
        }
        let (after, _) = host
            .checkpoint()
            .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
            .expect("snapshot");
        assert_eq!(
            before.model, after.model,
            "rejection must not publish model state"
        );
    }
}
