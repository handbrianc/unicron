# Tasks

- [x] 1.1 Reorder bootstrap to run `codegraph init --yes` before
      `codegraph install` and the `oh-my-opencode-slim` plugin registration,
      updating the module docs, pending-creation step order, and tests.
- [x] 1.2 Run workspace tests, clippy, and fmt checks.
- [x] 1.3 Rebuild and restart the Compose app image, create a `HelloWorld`
      project through the API, and confirm bootstrap completes without the
      `database is locked` failure and the project binds with a `.codegraph`
      index.
