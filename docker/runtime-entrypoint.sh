#!/bin/sh
set -eu

uid=$(id -u)
gid=$(id -g)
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

exec "$@"
