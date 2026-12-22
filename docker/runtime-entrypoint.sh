#!/bin/sh
set -eu

uid=$(id -u)
gid=$(id -g)
mkdir -p /tmp/unicron-identity
chmod 755 /tmp/unicron-identity
awk -F: -v uid="$uid" '$1 != "unicron" && $3 != uid' /etc/passwd.base > /tmp/unicron-identity/passwd
printf 'unicron:x:%s:%s:unicron:/home/unicron:/bin/sh\n' "$uid" "$gid" >> /tmp/unicron-identity/passwd
awk -F: -v gid="$gid" '$1 != "unicron" && $3 != gid' /etc/group.base > /tmp/unicron-identity/group
printf 'unicron:x:%s:\n' "$gid" >> /tmp/unicron-identity/group
exec "$@"
