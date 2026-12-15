---
description: "Run governed Core module calls in the background using APCore Kit runtime."
---

# Async Task Management

!!! info "0.35 Architecture Transition"
    `AsyncTaskManager` and task storage are part of APCore Kit runtime. For the earlier Core task manager, see the [v0.34.1 Async Task Management page](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/async-tasks.md). See the [migration ledger](../spec/0.35-migration-ledger.md) for the package mapping.

Kit's `AsyncTaskManager` takes an assembled executor and returns a task ID for each accepted submission. It owns concurrency and capacity limits, task status and results, optional task storage, and retention. Each execution still enters the Core executor through its governed call path. See the [Kit Runtime Specification](https://apcore-kit.apstack.org/spec/runtime/).

## Assemble a task manager

Give the manager the application's configured executor. Node applications import the runtime subpath. Rust hosts enable Kit's `runtime` feature. See the [Core executor](./core-executor.md) for provider assembly.

=== "Python"
    ```python
    from apcore import Executor
    from apcore_kit.runtime import AsyncTaskManager

    def task_manager(executor: Executor) -> AsyncTaskManager:
        return AsyncTaskManager(executor, max_concurrent=10, max_tasks=1_000)
    ```

=== "TypeScript"
    ```typescript
    import type { Executor } from "apcore-js";
    import { AsyncTaskManager } from "apcore-kit/runtime";

    function taskManager(executor: Executor): AsyncTaskManager {
      return new AsyncTaskManager(executor, { maxConcurrent: 10, maxTasks: 1_000 });
    }
    ```

=== "Rust"
    ```rust
    use std::sync::Arc;

    use apcore::Executor;
    use apcore_kit::runtime::AsyncTaskManager;

    fn task_manager(executor: Arc<Executor>) -> AsyncTaskManager {
        AsyncTaskManager::new(executor, 10, 1_000)
    }
    ```

## Cancellation

Use the manager's cancellation operation for background work identified by a task ID. Core propagates cancellation to the invocation through its child `CancelToken`. See [Core cancellation](./cancellation.md) and the [Kit task state machine](https://apcore-kit.apstack.org/spec/runtime/#2-task-state-machine).

## Task storage

A host can configure a `TaskStore` for task records. The manager defines the record and retention contracts. The Core executor continues to own dispatch, cancellation, and outcome audit regardless of the task store. See the [Kit task record](https://apcore-kit.apstack.org/spec/runtime/#3-task-record).
