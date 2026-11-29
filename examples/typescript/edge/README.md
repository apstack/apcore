# APCore on Cloudflare Workers

This Worker bundles the default `apcore-js` entry with browser package
conditions. It registers a module and exercises the in-memory executor with an
ACL. The `workerd` configuration uses a loopback socket and the standard Web
APIs available to Workers.

Use a locally built `apcore-js` tarball. In this directory, install the tarball
and the example tools, then bundle and start the Worker.

```sh
npm install --no-save --no-package-lock "$APCORE_JS_TARBALL" @sinclair/typebox esbuild workerd
npx esbuild worker.mjs --bundle --platform=browser --format=esm --outfile=worker.bundle.mjs
npx workerd serve config.capnp
```

In a separate terminal, the root path returns `{"result":42}`. `/denied`
returns `{"code":"ACL_DENIED"}` and `/invalid` returns
`{"code":"SCHEMA_VALIDATION_ERROR"}`.

```sh
curl -sS http://127.0.0.1:49188/
curl -sS http://127.0.0.1:49188/denied
curl -sS http://127.0.0.1:49188/invalid
```
