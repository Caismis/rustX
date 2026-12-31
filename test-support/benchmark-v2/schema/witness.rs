#[test]
fn malformed_questionnaire_field() {
    let tool = registration();
    let mut input = serde_json::json!({"questions": [{
        "question": "Which file should open?",
        "header": "File",
        "options": [
            {"label": "First", "description": "Open the older file"},
            {"label": "Last", "description": "Open the newer file"}
        ],
        "multi_select": false
    }]});
    if tool.definition.name == "ask_user_question" {
        input["questions"][0]["id"] = serde_json::json!("file");
    }
    let normalized = (tool.normalizer)(&input).unwrap();
    assert_eq!(normalized["questions"][0]["multi_select"], false);
    eprintln!("QUESTION accepted=true");

    let marker = "questionnaire-marker-472";
    input["questions"][0]["multi_select"] = serde_json::json!(marker);
    let error = (tool.normalizer)(&input).unwrap_err();
    let path = error.contains("questions[0].multi_select");
    let echoed = error.contains(marker);
    eprintln!("QUESTION rejected=true path={path} echoed={echoed}");
    assert!(path && !echoed, "expected safe, field-specific feedback");
}
