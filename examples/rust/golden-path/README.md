# Rust Golden Path

`verify.rs` registers a compiled `ModulePack` and shares its executor with the
Rust MCP adapter in `apcore-kit::mcp`. The integration test authenticates an
MCP caller with a fixture credential and checks tool discovery, direct and
protocol execution, input validation, post-validation
denial, audit intent, and the canonical arguments reviewed by final approval.

The Kit repository's Core Candidate workflow runs this test against the selected
Core crate with its `macros` feature and the published macro dependency pinned
by the Core manifest.
