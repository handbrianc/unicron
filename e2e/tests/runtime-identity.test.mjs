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

test("preserves explicit identity overrides", () => {
  assert.deepEqual(runtimeIdentity({ UNICRON_UID: "0", UNICRON_GID: "4321" }, 1234, 2345), {
    UNICRON_UID: "0",
    UNICRON_GID: "4321",
  });
});
