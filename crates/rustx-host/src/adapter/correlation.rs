use rustx_model::adapter::correlation::Plan;

pub(super) fn request_plan(
    request: &rustx_model::types::ModelRequest,
    boundary: Option<usize>,
) -> Result<Plan, String> {
    #[cfg(feature = "issue-387-profile")]
    let _profile = rustx_model::adapter::profile::phase(
        rustx_model::adapter::profile::Phase::RequestCorrelation,
    );
    let mut cache = super::cache::lock(&request.messages);
    rustx_model::adapter::correlation::prepare_plan(&mut cache.correlation, request, boundary)
}
