//! Versioned registration preserves declared dependency metadata.

use std::collections::HashMap;

use serde_json::{json, Value};

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::module::Module;
use apcore::registry::registry::Registry;

struct StubModule;

#[async_trait::async_trait]
impl Module for StubModule {
    fn description(&self) -> &'static str {
        "stub module for registration metadata tests"
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

#[tokio::test]
async fn four_arg_register_metadata_dependencies_survive_registration() {
    let registry = Registry::new();
    let module_id = "executor.alpha";
    let dependency_id = "executor.zulu";
    registry
        .register_versioned(dependency_id, Box::new(StubModule), None, None)
        .expect("register dependency");

    let metadata = HashMap::from([(
        "dependencies".to_owned(),
        json!([{"module_id": dependency_id}]),
    )]);
    registry
        .register_versioned(module_id, Box::new(StubModule), None, Some(metadata))
        .expect("register module with dependency metadata");
    let descriptor = registry
        .get_definition(module_id)
        .expect("lookup succeeds")
        .expect("module is registered");

    assert_eq!(descriptor.dependencies.len(), 1);
    assert_eq!(descriptor.dependencies[0].module_id, dependency_id);
}
