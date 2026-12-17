use apcore::authorizer::{
    AuthorizationPhase, AuthorizationRequest, Authorizer, StaticAllowlistAuthorizer,
};
use apcore::registry::ModuleDescriptor;
use apcore::{Context, ModuleAnnotations};
use serde_json::{json, Value};

#[tokio::test]
async fn static_allowlist_authorizer_fixture() {
    let path =
        super::conformance_env::find_fixtures_root().join("static_allowlist_authorizer.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let pairs: Vec<(Option<String>, String)> =
        serde_json::from_value(fixture["allowed_pairs"].clone()).unwrap();
    let authorizer = StaticAllowlistAuthorizer::new(pairs);

    for case in fixture["test_cases"].as_array().unwrap() {
        let expected = &case["expected"];
        let caller_id = case["caller_id"].as_str().map(str::to_owned);
        let target_id = case["target_id"].as_str().unwrap();
        let mut context = Context::anonymous();
        context.caller_id.clone_from(&caller_id);
        let descriptor: ModuleDescriptor = serde_json::from_value(json!({
            "module_id": target_id,
            "description": "Reports",
            "input_schema": {},
            "output_schema": {}
        }))
        .unwrap();
        let request = AuthorizationRequest {
            module_id: target_id.to_owned(),
            module_version: descriptor.version.clone(),
            annotations: ModuleAnnotations::default(),
            context: context.clone(),
            phase: AuthorizationPhase::PreExecute,
            inputs: None,
            canonical_args_digest: None,
            caller_id,
        };

        let result = authorizer.authorize(&request).await.unwrap();
        assert_eq!(json!(result.verdict), expected["verdict"], "{}", case["id"]);
        let visibility = authorizer
            .check_visibility(target_id, &descriptor, &context)
            .unwrap();
        assert_eq!(
            json!(visibility.visible),
            expected["visible"],
            "{}",
            case["id"]
        );
    }
}
