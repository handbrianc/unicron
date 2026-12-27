#!/bin/sh
set -eu

requested_uid="${UNICRON_UID:-1000}"
requested_gid="${UNICRON_GID:-1000}"
pgdata="${PGDATA:-/var/lib/postgresql/data}"
postgres_user="${POSTGRES_USER:-unicron}"
postgres_password="${POSTGRES_PASSWORD:-unicron}"
postgres_db="${POSTGRES_DB:-unicron}"
case "${requested_uid}:${requested_gid}" in
    *[!0-9:]*|:*|*:|*:*:*)
        echo "Invalid UNICRON_UID/UNICRON_GID: ${requested_uid}:${requested_gid}" >&2
        exit 1
        ;;
esac

if [ "$requested_uid" = 0 ]; then
    echo "UNICRON_UID=0 is not supported: postgres-entrypoint requires a non-root UID (set UNICRON_UID/UNICRON_GID to the host runtime user)" >&2
    exit 1
fi

if [ "$(id -u)" = 0 ]; then
    mkdir -p "$pgdata"
    # The dedicated pgdata volume belongs only to PostgreSQL; older images
    # left it owned by their own postgres UID, so fix its ownership before
    # dropping to the configured runtime user.
    chown -R "${requested_uid}:${requested_gid}" "$pgdata"

    passwd_file=/home/unicron/.runtime-passwd
    group_file=/home/unicron/.runtime-group
    awk -F: -v uid="$requested_uid" \
        '$3 != uid && $1 != "unicron" { print }' \
        /etc/passwd.base > "$passwd_file.new"
    printf 'unicron:x:%s:%s:Unicron:/home/unicron:/bin/sh\n' \
        "$requested_uid" "$requested_gid" >> "$passwd_file.new"
    mv "$passwd_file.new" "$passwd_file"
    awk -F: -v gid="$requested_gid" \
        '$3 != gid && $1 != "unicron" { print }' \
        /etc/group.base > "$group_file.new"
    printf 'unicron:x:%s:\n' "$requested_gid" >> "$group_file.new"
    mv "$group_file.new" "$group_file"

    exec setpriv --reuid "$requested_uid" --regid "$requested_gid" \
        --clear-groups -- "$0" "$@"
fi

ensure_pg_hba() {
    # initdb only writes loopback host rules; the Compose app connects over
    # the container network, so allow password-authenticated host connections
    # from any address. Idempotent for existing volumes.
    if ! grep -qx 'host all all all scram-sha-256' "$pgdata/pg_hba.conf"; then
        printf '\nhost all all all scram-sha-256\n' >> "$pgdata/pg_hba.conf"
    fi
}

if [ ! -s "$pgdata/PG_VERSION" ]; then
    pwfile=/tmp/unicron-pg-pw.$$
    trap 'rm -f "$pwfile"' EXIT INT TERM
    printf '%s\n' "$postgres_password" > "$pwfile"
    chmod 600 "$pwfile"
    initdb \
        -D "$pgdata" \
        --username="$postgres_user" \
        --pwfile="$pwfile" \
        --auth-local=trust \
        --auth-host=scram-sha-256 \
        --encoding=UTF8 \
        --no-locale
    ensure_pg_hba
    rm -f "$pwfile"
    trap - EXIT INT TERM

    sockdir=$(mktemp -d /tmp/unicron-pg-sock.XXXXXX)
    cleanup_sock() {
        rm -rf "$sockdir"
    }
    trap cleanup_sock EXIT INT TERM
    pg_ctl \
        -D "$pgdata" \
        -o "-c listen_addresses='' -c unix_socket_directories=$sockdir -c jit=off" \
        -w start
    psql -h "$sockdir" -U "$postgres_user" -d postgres -v ON_ERROR_STOP=1 \
        -c "CREATE DATABASE \"$postgres_db\" OWNER \"$postgres_user\";"
    pg_ctl -D "$pgdata" -m fast -w stop
    rm -rf "$sockdir"
    trap - EXIT INT TERM
else
    ensure_pg_hba
fi

exec postgres -D "$pgdata" -c jit=off -c listen_addresses='*' \
    -c unix_socket_directories=/var/run/postgresql
