#!/bin/sh
set -eu

requested_uid="${UNICRON_UID:-1000}"
requested_gid="${UNICRON_GID:-1000}"
data_dir="${NATS_DATA_DIR:-/data}"
case "${requested_uid}:${requested_gid}" in
    *[!0-9:]*|:*|*:|*:*:*)
        echo "Invalid UNICRON_UID/UNICRON_GID: ${requested_uid}:${requested_gid}" >&2
        exit 1
        ;;
esac

if [ "$requested_uid" = 0 ]; then
    echo "UNICRON_UID=0 is not supported: nats-entrypoint requires a non-root UID (set UNICRON_UID/UNICRON_GID to the host runtime user)" >&2
    exit 1
fi

if [ "$(id -u)" = 0 ]; then
    mkdir -p "$data_dir"
    # The dedicated natsdata volume belongs only to NATS. Former root-running
    # NATS containers left root-owned JetStream files that the configured
    # runtime user cannot reopen, so migrate ownership before dropping
    # privileges. Host bind mounts are never chowned.
    chown -R "${requested_uid}:${requested_gid}" "$data_dir"
    exec setpriv --reuid "$requested_uid" --regid "$requested_gid" \
        --clear-groups -- "$@"
fi

exec "$@"
