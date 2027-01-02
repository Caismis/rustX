use serde::Serialize;
use serde_json::Value;

#[test]
fn safe_integer_proof_defers_wide_native_values_and_ambiguous_keys() {
    #[derive(Serialize, schemars::JsonSchema)]
    struct Native {
        count: u64,
    }
    #[derive(Serialize, schemars::JsonSchema)]
    struct Constrained {
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        count: u64,
    }
    #[derive(Serialize, schemars::JsonSchema)]
    struct Signed {
        count: i64,
    }
    let wide = Native { count: u64::MAX };
    assert_eq!(
        rustx_observation::preflight::bounded_fit(&wide, 4096),
        Some(true)
    );
    assert_eq!(
        rustx_observation::preflight::bounded_safe_integer_fit(&wide, 4096),
        Some(false)
    );
    assert!(crate::observation::bounded::structural_value(&wide).is_some());
    assert!(
        crate::observation::bounded::structural_value(&Constrained { count: u64::MAX }).is_none()
    );
    for count in [i64::MIN, i64::MAX] {
        let value = Signed { count };
        assert_eq!(
            rustx_observation::preflight::bounded_safe_integer_fit(&value, 4096),
            Some(false)
        );
        assert!(crate::observation::bounded::structural_value(&value).is_none());
    }
    assert_eq!(
        rustx_observation::preflight::bounded_safe_integer_fit(
            &serde_json::json!({"wide": u64::MAX}),
            4096
        ),
        Some(false)
    );
    let ambiguous = std::collections::BTreeMap::from([((1_u8, 2_u8), 3_u8)]);
    assert_eq!(
        rustx_observation::preflight::bounded_safe_integer_fit(&ambiguous, 4096),
        None
    );
}

#[test]
fn t11_t14_t20_ordered_schema_properties_preserve_complete_checkpoint_bytes_and_admission() {
    let mut checkpoint = crate::session_view::projection::LiveProjection::new(
        crate::runtime::identity::ConversationId::new("conv_77621431-ad5b-7155-9eca-9f21014c0bc9"),
        Vec::new(),
        serde_json::from_value::<crate::observation::capability_source::CapabilityView>(
            serde_json::json!({"revision":1}),
        )
        .unwrap(),
        None,
    )
    .checkpoint_candidate()
    .unwrap();
    checkpoint.read_cut.through = u64::MAX;
    checkpoint.cursor = crate::session_view::ViewCursor::new(u64::MAX);
    checkpoint
        .read_cut
        .domain_revisions
        .insert("trace".into(), u64::MAX);
    let schema = rustx_observation::structural_json::schema_root::<
        crate::session_view::checkpoint::ViewCheckpoint,
    >();
    let expected =
        rustx_observation::structural_json::property_encoding(&checkpoint, &schema, true);
    let (_, old_fallbacks) =
        rustx_observation::structural_json::PROPERTY_WORK.with(std::cell::Cell::get);
    let actual = rustx_observation::structural_json::property_encoding(&checkpoint, &schema, false);
    let (ordered, fallbacks) =
        rustx_observation::structural_json::PROPERTY_WORK.with(std::cell::Cell::get);
    assert_eq!(actual, expected);
    assert!(ordered > 100 && fallbacks < old_fallbacks);
    let value: Value = serde_json::from_slice(actual.0.as_ref().unwrap()).unwrap();
    assert_eq!(value["read_cut"]["through"], u64::MAX.to_string());
    assert_eq!(value["cursor"], u64::MAX.to_string());
    assert_eq!(
        value["read_cut"]["domain_revisions"]["trace"],
        u64::MAX.to_string()
    );
}
