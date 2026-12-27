import assert from "node:assert/strict";
import test from "node:test";

import { runtimeIdentity } from "../runtime-identity.ts";

test("uses runner identity for unset or empty overrides", () => {
  assert.deepEqual(runtimeIdentity({}, 1234, 2345), {
    UNICRON_UID: "1234",
    UNICRON_GID: "2345",
  });
  assert.deepEqual(runtimeIdentity({ UNICRON_UID: "", UNICRON_GID: "" }, 1234, 2345), {
    UNICRON_UID: "1234",
    UNICRON_GID: "2345",
  });
});

test("preserves explicit non-zero identity overrides", () => {
  assert.deepEqual(runtimeIdentity({ UNICRON_UID: "4321", UNICRON_GID: "5432" }, 1234, 2345), {
    UNICRON_UID: "4321",
    UNICRON_GID: "5432",
  });
  assert.deepEqual(runtimeIdentity({ UNICRON_UID: "4321" }, 1234, 2345), {
    UNICRON_UID: "4321",
    UNICRON_GID: "2345",
  });
});

test("never yields UID or GID zero", () => {
  assert.deepEqual(runtimeIdentity({}, 0, 0), {
    UNICRON_UID: "1000",
    UNICRON_GID: "1000",
  });
  assert.deepEqual(runtimeIdentity({ UNICRON_GID: "2000" }, 0, 0), {
    UNICRON_UID: "1000",
    UNICRON_GID: "2000",
  });
  assert.deepEqual(runtimeIdentity({ UNICRON_UID: "0", UNICRON_GID: "4321" }, 1234, 2345), {
    UNICRON_UID: "1000",
    UNICRON_GID: "4321",
  });
  assert.deepEqual(runtimeIdentity({ UNICRON_UID: "1234", UNICRON_GID: "0" }, 2345, 3456), {
    UNICRON_UID: "1234",
    UNICRON_GID: "1234",
  });
  assert.deepEqual(runtimeIdentity({ UNICRON_UID: "0", UNICRON_GID: "0" }, 1234, 2345), {
    UNICRON_UID: "1000",
    UNICRON_GID: "1000",
  });
});
