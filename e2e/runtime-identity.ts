export function runtimeIdentity(
  env: NodeJS.ProcessEnv,
  uid = process.getuid?.() ?? 1000,
  gid = process.getgid?.() ?? 1000,
) {
  let resolvedUid = env.UNICRON_UID || String(uid);
  let resolvedGid = env.UNICRON_GID || String(gid);
  if (Number(resolvedUid) === 0) {
    resolvedUid = "1000";
  }
  if (Number(resolvedGid) === 0) {
    resolvedGid = Number(resolvedUid) === 0 ? "1000" : resolvedUid;
  }
  return {
    UNICRON_UID: resolvedUid,
    UNICRON_GID: resolvedGid,
  };
}
