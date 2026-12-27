#!/bin/sh
set -eu

current_uid=$(id -u)
current_gid=$(id -g)
requested_uid="${UNICRON_UID:-1000}"
requested_gid="${UNICRON_GID:-1000}"
case "${requested_uid}:${requested_gid}" in
    *[!0-9:]*|:*|*:|*:*:*)
        echo "Invalid UNICRON_UID/UNICRON_GID: ${requested_uid}:${requested_gid}" >&2
        exit 1
        ;;
esac

if [ "$current_uid" = 0 ]; then
    # Compose starts the app as root only so the entrypoint can initialize the
    # selected named projects volume root (never a host bind mount or existing
    # contents) and write runtime passwd/group entries before dropping
    # privileges to the configured host user.
    if [ "${UNICRON_PROJECTS_SOURCE:-}" = "projects" ]; then
        projects_root="${UNICRON_PROJECTS_ROOT:-/projects}"
        if [ -d "$projects_root" ]; then
            chown "${requested_uid}:${requested_gid}" "$projects_root"
        fi
    fi
    uid="$requested_uid"
    gid="$requested_gid"
else
    uid="$current_uid"
    gid="$current_gid"
fi

user=unicron
group=unicron
if [ "$uid" = 0 ]; then user=root; fi
if [ "$gid" = 0 ]; then group=root; fi

passwd_file=/home/unicron/.runtime-passwd
group_file=/home/unicron/.runtime-group
awk -F: -v uid="$uid" -v user="$user" \
    '$3 != uid && $1 != user && $1 != "unicron" { print }' \
    /etc/passwd.base > "$passwd_file.new"
printf '%s:x:%s:%s:Unicron:/home/unicron:/bin/sh\n' "$user" "$uid" "$gid" >> "$passwd_file.new"
mv "$passwd_file.new" "$passwd_file"
awk -F: -v gid="$gid" -v group="$group" \
    '$3 != gid && $1 != group && $1 != "unicron" { print }' \
    /etc/group.base > "$group_file.new"
printf '%s:x:%s:\n' "$group" "$gid" >> "$group_file.new"
mv "$group_file.new" "$group_file"

if [ "$current_uid" = 0 ] && { [ "$uid" != 0 ] || [ "$gid" != 0 ]; }; then
    exec setpriv --reuid "$uid" --regid "$gid" --clear-groups -- "$@"
fi

exec "$@"
