use super::{McpCatalogSnapshot, SourceExposure, SourcePolicyDocument, catalog_contract};
use crate::tools::mcp::{CanonicalMcpTool, McpDiscoveryOutcome, McpNegotiatedCapabilities};
use std::sync::Arc;

fn snapshot(size: usize) -> Arc<McpCatalogSnapshot> {
    let tools = (0..size).map(|i| {
        let declaration: rmcp::model::Tool = serde_json::from_value(serde_json::json!({
             "name": format!("lookup_{i:04}"),
             "description":"Look up a record.",
             "inputSchema":{"type":"object","properties":{"key":{"type":"string"},"limit":{"type":"integer"}},"required":["key","limit"]},
             "outputSchema":{"type":"object","properties":{"records":{"type":"array","items":{"type":"string"}}}}
        })).unwrap();
        CanonicalMcpTool::try_from(declaration).unwrap()
    }).collect();
    McpCatalogSnapshot::new(Arc::new(McpDiscoveryOutcome {
        tools,
        instructions: None,
        capabilities: McpNegotiatedCapabilities {
            tools: true,
            resources: false,
        },
        server: crate::tools::mcp::catalog::McpServerDisplay::default(),
    }))
}

#[test]
fn filtered_catalog_contract_stays_local_to_the_policy_and_snapshot() {
    let catalog = snapshot(3);
    let all = SourcePolicyDocument::DIRECT_ALL;
    let mut restricted = all.clone();
    restricted
        .tool_exposure
        .insert("lookup_0002".into(), SourceExposure::Disabled);
    let subset = catalog_contract(&snapshot(2), &all);
    assert_eq!(catalog_contract(&catalog, &restricted), subset);
    let full = catalog_contract(&catalog, &all);
    assert_ne!(full, subset);
    assert_eq!(catalog_contract(&catalog, &restricted), subset);
    assert_eq!(catalog_contract(&catalog, &all), full);
    let mut code_only = all;
    code_only.restrict_to_code();
    assert_eq!(catalog_contract(&catalog, &code_only), full);
}

fn cpu() -> i64 {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    time.tv_sec * 1_000_000_000 + time.tv_nsec
}

#[test]
#[ignore = "manual catalog contract measurement"]
fn measure_catalog_preparation() {
    for tools in [50, 200, 1000] {
        let all = SourcePolicyDocument::DIRECT_ALL;
        let mut restricted = all.clone();
        restricted
            .tool_exposure
            .insert("lookup_0000".into(), SourceExposure::Disabled);
        for sample in -1..5 {
            let source = snapshot(tools);
            let mut reference = None;
            for (phase, policy) in [
                ("cold", &all),
                ("warm", &all),
                ("subset", &restricted),
                ("restored", &all),
            ] {
                let start = std::time::Instant::now();
                let thread = cpu();
                let contract = catalog_contract(&source, policy);
                let cpu_ns = cpu() - thread;
                let wall_ns = start.elapsed().as_nanos();
                let same = reference.get_or_insert_with(|| contract.clone()) == &contract;
                assert_eq!(same, phase != "subset");
                println!(
                    "catalog {}",
                    serde_json::json!({"tools":tools,"sample":sample,"phase":phase,"wall_ns":wall_ns,"cpu_ns":cpu_ns,"contract":contract})
                );
            }
        }
    }
}

#[test]
#[ignore = "manual catalog clone measurement"]
fn measure_catalog_clone() {
    for tools in [50, 200, 1000] {
        let source = snapshot(tools);
        for sample in -1..5 {
            let start = std::time::Instant::now();
            let thread = cpu();
            let copy = std::hint::black_box(&source.discovery.tools).clone();
            let cpu_ns = cpu() - thread;
            let wall_ns = start.elapsed().as_nanos();
            assert_eq!(copy, source.discovery.tools);
            println!(
                "catalog {}",
                serde_json::json!({"tools":tools,"sample":sample,"phase":"clone","wall_ns":wall_ns,"cpu_ns":cpu_ns})
            );
        }
    }
}
