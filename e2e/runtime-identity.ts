export function runtimeIdentity(
  env: NodeJS.ProcessEnv,
  uid = process.getuid?.() ?? 1000,
  gid = process.getgid?.() ?? 1000,
) {
  return {
    UNICRON_UID: env.UNICRON_UID || String(uid),
    UNICRON_GID: env.UNICRON_GID || String(gid),
  };
}
