using Workerd = import "/workerd/workerd.capnp";
const smoke :Workerd.Config = (
  services = [(name = "apcore", worker = (
    modules = [(name = "worker.mjs", esModule = embed "worker.bundle.mjs")],
    compatibilityDate = "2025-08-01"
  ))],
  sockets = [(name = "http", address = "127.0.0.1:49188", http = (), service = "apcore")]
);
