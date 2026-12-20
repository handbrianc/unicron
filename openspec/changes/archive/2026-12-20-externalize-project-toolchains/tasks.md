# Tasks

- [x] 1.1 Keep the app image stack-agnostic: do not bake JDK/Maven or other
      application-project SDKs into `Dockerfile`; note the contract in the
      runtime-stage comments.
- [x] 1.2 Make the Compose app's `OPENCODE_BASE_URL` overridable from the
      environment and map `host.docker.internal` to the host.
- [x] 1.3 Document the host-toolchain and project-image routes in `README.md`
      and update the OpenSpec context.
- [x] 1.4 Rebuild the app image and verify it has no JDK/Maven baked in, while
      a host-provided toolchain remains usable for the HelloWorld Maven build
      and tests.
