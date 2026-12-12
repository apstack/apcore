use apcore::capability::AccessHint;
use apcore::acl_provider::AccessDecision;
use apcore::{AclProvider, Context};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct TestAccessProvider {
    pub access: &'static str,
    pub approval_required: bool,
}

impl TestAccessProvider {
    pub fn new(access: &'static str, approval_required: bool) -> Self {
        Self {
            access,
            approval_required,
        }
    }
}

impl AclProvider for TestAccessProvider {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn check_access(
        &self,
        _caller_id: Option<&str>,
        _target_id: &str,
        _context: Option<&Context<Value>>,
        _inputs: Option<&Value>,
    ) -> AccessDecision {
        AccessDecision::new(self.access, self.approval_required, None, "test decision")
    }

    fn evaluate_visibility(
        &self,
        _caller_id: Option<&str>,
        _target_id: &str,
        _context: Option<&Context<Value>>,
    ) -> Option<AccessHint> {
        (self.access == "allow").then_some(if self.approval_required {
            AccessHint::RequiresApproval
        } else {
            AccessHint::Allowed
        })
    }
}
